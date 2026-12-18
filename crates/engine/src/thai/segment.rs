//! Dictionary-based Thai word segmentation (minimum-cost DP over TCC boundaries) and
//! Thai/mixed-script typographic line-breaking rules.
//!
//! Guarantees:
//! - Thai words are segmented at dictionary boundaries when known, and at TCC boundaries when
//!   unknown, so tone marks, above/below vowels, and leading vowels are never torn from their base.
//! - Closing punctuation, periods, commas, Thai repetition/abbreviation signs (`ๆ`, `ฯ`, `ฯลฯ`),
//!   and combining marks stay attached to the preceding token (no orphaned `.` or `ๆ` at line start).
//! - Opening brackets and currency prefixes (`(`, `[`, `{`, `“`, `‘`, `฿`, `$`) stay attached to
//!   the following token (no stranded `(` at line end).

use super::dict::thai_dict;
use super::tcc::{contains_thai, is_thai_char, is_thai_combining, is_thai_trailing_sign, is_thai_word_char, tcc_boundaries};

/// Characters that MUST NOT start a new line (stay attached to the preceding token).
fn no_break_before(ch: char) -> bool {
    is_thai_combining(ch)
        || is_thai_trailing_sign(ch)
        || matches!(
            ch,
            '.' | ','
                | ':'
                | ';'
                | '!'
                | '?'
                | ')'
                | ']'
                | '}'
                | '”'
                | '’'
                | '»'
                | '›'
                | '%'
                | '‰'
                | '°'
                | '′'
                | '″'
                | '…'
                | '—'
                | '–'
                | '、'
                | '。'
                | '）'
                | '】'
                | '」'
                | '』'
        )
}

/// Characters that MUST NOT end a line (stay attached to the following token).
fn no_break_after(ch: char) -> bool {
    matches!(ch, '(' | '[' | '{' | '“' | '‘' | '«' | '‹' | '฿' | '$' | '€' | '£' | '¥' | '（' | '【' | '「' | '『')
}

/// Segments a contiguous Thai word run into words using optimal minimum-cost dynamic programming
/// constrained to TCC boundaries.
pub fn segment_thai_run<'a>(run: &'a str, extra_dict: &[String]) -> Vec<&'a str> {
    if run.is_empty() {
        return Vec::new();
    }
    let bounds = tcc_boundaries(run);
    let m = bounds.len().saturating_sub(1);
    if m == 0 {
        return Vec::new();
    }
    let dict = thai_dict();
    let max_chars = dict.max_word_chars().max(24);

    // dp[i] = (min_cost, prev_boundary_index)
    let mut dp = vec![(u64::MAX / 4, 0usize); m + 1];
    dp[0] = (0, 0);

    for i in 0..m {
        let base_cost = dp[i].0;
        let start_byte = bounds[i];

        // Fallback: advance by a single TCC (unknown fragment)
        let unknown_cost = base_cost.saturating_add(100);
        if unknown_cost < dp[i + 1].0 {
            dp[i + 1] = (unknown_cost, i);
        }

        // Try dictionary words starting at boundary `i`
        for j in (i + 1)..=m {
            let end_byte = bounds[j];
            let Some(cand) = run.get(start_byte..end_byte) else { break };
            if cand.chars().count() > max_chars {
                break;
            }
            if dict.contains(cand, extra_dict) {
                // Prefer fewer words; tiny bonus for longer matches to break ties naturally.
                let span = (j - i) as u64;
                let word_cost = base_cost.saturating_add(12u64.saturating_sub(span.min(4)));
                if word_cost < dp[j].0 {
                    dp[j] = (word_cost, i);
                }
            }
        }
    }

    // Backtrack optimal boundaries.
    let mut words = Vec::new();
    let mut cur = m;
    while cur > 0 {
        let prev = dp[cur].1;
        if let Some(slice) = run.get(bounds[prev]..bounds[cur])
            && !slice.is_empty()
        {
            words.push(slice);
        }
        if prev == cur {
            break;
        }
        cur = prev;
    }
    words.reverse();
    words
}

/// Segments `text` into Thai words (excluding spaces, digits, and non-Thai tokens), for spell
/// checking and Thai text analysis. Returns `(byte_start, word)` pairs.
pub fn extract_thai_words<'a>(text: &'a str, extra_dict: &[String]) -> Vec<(usize, &'a str)> {
    let mut out = Vec::new();
    let mut run_start: Option<usize> = None;

    for (idx, ch) in text.char_indices() {
        if is_thai_word_char(ch) {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(start) = run_start.take()
            && let Some(run) = text.get(start..idx)
        {
            let mut offset = start;
            for w in segment_thai_run(run, extra_dict) {
                out.push((offset, w));
                offset += w.len();
            }
        }
    }
    if let Some(start) = run_start
        && let Some(run) = text.get(start..)
    {
        let mut offset = start;
        for w in segment_thai_run(run, extra_dict) {
            out.push((offset, w));
            offset += w.len();
        }
    }
    out
}

/// Splits a single line/paragraph into typographic line-breaking segments that respect:
/// - Thai dictionary word boundaries and TCC boundaries
/// - Mixed Thai + Latin/numeric words
/// - Punctuation & symbol attachment rules (no `.`, `,`, `)`, `ๆ`, `ฯ` at line start; no `(`, `฿`, `$` at line end)
///
/// Concatenating the returned slices reproduces `text` verbatim.
pub fn break_tokens(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let raw = raw_tokens(text);
    merge_punctuation_rules(text, &raw)
}

/// First-pass tokenization into byte ranges: Thai words, whitespace runs, non-Thai word runs,
/// and individual punctuation/symbol characters.
fn raw_tokens(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        let (start, ch) = chars[i];
        if ch.is_whitespace() {
            i += 1;
            while i < n && chars[i].1.is_whitespace() {
                i += 1;
            }
            let end = chars.get(i).map_or(text.len(), |&(b, _)| b);
            ranges.push((start, end));
        } else if is_thai_word_char(ch) {
            i += 1;
            while i < n && is_thai_word_char(chars[i].1) {
                i += 1;
            }
            let end = chars.get(i).map_or(text.len(), |&(b, _)| b);
            if let Some(run) = text.get(start..end) {
                let mut offset = start;
                for w in segment_thai_run(run, &[]) {
                    ranges.push((offset, offset + w.len()));
                    offset += w.len();
                }
            }
        } else if ch.is_alphanumeric() && !is_thai_char(ch) {
            // Keep Latin words, numbers, and internal decimal/thousand separators (`1,250.50`) together.
            i += 1;
            while i < n {
                let c = chars[i].1;
                if (c.is_alphanumeric() && !is_thai_char(c))
                    || (matches!(c, '.' | ',' | '-' | '_' | '\'')
                        && i + 1 < n
                        && chars[i + 1].1.is_alphanumeric()
                        && !is_thai_char(chars[i + 1].1))
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let end = chars.get(i).map_or(text.len(), |&(b, _)| b);
            ranges.push((start, end));
        } else {
            // Thai digits run or single punctuation/symbol
            if super::tcc::is_thai_digit(ch) {
                i += 1;
                while i < n && super::tcc::is_thai_digit(chars[i].1) {
                    i += 1;
                }
            } else {
                i += 1;
            }
            let end = chars.get(i).map_or(text.len(), |&(b, _)| b);
            ranges.push((start, end));
        }
    }
    ranges
}

/// Applies Thai & UAX #14 punctuation attachment rules to `raw` ranges:
/// - Tokens starting with `no_break_before` (`.`, `,`, `)`, `ๆ`, `ฯ`, combining marks) merge into the previous non-whitespace token.
/// - Tokens ending with `no_break_after` (`(`, `[`, `“`, `฿`, `$`) merge with the following token.
/// - Trailing whitespace merges with the preceding token so a wrapped line never begins with a stray space.
fn merge_punctuation_rules<'a>(text: &'a str, raw: &[(usize, usize)]) -> Vec<&'a str> {
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for &(start, end) in raw {
        let Some(tok) = text.get(start..end) else { continue };
        let first = tok.chars().next();
        let attach_to_prev = merged.last().is_some_and(|&(ps, pe)| {
            let prev = text.get(ps..pe).unwrap_or_default();
            let prev_last = prev.chars().last();
            let prev_is_ws = prev.chars().all(char::is_whitespace);
            let cur_is_ws = tok.chars().all(char::is_whitespace);
            if cur_is_ws {
                // Keep spaces attached to the preceding token when wrapping
                !prev_is_ws
            } else if prev_last.is_some_and(no_break_after) {
                true
            } else if first.is_some_and(no_break_before) {
                !prev_is_ws
            } else {
                false
            }
        });

        if attach_to_prev && let Some(last) = merged.last_mut() {
            last.1 = end;
        } else {
            merged.push((start, end));
        }
    }
    merged.into_iter().filter_map(|(s, e)| text.get(s..e)).collect()
}

/// Inserts zero-width space (`U+200B`) at legal Thai word-break opportunities so UI layout
/// engines (such as egui) can wrap Thai and mixed Thai/punctuation text without tearing words
/// or stranding punctuation at line boundaries.
pub fn insert_break_opportunities(text: &str) -> String {
    if !contains_thai(text) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + text.len() / 6);
    for (p_idx, para) in text.split('\n').enumerate() {
        if p_idx > 0 {
            out.push('\n');
        }
        let tokens = break_tokens(para);
        for (i, tok) in tokens.iter().enumerate() {
            if i > 0 {
                let prev_ends_ws = tokens[i - 1].chars().last().is_some_and(char::is_whitespace);
                let cur_starts_ws = tok.chars().next().is_some_and(char::is_whitespace);
                if !prev_ends_ws && !cur_starts_ws {
                    out.push('\u{200B}');
                }
            }
            out.push_str(tok);
        }
    }
    out
}
