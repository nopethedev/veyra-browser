//! A GLSL ES preprocessor.
//!
//! WebGL shaders written by libraries are mostly preprocessor: three.js sends
//! a few hundred `#define`s and nested `#if defined( X ) && N > 0` blocks per
//! program. The translator works on the preprocessed text, so declarations
//! inside inactive branches never reach it and every macro (object-like or
//! function-like) is already expanded.

use std::collections::HashMap;

#[derive(Clone, Debug)]
struct Macro {
    params: Option<Vec<String>>,
    body: String,
}

#[derive(Debug)]
pub struct Preprocessed {
    /// Active source lines with every macro expanded and no directives left.
    pub text: String,
    /// The `#version` number (100 when absent).
    pub version: u32,
}

struct Cond {
    /// Whether lines in the current branch are emitted.
    active: bool,
    /// Whether an earlier branch of this `#if` chain was taken.
    taken: bool,
    /// Whether the enclosing block is active.
    parent: bool,
}

pub fn preprocess(source: &str) -> Result<Preprocessed, String> {
    let joined = source.replace("\\\r\n", "").replace("\\\n", "");
    let mut macros: HashMap<String, Macro> = HashMap::new();
    let mut version = 100u32;
    if let Some(v) = joined
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("#version"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<u32>().ok())
    {
        version = v;
    }
    for (name, value) in [
        ("GL_ES", "1".to_string()),
        ("__VERSION__", version.to_string()),
        ("GL_FRAGMENT_PRECISION_HIGH", "1".to_string()),
        ("GL_OES_standard_derivatives", "1".to_string()),
        ("GL_EXT_shader_texture_lod", "1".to_string()),
        ("GL_EXT_frag_depth", "1".to_string()),
    ] {
        macros.insert(name.to_string(), Macro { params: None, body: value });
    }
    let mut stack: Vec<Cond> = Vec::new();
    let mut out = String::with_capacity(joined.len());
    for raw in joined.lines() {
        let line = raw.trim_start();
        let active = stack.last().map(|c| c.active).unwrap_or(true);
        if let Some(directive) = line.strip_prefix('#') {
            let directive = directive.trim_start();
            let (name, rest) = match directive.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                Some(i) => (&directive[..i], directive[i..].trim()),
                None => (directive, ""),
            };
            match name {
                "if" | "ifdef" | "ifndef" => {
                    let value = if !active {
                        false
                    } else {
                        match name {
                            "ifdef" => macros.contains_key(first_word(rest)),
                            "ifndef" => !macros.contains_key(first_word(rest)),
                            _ => eval_condition(rest, &macros)? != 0,
                        }
                    };
                    stack.push(Cond { active: active && value, taken: value, parent: active });
                }
                "elif" => {
                    let Some(c) = stack.last_mut() else { return Err("#elif without #if".into()) };
                    if c.parent && !c.taken {
                        let value = eval_condition(rest, &macros)? != 0;
                        c.active = value;
                        c.taken = value;
                    } else {
                        c.active = false;
                    }
                }
                "else" => {
                    let Some(c) = stack.last_mut() else { return Err("#else without #if".into()) };
                    c.active = c.parent && !c.taken;
                    c.taken = true;
                }
                "endif" => {
                    if stack.pop().is_none() {
                        return Err("#endif without #if".into());
                    }
                }
                "define" if active => {
                    let (mname, m) = parse_define(rest)?;
                    macros.insert(mname, m);
                }
                "undef" if active => {
                    macros.remove(first_word(rest));
                }
                "error" if active => return Err(format!("#error {rest}")),
                // #version, #extension, #pragma, #line and empty directives
                // carry nothing the translator needs.
                _ => {}
            }
            out.push('\n');
            continue;
        }
        if active {
            out.push_str(&expand(line, &macros, &mut Vec::new()));
        }
        out.push('\n');
    }
    if !stack.is_empty() {
        return Err("unterminated #if".into());
    }
    Ok(Preprocessed { text: out, version })
}

fn first_word(s: &str) -> &str {
    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next().unwrap_or("")
}

fn parse_define(rest: &str) -> Result<(String, Macro), String> {
    let name_end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
    let name = rest[..name_end].to_string();
    if name.is_empty() {
        return Err("#define without a name".into());
    }
    let after = &rest[name_end..];
    // A function-like macro has its `(` directly after the name.
    if let Some(params_text) = after.strip_prefix('(') {
        let close = params_text.find(')').ok_or("unterminated macro parameter list")?;
        let params = params_text[..close]
            .split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        let body = params_text[close + 1..].trim().to_string();
        Ok((name, Macro { params: Some(params), body }))
    } else {
        Ok((name, Macro { params: None, body: after.trim().to_string() }))
    }
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Expands every macro in `text`. `hide` holds the macros being expanded, so
/// a self-referencing macro stops instead of recursing forever.
fn expand(text: &str, macros: &HashMap<String, Macro>, hide: &mut Vec<String>) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_digit() || (c == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            // A number, including suffixes and exponents (`1e-5`, `2u`).
            let start = i;
            i += 1;
            while i < b.len() && (is_ident(b[i]) || b[i] == b'.') {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        if !is_ident_start(c) {
            out.push(c as char);
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && is_ident(b[i]) {
            i += 1;
        }
        let word = &text[start..i];
        let Some(m) = macros.get(word).filter(|_| !hide.iter().any(|h| h == word)) else {
            out.push_str(word);
            continue;
        };
        match &m.params {
            None => {
                hide.push(word.to_string());
                out.push_str(&expand(&m.body, macros, hide));
                hide.pop();
            }
            Some(params) => {
                let mut j = i;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() || b[j] != b'(' {
                    out.push_str(word);
                    continue;
                }
                let Some((args, end)) = split_args(text, j) else {
                    out.push_str(word);
                    continue;
                };
                // Arguments are fully expanded before substitution.
                let args: Vec<String> = args.iter().map(|a| expand(a.trim(), macros, hide)).collect();
                let body = substitute(&m.body, params, &args);
                hide.push(word.to_string());
                out.push_str(&expand(&body, macros, hide));
                hide.pop();
                i = end;
            }
        }
    }
    out
}

/// Splits a macro call's arguments starting at the `(` at `open`; returns
/// the arguments and the index just past the closing `)`.
fn split_args(text: &str, open: usize) -> Option<(Vec<String>, usize)> {
    let b = text.as_bytes();
    let mut depth = 0i32;
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut i = open;
    while i < b.len() {
        let c = b[i] as char;
        match c {
            '(' => {
                depth += 1;
                if depth > 1 {
                    cur.push(c);
                }
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    if !cur.trim().is_empty() || !args.is_empty() {
                        args.push(std::mem::take(&mut cur));
                    }
                    return Some((args, i + 1));
                }
                cur.push(c);
            }
            ',' if depth == 1 => args.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
        i += 1;
    }
    None
}

fn substitute(body: &str, params: &[String], args: &[String]) -> String {
    let b = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < b.len() {
        if is_ident_start(b[i]) && (i == 0 || !is_ident(b[i - 1])) {
            let start = i;
            while i < b.len() && is_ident(b[i]) {
                i += 1;
            }
            let word = &body[start..i];
            match params.iter().position(|p| p == word) {
                Some(k) => out.push_str(args.get(k).map(String::as_str).unwrap_or("")),
                None => out.push_str(word),
            }
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

/// Evaluates an `#if`/`#elif` expression: `defined` first, then macros, then
/// integer arithmetic. Unknown identifiers are 0, as the spec requires.
fn eval_condition(expr: &str, macros: &HashMap<String, Macro>) -> Result<i64, String> {
    let mut resolved = String::new();
    let b = expr.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if is_ident_start(b[i]) && (i == 0 || !is_ident(b[i - 1])) {
            let start = i;
            while i < b.len() && is_ident(b[i]) {
                i += 1;
            }
            let word = &expr[start..i];
            if word == "defined" {
                let mut j = i;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let paren = j < b.len() && b[j] == b'(';
                if paren {
                    j += 1;
                }
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let ns = j;
                while j < b.len() && is_ident(b[j]) {
                    j += 1;
                }
                let name = &expr[ns..j];
                if paren {
                    while j < b.len() && b[j] != b')' {
                        j += 1;
                    }
                    j += 1;
                }
                resolved.push_str(if macros.contains_key(name) { " 1 " } else { " 0 " });
                i = j.min(b.len());
            } else {
                resolved.push_str(word);
            }
        } else {
            resolved.push(b[i] as char);
            i += 1;
        }
    }
    let expanded = expand(&resolved, macros, &mut Vec::new());
    let tokens = tokenize(&expanded)?;
    let mut p = ExprParser { tokens, pos: 0 };
    let v = p.ternary()?;
    Ok(v)
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(i64),
    Op(&'static str),
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    const OPS: &[&str] = &[
        "||", "&&", "==", "!=", "<=", ">=", "<<", ">>", "(", ")", "!", "~", "+", "-", "*", "/", "%", "<", ">", "&", "|",
        "^", "?", ":",
    ];
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    'outer: while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (is_ident(b[i]) || b[i] == b'.') {
                i += 1;
            }
            let t = s[start..i].trim_end_matches(['u', 'U']);
            let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                i64::from_str_radix(h, 16).unwrap_or(0)
            } else {
                t.parse::<f64>().map(|f| f as i64).unwrap_or(0)
            };
            out.push(Tok::Num(v));
            continue;
        }
        if is_ident_start(c) {
            // An identifier left after expansion is an undefined macro: 0.
            while i < b.len() && is_ident(b[i]) {
                i += 1;
            }
            out.push(Tok::Num(0));
            continue;
        }
        for op in OPS {
            if s[i..].starts_with(op) {
                out.push(Tok::Op(op));
                i += op.len();
                continue 'outer;
            }
        }
        return Err(format!("unexpected '{}' in #if", c as char));
    }
    Ok(out)
}

struct ExprParser {
    tokens: Vec<Tok>,
    pos: usize,
}

impl ExprParser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }
    fn eat(&mut self, op: &str) -> bool {
        if self.is_op(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }
    fn ternary(&mut self) -> Result<i64, String> {
        let c = self.binary(0)?;
        if self.is_op("?") {
            self.pos += 1;
            let a = self.ternary()?;
            if !self.is_op(":") {
                return Err("expected ':' in #if".into());
            }
            self.pos += 1;
            let b = self.ternary()?;
            return Ok(if c != 0 { a } else { b });
        }
        Ok(c)
    }
    fn binary(&mut self, min_prec: u8) -> Result<i64, String> {
        let mut lhs = self.unary()?;
        loop {
            let Some(Tok::Op(op)) = self.peek().cloned() else { break };
            let prec = match op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if prec < min_prec || prec == 0 {
                break;
            }
            self.pos += 1;
            let rhs = self.binary(prec + 1)?;
            lhs = match op {
                "||" => ((lhs != 0) || (rhs != 0)) as i64,
                "&&" => ((lhs != 0) && (rhs != 0)) as i64,
                "|" => lhs | rhs,
                "^" => lhs ^ rhs,
                "&" => lhs & rhs,
                "==" => (lhs == rhs) as i64,
                "!=" => (lhs != rhs) as i64,
                "<" => (lhs < rhs) as i64,
                ">" => (lhs > rhs) as i64,
                "<=" => (lhs <= rhs) as i64,
                ">=" => (lhs >= rhs) as i64,
                "<<" => lhs.wrapping_shl(rhs as u32),
                ">>" => lhs.wrapping_shr(rhs as u32),
                "+" => lhs.wrapping_add(rhs),
                "-" => lhs.wrapping_sub(rhs),
                "*" => lhs.wrapping_mul(rhs),
                "/" => if rhs == 0 { return Err("division by zero in #if".into()) } else { lhs / rhs },
                "%" => if rhs == 0 { return Err("division by zero in #if".into()) } else { lhs % rhs },
                _ => unreachable!(),
            };
        }
        Ok(lhs)
    }
    fn unary(&mut self) -> Result<i64, String> {
        match self.peek().cloned() {
            Some(Tok::Num(v)) => {
                self.pos += 1;
                Ok(v)
            }
            Some(Tok::Op("(")) => {
                self.pos += 1;
                let v = self.ternary()?;
                if !self.eat(")") {
                    return Err("expected ')' in #if".into());
                }
                Ok(v)
            }
            Some(Tok::Op("!")) => {
                self.pos += 1;
                Ok((self.unary()? == 0) as i64)
            }
            Some(Tok::Op("-")) => {
                self.pos += 1;
                Ok(-self.unary()?)
            }
            Some(Tok::Op("+")) => {
                self.pos += 1;
                self.unary()
            }
            Some(Tok::Op("~")) => {
                self.pos += 1;
                Ok(!self.unary()?)
            }
            _ => Err("malformed #if expression".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditionals_and_macros() {
        let src = "#version 300 es\n#define N 2\n#define SQ(x) ((x)*(x))\n#if defined( N ) && N > 1\nfloat a = SQ(N);\n#elif N == 1\nfloat b;\n#else\nfloat c;\n#endif\n#ifdef MISSING\nuniform bool no;\n#endif\n";
        let p = preprocess(src).unwrap();
        assert_eq!(p.version, 300);
        let t: String = p.text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(t, "float a = ((2)*(2));");
    }

    #[test]
    fn nested_inactive_branches_stay_inactive() {
        let src = "#if 0\n#if 1\nA\n#else\nB\n#endif\n#else\nC\n#endif\n";
        let p = preprocess(src).unwrap();
        assert_eq!(p.text.trim(), "C");
    }

    #[test]
    fn self_reference_does_not_loop() {
        let p = preprocess("#define gl_FragColor gl_FragColor\ngl_FragColor = x;\n").unwrap();
        assert_eq!(p.text.trim(), "gl_FragColor = x;");
    }
}
