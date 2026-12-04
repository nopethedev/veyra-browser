//! Single-line and multi-line text editing state shared by the browser's own
//! address bar and by form fields in pages: a caret, a selection and the
//! editing commands a text box answers to (character and word-wise movement
//! and deletion, select all, replacing a selection).
//!
//! Positions are character indices, never byte offsets, so a caret can never
//! land inside a multi-byte character.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextEdit {
    pub text: String,
    /// Caret position (the selection's moving end).
    pub caret: usize,
    /// The selection's fixed end; equal to `caret` when nothing is selected.
    pub anchor: usize,
}

/// An editing command. `select` extends the selection instead of moving the
/// caret alone; `word` moves or deletes by word (Ctrl).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditCommand {
    Backspace { word: bool },
    Delete { word: bool },
    Left { select: bool, word: bool },
    Right { select: bool, word: bool },
    Home { select: bool },
    End { select: bool },
    SelectAll,
}

impl TextEdit {
    /// A field holding `text` with the caret at its end.
    pub fn new(text: &str) -> TextEdit {
        let n = text.chars().count();
        TextEdit { text: text.to_string(), caret: n, anchor: n }
    }

    pub fn len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Ordered selection bounds `(start, end)`.
    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    pub fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }

    pub fn selected_text(&self) -> String {
        let (a, b) = self.selection();
        self.text.chars().skip(a).take(b - a).collect()
    }

    /// Replaces the whole text, keeping the caret where it was (clamped).
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
        let n = self.len();
        self.caret = self.caret.min(n);
        self.anchor = self.anchor.min(n);
    }

    fn byte(&self, char_idx: usize) -> usize {
        self.text.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(self.text.len())
    }

    /// Replaces the selection (or inserts at the caret) with `s`.
    pub fn insert(&mut self, s: &str) {
        let (a, b) = self.selection();
        let (ba, bb) = (self.byte(a), self.byte(b));
        self.text.replace_range(ba..bb, s);
        self.caret = a + s.chars().count();
        self.anchor = self.caret;
    }

    fn delete_range(&mut self, a: usize, b: usize) -> bool {
        if a >= b {
            return false;
        }
        let (ba, bb) = (self.byte(a), self.byte(b));
        self.text.replace_range(ba..bb, "");
        self.caret = a;
        self.anchor = a;
        true
    }

    /// Applies `cmd`; returns whether the text changed.
    pub fn apply(&mut self, cmd: EditCommand) -> bool {
        let n = self.len();
        match cmd {
            EditCommand::Backspace { word } => {
                if self.has_selection() {
                    let (a, b) = self.selection();
                    return self.delete_range(a, b);
                }
                let to = if word { self.word_left(self.caret) } else { self.caret.saturating_sub(1) };
                self.delete_range(to, self.caret)
            }
            EditCommand::Delete { word } => {
                if self.has_selection() {
                    let (a, b) = self.selection();
                    return self.delete_range(a, b);
                }
                let to = if word { self.word_right(self.caret) } else { (self.caret + 1).min(n) };
                self.delete_range(self.caret, to)
            }
            EditCommand::Left { select, word } => {
                self.caret = if !select && self.has_selection() && !word {
                    self.selection().0
                } else if word {
                    self.word_left(self.caret)
                } else {
                    self.caret.saturating_sub(1)
                };
                if !select {
                    self.anchor = self.caret;
                }
                false
            }
            EditCommand::Right { select, word } => {
                self.caret = if !select && self.has_selection() && !word {
                    self.selection().1
                } else if word {
                    self.word_right(self.caret)
                } else {
                    (self.caret + 1).min(n)
                };
                if !select {
                    self.anchor = self.caret;
                }
                false
            }
            EditCommand::Home { select } => {
                self.caret = self.line_start(self.caret);
                if !select {
                    self.anchor = self.caret;
                }
                false
            }
            EditCommand::End { select } => {
                self.caret = self.line_end(self.caret);
                if !select {
                    self.anchor = self.caret;
                }
                false
            }
            EditCommand::SelectAll => {
                self.anchor = 0;
                self.caret = n;
                false
            }
        }
    }

    fn chars(&self) -> Vec<char> {
        self.text.chars().collect()
    }

    /// Start of the word before `pos`: skip spaces, then a run of word
    /// characters or a run of punctuation, like Ctrl+Left in a text box.
    fn word_left(&self, pos: usize) -> usize {
        let c = self.chars();
        let mut i = pos.min(c.len());
        while i > 0 && c[i - 1].is_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let word = is_word(c[i - 1]);
            while i > 0 && !c[i - 1].is_whitespace() && is_word(c[i - 1]) == word {
                i -= 1;
            }
        }
        i
    }

    /// End of the word after `pos` (Ctrl+Right / Ctrl+Delete).
    fn word_right(&self, pos: usize) -> usize {
        let c = self.chars();
        let mut i = pos.min(c.len());
        if i < c.len() && !c[i].is_whitespace() {
            let word = is_word(c[i]);
            while i < c.len() && !c[i].is_whitespace() && is_word(c[i]) == word {
                i += 1;
            }
        }
        while i < c.len() && c[i].is_whitespace() && c[i] != '\n' {
            i += 1;
        }
        i
    }

    fn line_start(&self, pos: usize) -> usize {
        let c = self.chars();
        let mut i = pos.min(c.len());
        while i > 0 && c[i - 1] != '\n' {
            i -= 1;
        }
        i
    }

    fn line_end(&self, pos: usize) -> usize {
        let c = self.chars();
        let mut i = pos.min(c.len());
        while i < c.len() && c[i] != '\n' {
            i += 1;
        }
        i
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_deleting() {
        let mut e = TextEdit::new("hello world");
        e.apply(EditCommand::Backspace { word: false });
        assert_eq!(e.text, "hello worl");
        e.apply(EditCommand::Backspace { word: true });
        assert_eq!(e.text, "hello ");
        e.apply(EditCommand::Home { select: false });
        e.insert(">");
        assert_eq!(e.text, ">hello ");
        e.apply(EditCommand::Delete { word: true });
        assert_eq!(e.text, ">");
    }

    #[test]
    fn selection_replace_and_unicode() {
        let mut e = TextEdit::new("héllo wörld");
        e.apply(EditCommand::Left { select: true, word: true });
        assert_eq!(e.selected_text(), "wörld");
        e.insert("€");
        assert_eq!(e.text, "héllo €");
        e.apply(EditCommand::SelectAll);
        e.apply(EditCommand::Backspace { word: false });
        assert!(e.is_empty());
        assert_eq!(e.caret, 0);
    }

    #[test]
    fn arrows_collapse_selection() {
        let mut e = TextEdit::new("abcdef");
        e.apply(EditCommand::Left { select: true, word: false });
        e.apply(EditCommand::Left { select: true, word: false });
        assert_eq!(e.selection(), (4, 6));
        e.apply(EditCommand::Left { select: false, word: false });
        assert_eq!((e.caret, e.anchor), (4, 4));
    }
}
