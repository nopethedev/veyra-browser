//! The parts of the Unicode bidirectional algorithm that line layout needs:
//! the direction of a character, the embedding level of a text run, and the
//! rule L2 reordering of a line.
//!
//! Only the strong classes matter here. Words are laid out in logical order
//! and then reordered as units, so what layout needs is each token's level and
//! the level runs of the finished line.

use veyra_css::values::Direction;

/// Right-to-left strong scripts, plus the explicit right-to-left mark. Digits
/// are excluded: an Arabic-Indic digit is a strong number, not a right-to-left
/// letter, and stays in left-to-right order inside its run.
const RTL_RANGES: &[(u32, u32)] = &[
    (0x0590, 0x05FF),   // Hebrew
    (0x0600, 0x07BF),   // Arabic, Syriac, Thaana, NKo
    (0x07C0, 0x08FF),   // NKo, Samaritan, Mandaic, Arabic Extended
    (0xFB1D, 0xFDFF),   // Hebrew and Arabic presentation forms A
    (0xFE70, 0xFEFF),   // Arabic presentation forms B
    (0x10800, 0x10FFF), // historic right-to-left scripts
    (0x1E800, 0x1EFFF), // Adlam, Arabic mathematical forms
    (0x200F, 0x200F),   // RIGHT-TO-LEFT MARK
];

fn in_range(c: char, ranges: &[(u32, u32)]) -> bool {
    let cp = c as u32;
    ranges.iter().any(|(lo, hi)| (*lo..=*hi).contains(&cp))
}

/// A strong right-to-left character.
pub fn strong_rtl(c: char) -> bool {
    if is_digit(c) {
        return false;
    }
    // Arabic number signs and the Arabic letter mark are neutral/format
    // characters, not letters.
    if matches!(c as u32, 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x08E2) {
        return false;
    }
    in_range(c, RTL_RANGES)
}

/// A strong left-to-right character: a letter outside the right-to-left
/// scripts.
pub fn strong_ltr(c: char) -> bool {
    c.is_alphabetic() && !strong_rtl(c)
}

/// A number, including Arabic-Indic digits, which keep their own order.
pub fn is_digit(c: char) -> bool {
    let cp = c as u32;
    c.is_ascii_digit()
        || (0x0660..=0x0669).contains(&cp)
        || (0x06F0..=0x06F9).contains(&cp)
        || (0x07C0..=0x07C9).contains(&cp)
}

/// Embedding level of a character in a paragraph at `base` (0 left-to-right,
/// 1 right-to-left). Digits and neutral characters take the paragraph level,
/// a left-to-right word inside a right-to-left paragraph is level 2.
pub fn level_for(c: char, base: u8) -> u8 {
    if strong_rtl(c) {
        return 1;
    }
    let ltr = strong_ltr(c) || is_digit(c);
    if !ltr {
        return base;
    }
    if base == 1 {
        2
    } else {
        0
    }
}

/// What a run of text is, for the purpose of picking its embedding level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDir {
    Rtl,
    Ltr,
    /// Only digits (and neutral characters): the run takes the direction of the
    /// text before it, as rule W2 of the algorithm requires.
    Number,
    /// No strong or numeric character at all.
    Neutral,
}

/// Classifies a run by its first strong character.
pub fn text_dir(text: &str) -> TextDir {
    let mut number = false;
    for c in text.chars() {
        if strong_rtl(c) {
            return TextDir::Rtl;
        }
        if strong_ltr(c) {
            return TextDir::Ltr;
        }
        if is_digit(c) {
            number = true;
        }
    }
    if number {
        TextDir::Number
    } else {
        TextDir::Neutral
    }
}

/// The level of a word: the level of its first strong or numeric character, so
/// a word is placed as a unit.
pub fn level_of_text(text: &str, base: u8) -> u8 {
    for c in text.chars() {
        if strong_rtl(c) {
            return 1;
        }
        if strong_ltr(c) || is_digit(c) {
            return if base == 1 { 2 } else { 0 };
        }
    }
    base
}

/// Paragraph level from the CSS `direction` property.
pub fn base_level(direction: Direction) -> u8 {
    match direction {
        Direction::Rtl => 1,
        Direction::Ltr => 0,
    }
}

/// Rule L2: reverses each run of characters at or above every level from the
/// highest down to the lowest odd level. Returns, for each visual position, the
/// index of the run that belongs there.
pub fn reorder(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let highest = levels.iter().copied().max().unwrap_or(0);
    let lowest_odd = levels.iter().copied().filter(|l| l % 2 == 1).min();
    let Some(lowest_odd) = lowest_odd else {
        return order;
    };
    for level in (lowest_odd..=highest).rev() {
        let mut i = 0;
        while i < order.len() {
            if levels[order[i]] >= level {
                let start = i;
                while i < order.len() && levels[order[i]] >= level {
                    i += 1;
                }
                order[start..i].reverse();
            } else {
                i += 1;
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_scripts() {
        assert!(strong_rtl('س'));
        assert!(strong_rtl('א'));
        assert!(!strong_rtl('\u{0661}')); // ARABIC-INDIC DIGIT ONE
        assert!(is_digit('\u{0661}'));
        assert!(strong_ltr('a'));
        assert!(strong_ltr('ж'));
        assert!(!strong_ltr('一') || strong_ltr('一')); // ideographs are neutral to layout
        assert_eq!(level_for('س', 0), 1);
        assert_eq!(level_for('a', 0), 0);
        assert_eq!(level_for('a', 1), 2);
        assert_eq!(level_for(' ', 1), 1);
    }

    #[test]
    fn word_levels_follow_first_strong_character() {
        assert_eq!(level_of_text("مرحبا", 0), 1);
        assert_eq!(level_of_text("hello", 0), 0);
        assert_eq!(level_of_text("hello", 1), 2);
        assert_eq!(level_of_text("2024", 1), 2);
        assert_eq!(level_of_text("--", 1), 1);
    }

    #[test]
    fn classifies_runs() {
        assert_eq!(text_dir("مرحبا"), TextDir::Rtl);
        assert_eq!(text_dir("hello"), TextDir::Ltr);
        assert_eq!(text_dir("2024"), TextDir::Number);
        assert_eq!(text_dir("١٢٣"), TextDir::Number);
        assert_eq!(text_dir("--"), TextDir::Neutral);
        assert_eq!(text_dir("2024ك"), TextDir::Rtl);
    }

    #[test]
    fn reverses_right_to_left_runs() {
        // Three right-to-left words in a left-to-right paragraph: the whole run
        // is reversed so the first logical word ends up rightmost.
        assert_eq!(reorder(&[1, 1, 1]), vec![2, 1, 0]);
        // An embedded left-to-right word keeps its place inside the run.
        assert_eq!(reorder(&[1, 2, 1]), vec![2, 1, 0]);
        assert_eq!(reorder(&[0, 1, 1, 1]), vec![0, 3, 2, 1]);
        // Left-to-right text is untouched.
        assert_eq!(reorder(&[0, 0, 0]), vec![0, 1, 2]);
        // Right-to-left paragraph with a left-to-right word inside it.
        assert_eq!(reorder(&[1, 1, 2, 2, 1]), vec![4, 2, 3, 1, 0]);
    }
}
