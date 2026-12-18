//! Thai language support: dictionary, Thai Character Cluster (TCC) boundaries, combining-mark
//! normalization (fixing floating tone marks), optimal word segmentation, and typographic
//! line-breaking / punctuation attachment rules.

pub mod dict;
pub mod segment;
pub mod tcc;

pub use dict::{ThaiDict, thai_dict};
pub use segment::{break_tokens, extract_thai_words, insert_break_opportunities, segment_thai_run};
pub use tcc::{
    contains_thai, is_thai_above_vowel, is_thai_below_vowel, is_thai_char, is_thai_combining, is_thai_consonant, is_thai_digit,
    is_thai_leading_vowel, is_thai_tone_mark, is_thai_trailing_sign, is_thai_word_char, normalize_thai_order, tcc_boundaries,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_floating_tone_mark_order() {
        // Tone before above-vowel -> above-vowel before tone
        assert_eq!(normalize_thai_order("ก่ิ"), "กิ่");
        assert_eq!(normalize_thai_order("ก้ี"), "กี้");
        // Sara Am + tone -> tone + Sara Am (fixes floating tone over า)
        assert_eq!(normalize_thai_order("กำ่"), "ก่ำ");
        assert_eq!(normalize_thai_order("น้ำ"), "น้ำ");
        // Nikhahit + tone + Sara Aa -> tone + Sara Am
        assert_eq!(normalize_thai_order("ก\u{0E4D}\u{0E48}\u{0E32}"), "ก่ำ");
    }

    #[test]
    fn tcc_never_tears_leading_vowels_or_combining_marks() {
        let word = "โรงเรียน";
        let bounds = tcc_boundaries(word);
        let clusters: Vec<&str> = bounds.windows(2).map(|w| &word[w[0]..w[1]]).collect();
        // โร must stay together, เรี+ย -> เรีย stays together
        assert_eq!(clusters.first().copied(), Some("โร"));
        assert!(clusters.iter().any(|&c| c.starts_with("เรีย")));
    }

    #[test]
    fn segments_thai_sentence_into_dictionary_words() {
        let words = segment_thai_run("รายงานการเงินประจำเดือนมกราคม", &[]);
        assert_eq!(words, vec!["รายงาน", "การเงิน", "ประจำเดือน", "มกราคม"]);
    }

    #[test]
    fn break_tokens_keeps_punctuation_and_symbols_attached() {
        let tokens = break_tokens("บริษัท ABC จำกัด. (หมายเหตุ: 1,250.50 บาท)");
        // Period stays attached to จำกัด, never starts a new token
        assert!(tokens.iter().any(|t| t.contains("จำกัด.")));
        assert!(!tokens.iter().any(|t| t.starts_with('.')));
        // Opening paren stays attached to หมายเหตุ, closing paren stays attached to บาท
        assert!(tokens.iter().any(|t| t.starts_with("(หมายเหตุ")));
        assert!(tokens.iter().any(|t| t.ends_with("บาท)")));
        // Decimal number stays intact
        assert!(tokens.iter().any(|t| t.contains("1,250.50")));
    }

    #[test]
    fn break_tokens_keeps_thai_signs_attached() {
        let tokens = break_tokens("ดีมากๆ");
        assert!(!tokens.iter().any(|t| t.starts_with('ๆ')));
        assert_eq!(tokens.concat(), "ดีมากๆ");
    }
}
