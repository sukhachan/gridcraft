//! Thai Unicode classification, Thai Character Cluster (TCC) boundaries, and combining-mark
//! normalization.
//!
//! TCC boundaries ensure Thai syllables, leading vowels (`เ แ โ ใ ไ`), and combining marks
//! (above/below vowels and tone marks) are never torn apart by line wrapping or word segmentation.

/// Returns `true` if `ch` is in the Unicode Thai block (`U+0E00..=U+0E7F`).
#[inline]
pub fn is_thai_char(ch: char) -> bool {
    matches!(ch as u32, 0x0E00..=0x0E7F)
}

/// Returns `true` if `text` contains at least one Thai character.
#[inline]
pub fn contains_thai(text: &str) -> bool {
    text.chars().any(is_thai_char)
}

/// Thai consonant (`ก`..`ฮ`, `U+0E01..=U+0E2E`).
#[inline]
pub fn is_thai_consonant(ch: char) -> bool {
    matches!(ch as u32, 0x0E01..=0x0E2E)
}

/// Thai leading vowel (`เ แ โ ใ ไ`, `U+0E40..=U+0E44`).
#[inline]
pub fn is_thai_leading_vowel(ch: char) -> bool {
    matches!(ch, 'เ' | 'แ' | 'โ' | 'ใ' | 'ไ')
}

/// Thai above-base combining vowel or diacritic (`ั ิ ี ึ ื ็ ํ`, `U+0E31`, `U+0E34..=U+0E37`, `U+0E47`, `U+0E4D`).
#[inline]
pub fn is_thai_above_vowel(ch: char) -> bool {
    matches!(ch, '\u{0E31}' | '\u{0E34}'..='\u{0E37}' | '\u{0E47}' | '\u{0E4D}')
}

/// Thai below-base combining vowel (`ุ ู ฺ`, `U+0E38..=U+0E3A`).
#[inline]
pub fn is_thai_below_vowel(ch: char) -> bool {
    matches!(ch, '\u{0E38}'..='\u{0E3A}')
}

/// Thai tone mark (`่ ้ ๊ ๋`, `U+0E48..=U+0E4B`).
#[inline]
pub fn is_thai_tone_mark(ch: char) -> bool {
    matches!(ch, '\u{0E48}'..='\u{0E4B}')
}

/// Thai combining mark that attaches to a preceding consonant (above/below vowels, tone marks,
/// thanthakhat `์`, yamakkan `๎`, phinthu `ฺ`, maitaikhu `็`, nikhahit `ํ`).
#[inline]
pub fn is_thai_combining(ch: char) -> bool {
    matches!(ch as u32, 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E)
}

/// Thai digit (`๐`..`๙`, `U+0E50..=U+0E59`).
#[inline]
pub fn is_thai_digit(ch: char) -> bool {
    matches!(ch as u32, 0x0E50..=0x0E59)
}

/// Thai punctuation/sign that cannot start a line (`ฯ`, `ๆ`, `ฯลฯ`, `๏`, `๚`, `๛`).
#[inline]
pub fn is_thai_trailing_sign(ch: char) -> bool {
    matches!(ch, 'ฯ' | 'ๆ' | '๏' | '๚' | '๛')
}

/// Returns `true` if `ch` is a Thai letter or mark that can appear inside a Thai word
/// (excludes Thai digits, Baht sign `฿`, and standalone punctuation `ฯ`, `ๆ`, `๏`, `๚`, `๛`).
#[inline]
pub fn is_thai_word_char(ch: char) -> bool {
    is_thai_consonant(ch)
        || is_thai_leading_vowel(ch)
        || is_thai_combining(ch)
        || matches!(ch, 'ะ' | 'า' | 'ำ' | 'ฤ' | 'ฦ' | 'ๅ')
}

/// Normalizes common malformed Thai combining-mark orders that cause floating tone marks
/// (วรรณยุกต์ลอย) when typed out of canonical sequence:
///
/// 1. `tone_mark + above/below_vowel` (e.g. `ก่ิ`) → `above/below_vowel + tone_mark` (`กิ่`).
/// 2. `sara_am (U+0E33) + tone_mark` (e.g. `กำ่`) → `tone_mark + sara_am` (`ก่ำ`), so OpenType
///    `ccmp` decomposes `U+0E33` into `nikhahit + tone + sara_aa` with the tone mark seated
///    directly over the nikhahit rather than floating over `า`.
/// 3. `nikhahit (U+0E4D) + tone_mark + sara_aa (U+0E32)` → `tone_mark + sara_am` (`U+0E33`).
pub fn normalize_thai_order(text: &str) -> String {
    if !contains_thai(text) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        // Case 1: tone mark followed by above/below vowel -> swap to vowel + tone
        if is_thai_tone_mark(ch)
            && let Some(&next) = chars.get(i + 1)
            && (is_thai_above_vowel(next) || is_thai_below_vowel(next))
        {
            out.push(next);
            out.push(ch);
            i += 2;
            continue;
        }
        // Case 2: sara am (U+0E33) followed by tone mark -> tone mark + sara am
        if ch == '\u{0E33}'
            && let Some(&next) = chars.get(i + 1)
            && is_thai_tone_mark(next)
        {
            out.push(next);
            out.push(ch);
            i += 2;
            continue;
        }
        // Case 3: nikhahit + tone + sara_aa -> tone + sara_am
        if ch == '\u{0E4D}'
            && let Some(&tone) = chars.get(i + 1)
            && is_thai_tone_mark(tone)
            && chars.get(i + 2) == Some(&'\u{0E32}')
        {
            out.push(tone);
            out.push('\u{0E33}');
            i += 3;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// Computes indivisible Thai Character Cluster (TCC) byte offsets within `text`.
///
/// Always starts with `0` and ends with `text.len()`. Every returned offset is a valid UTF-8
/// character boundary where a Thai word or syllable may legally begin or end without tearing
/// leading vowels, combining vowels, tone marks, or thanthakhat (`์`) from their base consonant.
pub fn tcc_boundaries(text: &str) -> Vec<usize> {
    if text.is_empty() {
        return vec![0];
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut bounds = Vec::with_capacity(n / 2 + 2);
    let mut i = 0;

    while i < n {
        bounds.push(chars[i].0);
        i = next_tcc(&chars, i);
    }
    bounds.push(text.len());
    bounds
}

/// Advances from `start` to the index of the next TCC boundary.
fn next_tcc(chars: &[(usize, char)], start: usize) -> usize {
    let n = chars.len();
    let mut i = start;
    let first = chars[i].1;

    if !is_thai_char(first) {
        i += 1;
        while i < n && is_thai_combining(chars[i].1) {
            i += 1;
        }
        return i;
    }

    // Leading vowel (เ แ โ ใ ไ) binds tightly to the following consonant cluster.
    let had_leading = is_thai_leading_vowel(first);
    if had_leading {
        i += 1;
        if i < n && is_thai_consonant(chars[i].1) {
            i += 1;
        } else {
            return i;
        }
    } else if is_thai_consonant(first) {
        i += 1;
    } else {
        i += 1;
        // ฤๅ / ฦๅ stay together
        if matches!(first, 'ฤ' | 'ฦ') && i < n && chars[i].1 == 'ๅ' {
            i += 1;
        }
        return i;
    }

    // Absorb all combining marks attached to this consonant (vowels, tone marks, ็, ์, etc.).
    let has_above_or_below = absorb_combining(chars, &mut i);

    // Handle multi-part vowel sequences that stay atomic with this cluster.
    absorb_following_vowel(chars, &mut i, had_leading, first, has_above_or_below);

    // Absorb trailing silent consonant + thanthakhat (e.g. รณ์, ต์) only if directly marked with ์.
    // Standard TCC keeps `consonant + ์` as its own cluster unless preceded by vowel+consonant,
    // which naturally stays attached via dictionary words while never stranding `์` alone.
    i
}

/// Consumes any Thai combining marks at `chars[*i..]`, returning `true` if an above/below vowel was seen.
fn absorb_combining(chars: &[(usize, char)], i: &mut usize) -> bool {
    let n = chars.len();
    let mut saw_vowel = false;
    while *i < n && is_thai_combining(chars[*i].1) {
        if is_thai_above_vowel(chars[*i].1) || is_thai_below_vowel(chars[*i].1) {
            saw_vowel = true;
        }
        *i += 1;
    }
    saw_vowel
}

/// Consumes following vowel parts (`ะ`, `า`, `ำ`, `เ-ีย`, `เ-ือ`, `-ัว`) that belong to the current TCC.
fn absorb_following_vowel(chars: &[(usize, char)], i: &mut usize, had_leading: bool, lead: char, has_combining_vowel: bool) {
    let n = chars.len();
    if *i >= n {
        return;
    }
    let ch = chars[*i].1;
    if matches!(ch, 'ะ' | 'า' | 'ำ') {
        *i += 1;
        // Trailing tone mark typed after ำ (non-canonical) still stays attached.
        absorb_combining(chars, i);
        // Handle เ-าะ
        if had_leading && lead == 'เ' && ch == 'า' && *i < n && chars[*i].1 == 'ะ' {
            *i += 1;
        }
        return;
    }
    // Handle เ-ีย(ะ), เ-ือ(ะ)
    if had_leading && lead == 'เ' && has_combining_vowel && matches!(ch, 'ย' | 'อ') {
        let next_is_combining = *i + 1 < n && is_thai_combining(chars[*i + 1].1);
        if !next_is_combining {
            *i += 1;
            if *i < n && chars[*i].1 == 'ะ' {
                *i += 1;
            }
        }
    }
}
