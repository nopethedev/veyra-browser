//! Arabic shaping: joining forms and lam-alef ligatures.
//!
//! A browser shapes Arabic by substituting positional glyphs for each letter
//! depending on its neighbours: a letter that joins the letter before it takes
//! its final or medial form, one that joins the letter after it takes its
//! initial or medial form. Measured with isolated glyphs everywhere, Arabic
//! text came out up to 40% too wide and wrapped into extra lines (example.com's
//! Arabic paragraph broke into three lines where Chromium used two).
//!
//! Veyra's embedded face carries the Arabic presentation forms (U+FE70..U+FEFF
//! and the lam-alef ligatures), so shaping here is a substitution into those
//! forms rather than an OpenType lookup.

use crate::arabic_tables::{Forms, Ligature, FORMS, JOINING, LIGATURES};

/// Joining type of `c`, `U` (non-joining) when the character is not listed.
fn joining(c: char) -> u8 {
    let cp = c as u32;
    match JOINING.binary_search_by_key(&cp, |entry| entry.0) {
        Ok(i) => JOINING[i].1,
        Err(_) => b'U',
    }
}

fn forms(c: char) -> Option<&'static Forms> {
    let cp = c as u32;
    FORMS.binary_search_by_key(&cp, |f| f.base).ok().map(|i| &FORMS[i])
}

fn ligature(lam: char, alef: char) -> Option<&'static Ligature> {
    LIGATURES
        .iter()
        .find(|l| l.lam == lam as u32 && l.alef == alef as u32)
}

/// Whether `c` connects to the character that follows it in logical order.
fn joins_forward(c: char) -> bool {
    matches!(joining(c), b'D' | b'C' | b'L')
}

/// Whether `c` connects to the character before it in logical order.
fn joins_backward(c: char) -> bool {
    matches!(joining(c), b'D' | b'C' | b'R')
}

fn transparent(c: char) -> bool {
    joining(c) == b'T'
}

fn prev_letter(chars: &[char], at: usize) -> Option<char> {
    chars[..at].iter().rev().copied().find(|c| !transparent(*c))
}

fn next_letter(chars: &[char], at: usize) -> Option<(usize, char)> {
    chars[(at + 1)..]
        .iter()
        .position(|c| !transparent(*c))
        .map(|offset| (at + 1 + offset, chars[at + 1 + offset]))
}

/// Shapes Arabic text for measurement and painting.
///
/// `covered` reports whether the face that will draw the text has a glyph for
/// a character; a form it cannot draw is never substituted, so a Latin-only
/// web font keeps falling back to the embedded face for Arabic instead of
/// painting missing-glyph boxes.
pub fn shape(text: &str, covered: impl Fn(char) -> bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut shaped = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // Lam followed by an alef variant collapses into a ligature glyph.
        if c == '\u{0644}' {
            if let Some((next_at, alef)) = next_letter(&chars, i) {
                if let Some(lig) = ligature(c, alef) {
                    let joins_prev = prev_letter(&chars, i).map(joins_forward).unwrap_or(false);
                    let glyph = if joins_prev && lig.fina != 0 { lig.fina } else { lig.isolated };
                    if let Some(g) = char::from_u32(glyph) {
                        if covered(g) {
                            shaped.push(g);
                            // Marks written between the lam and the alef sit on
                            // the ligature; they follow it in visual order.
                            for mark in &chars[(i + 1)..next_at] {
                                shaped.push(*mark);
                            }
                            i = next_at + 1;
                            continue;
                        }
                    }
                }
            }
        }
        match forms(c) {
            Some(f) => {
                let before = prev_letter(&chars, i).map(joins_forward).unwrap_or(false);
                let after = next_letter(&chars, i).map(|(_, n)| joins_backward(n)).unwrap_or(false);
                let candidates = match (before, after) {
                    (true, true) => [f.medi, f.fina, f.init, f.isolated],
                    (true, false) => [f.fina, f.isolated, f.init, f.medi],
                    (false, true) => [f.init, f.isolated, f.fina, f.medi],
                    (false, false) => [f.isolated, f.fina, f.init, f.medi],
                };
                let chosen = candidates
                    .iter()
                    .filter(|g| **g != 0)
                    .filter_map(|g| char::from_u32(*g))
                    .find(|g| covered(*g));
                shaped.push(chosen.unwrap_or(c));
            }
            None => shaped.push(c),
        }
        i += 1;
    }
    shaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn always(_: char) -> bool {
        true
    }

    #[test]
    fn joins_letters_into_positional_forms() {
        // beh + alef: the beh takes its initial form and joins the following
        // alef, which takes its final form.
        assert_eq!(shape("با", always), "\u{FE91}\u{FE8E}");
        // A lone beh is isolated; a beh before a space stays isolated too.
        assert_eq!(shape("ب ب", always), "\u{FE8F} \u{FE8F}");
        // alef joins only to the letter before it, so a beh after it does not
        // connect backwards and stays isolated.
        assert_eq!(shape("اب", always), "\u{FE8D}\u{FE8F}");
    }

    #[test]
    fn collapses_lam_alef() {
        assert_eq!(shape("لا", always), "\u{FEFB}");
        // Attached to a preceding letter the ligature takes its final form.
        assert_eq!(shape("بلا", always), "\u{FE91}\u{FEFC}");
    }

    #[test]
    fn keeps_marks_on_their_base() {
        // A damma between beh and alef is transparent for joining but stays in
        // the output.
        assert_eq!(shape("بُا", always), "\u{FE8F}\u{064F}\u{FE8D}");
    }

    #[test]
    fn leaves_uncovered_forms_alone() {
        let only = |c: char| c == '\u{FE91}';
        assert_eq!(shape("با", only), "\u{FE91}\u{0627}");
    }

    #[test]
    fn latin_text_is_untouched() {
        assert_eq!(shape("hello world", always), "hello world");
    }
}
