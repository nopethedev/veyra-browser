//! HTML tokenizer: a state machine over bytes producing tags, text, comments
//! and doctypes, with raw-text handling for script/style and HTML character
//! references.

use crate::entities::ENTITIES;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    StartTag {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
        line: u32,
    },
    EndTag {
        name: String,
        line: u32,
    },
    Text(String),
    Comment(String),
    Doctype {
        name: String,
        force_quirks: bool,
    },
    Eof,
}

impl Token {
    pub fn name(&self) -> Option<&str> {
        match self {
            Token::StartTag { name, .. } | Token::EndTag { name, .. } => Some(name),
            _ => None,
        }
    }
}

pub struct Tokenizer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    pub line: u32,
    raw: Option<String>,
    pub errors: Vec<String>,
}

const RAW_TEXT_TAGS: &[&str] = &[
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
    "plaintext",
];

impl<'a> Tokenizer<'a> {
    pub fn new(src: &'a str) -> Tokenizer<'a> {
        Tokenizer {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            raw: None,
            errors: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
        }
        Some(b)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'\x0c')) {
            self.bump();
        }
    }

    fn starts_with_ci(&self, needle: &str) -> bool {
        self.src
            .as_bytes()
            .get(self.pos..)
            .and_then(|s| s.get(..needle.len()))
            .map(|s| s.eq_ignore_ascii_case(needle.as_bytes()))
            .unwrap_or(false)
    }

    pub fn next_token(&mut self) -> Token {
        if let Some(tag) = self.raw.clone() {
            return self.raw_text(&tag);
        }
        if self.pos >= self.bytes.len() {
            return Token::Eof;
        }
        if self.peek() != Some(b'<') {
            return Token::Text(self.decode_data());
        }
        // Comment / doctype / bogus comment.
        if self.starts_with_ci("<!--") {
            return self.comment();
        }
        if self.starts_with_ci("<!doctype") {
            return self.doctype();
        }
        if self.starts_with_ci("<![cdata[") {
            // CDATA is not recognised in HTML content: treat as a comment.
            self.pos += 9;
            let rest = self.take_until("]]>");
            return Token::Comment(rest);
        }
        if self.starts_with_ci("<!") || self.starts_with_ci("<?") {
            return self.bogus_comment();
        }
        if self.starts_with_ci("</") {
            if self.bytes.get(self.pos + 2).map(|b| b.is_ascii_alphabetic()).unwrap_or(false) {
                return self.end_tag();
            }
            // `</>` is ignored; `</ x>` is a bogus comment.
            self.pos += 2;
            let rest = self.take_until(">");
            return Token::Comment(rest);
        }
        if self.bytes.get(self.pos + 1).map(|b| b.is_ascii_alphabetic()).unwrap_or(false) {
            return self.start_tag();
        }
        // A literal '<'.
        self.bump();
        Token::Text("<".into())
    }

    fn take_until(&mut self, needle: &str) -> String {
        match self.src[self.pos..].find(needle) {
            Some(idx) => {
                let s = self.src[self.pos..self.pos + idx].to_string();
                self.advance(idx + needle.len());
                s
            }
            None => {
                let s = self.src[self.pos..].to_string();
                self.advance(self.src.len() - self.pos);
                s
            }
        }
    }

    fn advance(&mut self, n: usize) {
        let end = (self.pos + n).min(self.bytes.len());
        for b in &self.bytes[self.pos..end] {
            if *b == b'\n' {
                self.line += 1;
            }
        }
        self.pos = end;
    }

    fn comment(&mut self) -> Token {
        self.pos += 4;
        // `<!-->` and `<!--->` are empty comments.
        if self.peek() == Some(b'>') {
            self.pos += 1;
            return Token::Comment(String::new());
        }
        if self.starts_with_ci("->") {
            self.pos += 2;
            return Token::Comment(String::new());
        }
        let mut text = self.take_until("-->");
        if self.pos >= self.bytes.len() {
            // Unterminated comment: strip a trailing '-' emitted by `--!>`.
            text = text.trim_end_matches('!').to_string();
        }
        Token::Comment(text)
    }

    fn bogus_comment(&mut self) -> Token {
        if self.peek() == Some(b'<') {
            self.pos += 1;
        }
        // `<!x>` drops the `!`, but `<?x>` reconsumes the `?` into the
        // comment's data (HTML §13.2.5.6, unexpected-question-mark-instead-
        // of-tag-name). Lit marks its text bindings with `<?lit$123$>` and
        // looks for comments whose data is exactly `?lit$123$`; losing the
        // `?` left every lit child part unbound (MDN's "Ad" label was empty).
        if self.peek() == Some(b'!') {
            self.pos += 1;
        }
        let text = self.take_until(">");
        Token::Comment(text)
    }

    fn doctype(&mut self) -> Token {
        self.pos += 9;
        let body = self.take_until(">");
        let mut parts = body.split_whitespace();
        let name = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.collect::<Vec<_>>().join(" ").to_ascii_lowercase();
        let force_quirks = name != "html"
            || rest.contains("html 4.01")
            || rest.contains("xhtml 1.0 transitional")
            || (!rest.is_empty() && !rest.starts_with("public") && !rest.starts_with("system"));
        Token::Doctype { name, force_quirks }
    }

    fn raw_text(&mut self, tag: &str) -> Token {
        if tag == "plaintext" {
            let text = self.src[self.pos..].to_string();
            self.advance(self.src.len() - self.pos);
            self.raw = None;
            return if text.is_empty() { Token::Eof } else { Token::Text(text) };
        }
        let closing = format!("</{tag}");
        let hay = &self.src[self.pos..];
        let lower = hay.to_ascii_lowercase();
        // Find the first *appropriate* end tag: `</tag` followed by
        // whitespace, `/`, `>` or EOF. Lookalikes such as `</scripts` stay text.
        let mut from = 0;
        let end = loop {
            match lower[from..].find(&closing) {
                Some(rel) => {
                    let idx = from + rel;
                    let boundary = lower.as_bytes().get(idx + closing.len()).copied();
                    if boundary.map_or(true, |b| {
                        matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>')
                    }) {
                        break Some(idx);
                    }
                    from = idx + closing.len();
                }
                None => break None,
            }
        };
        let idx = end.unwrap_or(hay.len());
        let raw = &hay[..idx];
        // RCDATA elements decode character references; RAWTEXT/script data do not.
        let text = if matches!(tag, "textarea" | "title") {
            decode_entities(raw)
        } else {
            raw.to_string()
        };
        self.advance(idx);
        self.raw = None;
        if text.is_empty() {
            if end.is_some() {
                self.next_token()
            } else {
                Token::Eof
            }
        } else {
            Token::Text(text)
        }
    }

    /// Reads a run of character data up to the next `<`, decoding references.
    fn decode_data(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'<' {
                break;
            }
            self.bump();
        }
        decode_entities(&self.src[start..self.pos])
    }

    fn start_tag(&mut self) -> Token {
        let line = self.line;
        self.pos += 1;
        let name = self.tag_name();
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            self.skip_ws();
            match self.peek() {
                None => break,
                Some(b'>') => {
                    self.pos += 1;
                    break;
                }
                Some(b'/') => {
                    self.pos += 1;
                    if self.peek() == Some(b'>') {
                        self.pos += 1;
                        self_closing = true;
                        break;
                    }
                    continue;
                }
                _ => {}
            }
            let attr_name = self.attr_name();
            if attr_name.is_empty() {
                // Defensive: skip an unexpected byte.
                self.bump();
                continue;
            }
            self.skip_ws();
            let mut value = String::new();
            if self.peek() == Some(b'=') {
                self.pos += 1;
                self.skip_ws();
                match self.peek() {
                    Some(q @ (b'"' | b'\'')) => {
                        self.pos += 1;
                        let start = self.pos;
                        while let Some(b) = self.peek() {
                            if b == q {
                                break;
                            }
                            self.bump();
                        }
                        value = decode_attribute(&self.src[start..self.pos]);
                        if self.peek() == Some(q) {
                            self.pos += 1;
                        } else {
                            self.errors.push(format!("line {}: unterminated attribute value", self.line));
                        }
                    }
                    _ => {
                        let start = self.pos;
                        while let Some(b) = self.peek() {
                            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'>') {
                                break;
                            }
                            self.bump();
                        }
                        value = decode_attribute(&self.src[start..self.pos]);
                    }
                }
            }
            if !attrs.iter().any(|(k, _)| *k == attr_name) {
                attrs.push((attr_name, value));
            }
        }
        if RAW_TEXT_TAGS.contains(&name.as_str()) && !self_closing {
            self.raw = Some(name.clone());
        }
        Token::StartTag { name, attrs, self_closing, line }
    }

    fn end_tag(&mut self) -> Token {
        let line = self.line;
        self.pos += 2;
        let name = self.tag_name();
        // Ignore attributes on end tags.
        while let Some(b) = self.peek() {
            if b == b'>' {
                self.pos += 1;
                break;
            }
            self.bump();
        }
        Token::EndTag { name, line }
    }

    fn tag_name(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() || matches!(b, b'>' | b'/') {
                break;
            }
            self.bump();
        }
        self.src[start..self.pos].to_ascii_lowercase()
    }

    fn attr_name(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/') {
                break;
            }
            self.bump();
        }
        self.src[start..self.pos].to_ascii_lowercase()
    }
}

/// Decodes HTML character references in text and attribute values.
pub fn decode_entities(input: &str) -> String {
    decode_references(input, false)
}

/// Decodes character references in an attribute value. A named reference
/// without its `;` followed by `=` or an alphanumeric stays literal there
/// (`?a=1&or=2` in a URL is not `?a=1∨=2`).
pub fn decode_attribute(input: &str) -> String {
    decode_references(input, true)
}

/// The HTML "character reference state": numeric references with the
/// Windows-1252 fix-ups for C1 controls, and the longest named reference
/// from the full WHATWG table, `;`-less legacy names included.
fn decode_references(input: &str, attribute: bool) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'&' {
                i += 1;
            }
            out.push_str(&input[start..i]);
            continue;
        }
        if bytes.get(i + 1) == Some(&b'#') {
            let hex = matches!(bytes.get(i + 2), Some(b'x' | b'X'));
            let digits_start = i + if hex { 3 } else { 2 };
            let mut j = digits_start;
            while j < bytes.len()
                && (if hex { bytes[j].is_ascii_hexdigit() } else { bytes[j].is_ascii_digit() })
            {
                j += 1;
            }
            if j == digits_start {
                // `&#` with no digits is not a reference.
                out.push('&');
                i += 1;
                continue;
            }
            let digits = &input[digits_start..j];
            let code = u32::from_str_radix(digits, if hex { 16 } else { 10 }).unwrap_or(u32::MAX);
            out.push(numeric_reference(code));
            i = j;
            if bytes.get(i) == Some(&b';') {
                i += 1;
            }
            continue;
        }
        // Named reference: the longest table entry that prefixes the input.
        let mut j = i + 1;
        while j < bytes.len() && j - (i + 1) < 32 && bytes[j].is_ascii_alphanumeric() {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b';' {
            j += 1;
        }
        let mut matched = None;
        let mut len = j - (i + 1);
        while len > 0 {
            let name = &input[i + 1..i + 1 + len];
            if let Ok(idx) = ENTITIES.binary_search_by(|(k, _)| (*k).cmp(name)) {
                matched = Some((len, ENTITIES[idx].1));
                break;
            }
            len -= 1;
        }
        match matched {
            Some((len, value)) => {
                let next = bytes.get(i + 1 + len).copied();
                let terminated = bytes[i + len] == b';';
                if attribute && !terminated && matches!(next, Some(b'=') | Some(b'0'..=b'9') | Some(b'a'..=b'z') | Some(b'A'..=b'Z')) {
                    out.push_str(&input[i..i + 1 + len]);
                } else {
                    out.push_str(value);
                }
                i += 1 + len;
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

/// The code point a numeric character reference stands for.
fn numeric_reference(code: u32) -> char {
    const C1: [u32; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D,
        0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A,
        0x0153, 0x9D, 0x017E, 0x0178,
    ];
    let code = match code {
        0 => 0xFFFD,
        0x80..=0x9F => C1[(code - 0x80) as usize],
        0xD800..=0xDFFF => 0xFFFD,
        c if c > 0x10FFFF => 0xFFFD,
        c => c,
    };
    char::from_u32(code).unwrap_or('\u{FFFD}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(src: &str) -> Vec<Token> {
        let mut t = Tokenizer::new(src);
        let mut out = Vec::new();
        loop {
            let tok = t.next_token();
            if tok == Token::Eof {
                break;
            }
            out.push(tok);
        }
        out
    }

    #[test]
    fn simple_document() {
        let ts = tokens("<p class=\"a\" id=b>Hi &amp; bye</p>");
        assert_eq!(ts.len(), 3);
        match &ts[0] {
            Token::StartTag { name, attrs, .. } => {
                assert_eq!(name, "p");
                assert_eq!(attrs.len(), 2);
                assert_eq!(attrs[0].1, "a");
                assert_eq!(attrs[1].1, "b");
            }
            _ => panic!("expected start tag"),
        }
        assert_eq!(ts[1], Token::Text("Hi & bye".into()));
    }

    #[test]
    fn raw_text_script() {
        let ts = tokens("<script>if (a < b) x = \"</p>\";</script><p>x</p>");
        assert!(matches!(&ts[0], Token::StartTag { name, .. } if name == "script"));
        assert_eq!(ts[1], Token::Text("if (a < b) x = \"</p>\";".into()));
        assert!(matches!(&ts[2], Token::EndTag { name, .. } if name == "script"));
        assert!(matches!(&ts[3], Token::StartTag { name, .. } if name == "p"));
    }

    #[test]
    fn comments_and_doctype() {
        let ts = tokens("<!doctype html><!-- hello --><div></div>");
        assert!(matches!(&ts[0], Token::Doctype { name, force_quirks: false } if name == "html"));
        assert_eq!(ts[1], Token::Comment(" hello ".into()));
        assert!(matches!(&ts[2], Token::StartTag { name, .. } if name == "div"));
    }

    #[test]
    fn numeric_entities() {
        assert_eq!(decode_entities("&#65;&#x42;&amp;"), "AB&");
        assert_eq!(decode_entities("&unknown;"), "&unknown;");
        assert_eq!(decode_entities("&amp"), "&");
        // Full table, longest match, legacy names without `;`.
        assert_eq!(decode_entities("&rsaquo;&check;&NotEqualTilde;&notit;"), "\u{203a}\u{2713}\u{2242}\u{338}\u{ac}it;");
        assert_eq!(decode_entities("&#150;&#x110000;&#0;&#;"), "\u{2013}\u{fffd}\u{fffd}&#;");
        // In attributes a `;`-less reference before `=`/alnum stays literal.
        assert_eq!(decode_attribute("?a=1&or=2&copy=3&amp=4&lt;"), "?a=1&or=2&copy=3&amp=4<");
        assert_eq!(decode_attribute("&copy x &notin"), "\u{a9} x &notin");
        assert_eq!(decode_entities("&copy=3"), "\u{a9}=3");
        assert_eq!(decode_entities("&hellip;"), "…");
    }

    #[test]
    fn self_closing() {
        let ts = tokens("<img src=x /><br/>");
        match &ts[0] {
            Token::StartTag { self_closing, .. } => assert!(*self_closing),
            _ => panic!(),
        }
    }
}
