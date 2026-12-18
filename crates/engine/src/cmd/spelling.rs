//! Spelling: checks text cells against the system English word list (`/usr/share/dict/words` on
//! macOS and Linux), the built-in/external Thai dictionary (`crate::thai::thai_dict`), and the
//! user dictionary kept in the engine preferences.

use std::collections::HashSet;
use std::sync::OnceLock;

use gridcraft_core::{RangeRef, Value};
use serde_json::{Value as Json, json};

use super::{CommandSpec, EngineError, Result, Session, bad, bool_param, cell_param, cmd, has_doc, ok, str_param, target_range, target_sheet};
use crate::thai::{contains_thai, is_thai_word_char, normalize_thai_order, segment_thai_run, thai_dict};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "review.spelling", "Spelling", ["Review", "Proofing"], Some("F7"), "{range?, sheet?} → misspelled words with cells and suggestions", has_doc, spelling),
        cmd!(noundo "review.addToDictionary", "Add to Dictionary", [], None, "{word}", has_doc, add_word),
        cmd!("review.changeSpelling", "Change", [], None, "{cell, word, to, all?: bool}", has_doc, change),
        cmd!(query "review.thesaurus", "Thesaurus", ["Review", "Proofing"], None, "{word} → related words (words sharing the stem in the dictionary)", has_doc, thesaurus),
    ]
}

fn dictionary() -> &'static HashSet<String> {
    static DICT: OnceLock<HashSet<String>> = OnceLock::new();
    DICT.get_or_init(|| {
        #[cfg(target_arch = "wasm32")]
        {
            HashSet::new()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut set = HashSet::new();
            for path in ["/usr/share/dict/words", "/usr/share/dict/american-english", "/usr/share/dict/british-english"] {
                if let Ok(text) = std::fs::read_to_string(path) {
                    for w in text.lines().take(2_000_000) {
                        set.insert(w.trim().to_lowercase());
                    }
                    break;
                }
            }
            set
        }
    })
}

fn known_ascii(s: &Session, w: &str) -> bool {
    let l = w.to_lowercase();
    let dict = dictionary();
    if dict.contains(&l) || s.prefs.user_dictionary.iter().any(|u| u.eq_ignore_ascii_case(w)) {
        return true;
    }
    // Simple inflections the list doesn't spell out.
    for suf in ["s", "es", "ed", "ing", "ly", "er", "ers", "'s"] {
        if let Some(stem) = l.strip_suffix(suf)
            && stem.len() > 2
            && (dict.contains(stem) || dict.contains(&format!("{stem}e")))
        {
            return true;
        }
    }
    if let Some(stem) = l.strip_suffix("ies")
        && dict.contains(&format!("{stem}y"))
    {
        return true;
    }
    false
}

/// Longest word we generate suggestions for. Candidate text grows with the square of the word length, so longer
/// tokens (no real word is this long) get no suggestions instead of an unbounded allocation.
const MAX_SUGGEST_LEN: usize = 64;

fn edits1(w: &str) -> Vec<String> {
    if w.chars().count() > MAX_SUGGEST_LEN {
        return Vec::new();
    }
    let chars: Vec<char> = w.chars().collect();
    let mut out = Vec::new();
    let letters = "abcdefghijklmnopqrstuvwxyz";
    for i in 0..=chars.len() {
        if i < chars.len() {
            let mut d = chars.clone();
            d.remove(i);
            out.push(d.iter().collect());
            if i + 1 < chars.len() {
                let mut t = chars.clone();
                t.swap(i, i + 1);
                out.push(t.iter().collect());
            }
            for c in letters.chars() {
                let mut r = chars.clone();
                r[i] = c;
                out.push(r.iter().collect());
            }
        }
        for c in letters.chars() {
            let mut ins = chars.clone();
            ins.insert(i, c);
            out.push(ins.iter().collect());
        }
    }
    out
}

fn suggestions(w: &str) -> Vec<String> {
    if contains_thai(w) {
        return thai_suggestions(w);
    }
    let dict = dictionary();
    let l = w.to_lowercase();
    let mut out: Vec<String> = edits1(&l).into_iter().filter(|c| dict.contains(c)).collect();
    out.sort();
    out.dedup();
    out.truncate(6);
    // Keep the original capitalisation.
    let cap = w.chars().next().is_some_and(char::is_uppercase);
    out.into_iter()
        .map(|s| {
            if cap {
                let mut c = s.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or(s)
            } else {
                s
            }
        })
        .collect()
}

/// Common Thai phonetic/orthographic confusion groups used to prioritize spelling suggestions.
const THAI_CONFUSIONS: &[&str] = &[
    "่้๊๋",
    "สศษ",
    "ทธฒฑถฐ",
    "นณ",
    "รลฬ",
    "คขฆ",
    "ตฏ",
    "ดฎ",
    "จชซฉฌ",
    "ยญ",
    "บป",
    "พผฝฟภ",
    "ิี",
    "ุู",
    "ึื",
    "ะา",
    "เแ",
    "ใไ",
];

/// Full Thai alphabet & marks used for edit-distance-1 candidate generation.
const THAI_ALPHABET: &str = "กขคฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรลวศษสหฬอฮะัาำิีึืุูเแโใไ็่้๊๋์";

/// Generates up to 6 ranked Thai spelling suggestions for `w`:
/// 1. Canonical combining-mark order fix (e.g. `กำ่` -> `ก่ำ`, `ก่ิ` -> `กิ่`) if valid.
/// 2. Edit-distance-1 candidates in `thai_dict()`, prioritizing phonetic/tone confusions.
pub fn thai_suggestions(w: &str) -> Vec<String> {
    let char_len = w.chars().count();
    if char_len == 0 || char_len > MAX_SUGGEST_LEN {
        return Vec::new();
    }
    let dict = thai_dict();
    let normalized = normalize_thai_order(w);
    let mut ranked: Vec<(u8, String)> = Vec::new();

    if normalized != w && dict.contains(&normalized, &[]) {
        ranked.push((0, normalized.clone()));
    }

    let chars: Vec<char> = normalized.chars().collect();
    collect_thai_edit_candidates(&chars, dict, &mut ranked);

    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut out = Vec::with_capacity(6);
    for (_, cand) in ranked {
        if cand != w && !out.contains(&cand) {
            out.push(cand);
            if out.len() >= 6 {
                break;
            }
        }
    }
    out
}

fn collect_thai_edit_candidates(chars: &[char], dict: &crate::thai::ThaiDict, out: &mut Vec<(u8, String)>) {
    let n = chars.len();
    for i in 0..n {
        // Deletion
        let mut del = chars.to_vec();
        del.remove(i);
        let s: String = del.iter().collect();
        if dict.contains(&s, &[]) {
            out.push((2, s));
        }
        // Adjacent transposition
        if i + 1 < n {
            let mut tr = chars.to_vec();
            tr.swap(i, i + 1);
            let s: String = tr.iter().collect();
            if dict.contains(&s, &[]) {
                out.push((1, s));
            }
        }
        // High-priority confusion substitution
        let orig = chars[i];
        for group in THAI_CONFUSIONS {
            if group.contains(orig) {
                for rep in group.chars() {
                    if rep != orig {
                        let mut sub = chars.to_vec();
                        sub[i] = rep;
                        let s: String = sub.iter().collect();
                        if dict.contains(&s, &[]) {
                            out.push((1, s));
                        }
                    }
                }
            }
        }
        // General substitution
        for rep in THAI_ALPHABET.chars() {
            if rep != orig {
                let mut sub = chars.to_vec();
                sub[i] = rep;
                let s: String = sub.iter().collect();
                if dict.contains(&s, &[]) {
                    out.push((3, s));
                }
            }
        }
    }
    // Insertion
    for i in 0..=n {
        for ins_ch in THAI_ALPHABET.chars() {
            let mut ins = chars.to_vec();
            ins.insert(i, ins_ch);
            let s: String = ins.iter().collect();
            if dict.contains(&s, &[]) {
                out.push((2, s));
            }
        }
    }
}

/// Checks Thai runs inside `text`, merging adjacent unknown TCCs into a single misspelled span
/// and flagging non-canonical floating tone mark orders.
fn check_thai_text(s: &Session, cell_a1: &str, text: &str, issues: &mut Vec<Json>) {
    let dict = thai_dict();
    let extra = &s.prefs.user_dictionary;
    let mut run_start: Option<usize> = None;

    let mut check_run = |run: &str| {
        if issues.len() >= 500 || run.is_empty() {
            return;
        }
        let normalized = normalize_thai_order(run);
        if normalized != run {
            issues.push(json!({"cell": cell_a1, "word": run, "suggestions": [normalized]}));
            return;
        }
        let segs = segment_thai_run(run, extra);
        let has_unknown = segs.iter().any(|seg| !dict.contains(seg, extra));
        if !has_unknown {
            return;
        }
        // If the whole run is a single misspelled word (e.g. `บริษัต` -> `บริษัท`), suggest for it directly.
        if run.chars().count() <= 24 {
            let whole_sugg = thai_suggestions(run);
            if !whole_sugg.is_empty() {
                issues.push(json!({"cell": cell_a1, "word": run, "suggestions": whole_sugg}));
                return;
            }
        }
        // Otherwise merge consecutive unknown segments into misspelled spans.
        let mut unknown_buf = String::new();
        let mut flush_unknown = |buf: &mut String| {
            if buf.is_empty() || issues.len() >= 500 {
                buf.clear();
                return;
            }
            if buf.chars().count() >= 2 && !dict.contains(buf, extra) {
                let sugg = thai_suggestions(buf);
                issues.push(json!({"cell": cell_a1, "word": buf.as_str(), "suggestions": sugg}));
            }
            buf.clear();
        };
        for seg in segs {
            if dict.contains(seg, extra) {
                flush_unknown(&mut unknown_buf);
            } else {
                unknown_buf.push_str(seg);
            }
        }
        flush_unknown(&mut unknown_buf);
    };

    for (idx, ch) in text.char_indices() {
        if is_thai_word_char(ch) {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(start) = run_start.take()
            && let Some(run) = text.get(start..idx)
        {
            check_run(run);
        }
    }
    if let Some(start) = run_start
        && let Some(run) = text.get(start..)
    {
        check_run(run);
    }
}

fn spelling(s: &mut Session, p: &Json) -> Result<Json> {
    let has_ascii_dict = !dictionary().is_empty();
    let has_thai_dict = !thai_dict().is_empty();
    if !has_ascii_dict && !has_thai_dict {
        return Err(EngineError::Other("No dictionary is available on this system (GridCraft uses the system word list).".into()));
    }
    let si = target_sheet(s, p)?;
    let d = s.doc()?;
    let sh = d.wb.sheet(si).ok_or(EngineError::NoDocument)?;
    let scope = match str_param(p, "range") {
        Some(_) => target_range(s, p)?,
        None => sh.used_range().unwrap_or(RangeRef::cell(d.selection.active)),
    };
    let mut issues = Vec::new();
    for (c, cell) in sh.cells.iter_range(scope) {
        if cell.formula.is_some() {
            continue;
        }
        let Value::Text(t) = &cell.value else { continue };
        let a1 = c.a1();
        if has_thai_dict && contains_thai(t) {
            check_thai_text(s, &a1, t, &mut issues);
        }
        if has_ascii_dict {
            for w in t.split(|ch: char| !(ch.is_alphabetic() || ch == '\'')) {
                let w = w.trim_matches('\'');
                if w.chars().count() < 2 || w.chars().all(char::is_uppercase) || !w.is_ascii() {
                    continue;
                }
                if !known_ascii(s, w) {
                    issues.push(json!({"cell": a1, "word": w, "suggestions": suggestions(w)}));
                }
            }
        }
        if issues.len() >= 500 {
            break;
        }
    }
    Ok(json!({"issues": issues, "done": issues.is_empty()}))
}

fn add_word(s: &mut Session, p: &Json) -> Result<Json> {
    let w = str_param(p, "word").ok_or_else(|| bad("review.addToDictionary", "missing `word`"))?.to_string();
    if !s.prefs.user_dictionary.iter().any(|u| u.eq_ignore_ascii_case(&w)) {
        s.prefs.user_dictionary.push(w);
    }
    ok()
}

fn change(s: &mut Session, p: &Json) -> Result<Json> {
    let word = str_param(p, "word").ok_or_else(|| bad("review.changeSpelling", "missing `word`"))?.to_string();
    let to = str_param(p, "to").ok_or_else(|| bad("review.changeSpelling", "missing `to`"))?.to_string();
    if bool_param(p, "all").unwrap_or(false) {
        return s.execute("edit.replace", json!({"what": word, "with": to, "matchCase": true, "all": true}));
    }
    let c = cell_param(s, p, "cell")?.ok_or_else(|| bad("review.changeSpelling", "missing `cell`"))?;
    let text = s.doc()?.wb.active().and_then(|sh| sh.cell(c)).map(|x| x.input_text()).unwrap_or_default();
    s.execute("cell.set", json!({"cell": c.a1(), "input": text.replacen(&word, &to, 1)}))
}

fn thesaurus(_: &mut Session, p: &Json) -> Result<Json> {
    let raw = str_param(p, "word").unwrap_or("").trim();
    if contains_thai(raw) {
        let w = normalize_thai_order(raw);
        if w.chars().count() < 2 {
            return Ok(json!([]));
        }
        let mut related: Vec<&String> = thai_dict()
            .iter()
            .filter(|d| d.starts_with(&w) && **d != w && d.chars().count() <= w.chars().count() + 8)
            .collect();
        related.sort();
        related.truncate(20);
        return Ok(json!(related));
    }
    let w = raw.to_lowercase();
    if w.len() < 3 {
        return Ok(json!([]));
    }
    let stem: String = w.chars().take(w.chars().count().saturating_sub(2).max(3)).collect();
    let mut related: Vec<&String> = dictionary().iter().filter(|d| d.starts_with(&stem) && **d != w && d.len() <= w.len() + 4).collect();
    related.sort();
    related.truncate(20);
    Ok(json!(related))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits1_is_capped_for_very_long_words() {
        assert_eq!(edits1("helo").len(), 54 * 4 + 25);
        assert_eq!(edits1(&"a".repeat(MAX_SUGGEST_LEN)).len(), 54 * MAX_SUGGEST_LEN + 25);
        assert!(edits1(&"a".repeat(MAX_SUGGEST_LEN + 1)).is_empty());
        assert!(edits1(&"a".repeat(1_000_000)).is_empty());
    }

    #[test]
    fn thai_spelling_detects_typos_and_suggests_corrections() {
        let mut s = Session::new();
        s.new_workbook();
        let _ = s.execute("cell.set", json!({"cell": "A1", "input": "รายงานการเงินประจำเดือน"}));
        let _ = s.execute("cell.set", json!({"cell": "A2", "input": "บริษัต"}));
        let res = s.execute("review.spelling", json!({}));
        assert!(res.is_ok());
        if let Ok(val) = res {
            let issues = val.get("issues").and_then(Json::as_array).cloned().unwrap_or_default();
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].get("cell").and_then(Json::as_str), Some("A2"));
            let sugg = issues[0].get("suggestions").and_then(Json::as_array).cloned().unwrap_or_default();
            assert!(sugg.iter().any(|v| v.as_str() == Some("บริษัท")));
        }
    }

    #[test]
    fn thai_spelling_flags_floating_tone_mark_order() {
        let mut s = Session::new();
        s.new_workbook();
        // `กำ่` has Sara Am before tone mark -> causes floating tone mark
        let _ = s.execute("cell.set", json!({"cell": "A1", "input": "กำ่"}));
        let res = s.execute("review.spelling", json!({}));
        assert!(res.is_ok());
        if let Ok(val) = res {
            let issues = val.get("issues").and_then(Json::as_array).cloned().unwrap_or_default();
            assert_eq!(issues.len(), 1);
            let sugg = issues[0].get("suggestions").and_then(Json::as_array).cloned().unwrap_or_default();
            assert_eq!(sugg.first().and_then(Json::as_str), Some("ก่ำ"));
        }
    }
}
