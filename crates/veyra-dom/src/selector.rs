//! CSS selector parsing and matching.

use std::cmp::Ordering;

use crate::{Document, NodeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Specificity {
    pub a: u16,
    pub b: u16,
    pub c: u16,
}

impl Specificity {
    pub fn add(self, other: Specificity) -> Specificity {
        Specificity {
            a: self.a + other.a,
            b: self.b + other.b,
            c: self.c + other.c,
        }
    }
    pub fn max(self, other: Specificity) -> Specificity {
        if self > other {
            self
        } else {
            other
        }
    }
    pub fn tuple(self) -> u32 {
        (self.a as u32) << 20 | (self.b as u32) << 10 | self.c as u32
    }
}

impl PartialOrd for Specificity {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Specificity {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.a, self.b, self.c).cmp(&(other.a, other.b, other.c))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Debug, Clone)]
pub enum PseudoClass {
    FirstChild,
    LastChild,
    OnlyChild,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
    Root,
    Host(Option<Vec<Selector>>),
    /// The element or a descendant (across shadow boundaries) has focus.
    FocusWithin,
    Empty,
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    /// `:has(…)`: the element has a relative match among its children or
    /// siblings. Modern sites use it for conditional layout (`card:has(img)`),
    /// and treating it as a never-matching pseudo-class dropped those rules.
    Has(Vec<HasEntry>),
    Link,
    Visited,
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    Valid,
    Invalid,
    Focus,
    Hover,
    Active,
    Target,
    Scope,
    Lang(String),
    PlaceholderShown,
    Any(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeCombinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

/// One relative selector of a `:has()` argument, with its leading combinator.
#[derive(Debug, Clone)]
pub struct HasEntry {
    pub combinator: RelativeCombinator,
    pub selector: Selector,
}

#[derive(Debug, Clone)]
pub enum SimpleSelector {
    Universal,
    Type(String),
    Id(String),
    Class(String),
    Attribute { name: String, op: AttrOp, value: String, case_insensitive: bool },
    PseudoClass(Box<PseudoClass>),
}

#[derive(Debug, Clone, Default)]
pub struct CompoundSelector {
    pub simples: Vec<SimpleSelector>,
    pub specificity: Specificity,
}

#[derive(Debug, Clone)]
pub struct Selector {
    pub compounds: Vec<CompoundSelector>,
    pub combinators: Vec<Combinator>,
    pub pseudo_element: Option<String>,
    pub specificity: Specificity,
}

impl Selector {
    pub fn parse(text: &str) -> Option<Selector> {
        let mut p = SelectorParser { s: text.as_bytes(), pos: 0 };
        let sel = p.complex()?;
        p.skip_ws();
        if p.pos != p.s.len() {
            return None;
        }
        Some(sel)
    }

    pub fn parse_list(text: &str) -> Option<Vec<Selector>> {
        let mut out = Vec::new();
        let mut depth = 0i32;
        let mut start = 0;
        let bytes = text.as_bytes();
        let mut in_string: Option<u8> = None;
        for (i, b) in bytes.iter().enumerate() {
            match in_string {
                Some(q) => {
                    if *b == q {
                        in_string = None;
                    }
                }
                None => match b {
                    b'"' | b'\'' => in_string = Some(*b),
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    b',' if depth == 0 => {
                        let part = &text[start..i];
                        if !part.trim().is_empty() {
                            out.push(Selector::parse(part.trim())?);
                        }
                        start = i + 1;
                    }
                    _ => {}
                },
            }
        }
        let part = &text[start..];
        if !part.trim().is_empty() {
            out.push(Selector::parse(part.trim())?);
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    pub fn has_pseudo_element(&self) -> Option<&str> {
        self.pseudo_element.as_deref()
    }

    /// True when the selector's subject requires dynamic state that a static
    /// style pass cannot evaluate. Used by the cascade to style `:hover` etc.
    pub fn needs_state(&self) -> bool {
        self.compounds.iter().any(|c| {
            c.simples.iter().any(|s| {
                matches!(
                    s,
                    SimpleSelector::PseudoClass(p)
                        if matches!(**p, PseudoClass::Hover | PseudoClass::Active | PseudoClass::Focus | PseudoClass::FocusWithin | PseudoClass::Visited)
                )
            })
        })
    }
}

struct SelectorParser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl<'a> SelectorParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }
    fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'\x0c')) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn complex(&mut self) -> Option<Selector> {
        self.skip_ws();
        let mut compounds = vec![self.compound()?];
        let mut combinators = Vec::new();
        let mut pseudo_element = None;
        let mut specificity = compounds[0].specificity;
        loop {
            let had_ws = self.skip_ws();
            match self.peek() {
                None | Some(b',') | Some(b')') => break,
                Some(b'>') => {
                    self.pos += 1;
                    self.skip_ws();
                    let c = self.compound()?;
                    specificity = specificity.add(c.specificity);
                    compounds.push(c);
                    combinators.push(Combinator::Child);
                }
                Some(b'+') => {
                    self.pos += 1;
                    self.skip_ws();
                    let c = self.compound()?;
                    specificity = specificity.add(c.specificity);
                    compounds.push(c);
                    combinators.push(Combinator::NextSibling);
                }
                Some(b'~') => {
                    self.pos += 1;
                    self.skip_ws();
                    let c = self.compound()?;
                    specificity = specificity.add(c.specificity);
                    compounds.push(c);
                    combinators.push(Combinator::SubsequentSibling);
                }
                Some(_) if had_ws => {
                    let c = self.compound()?;
                    specificity = specificity.add(c.specificity);
                    compounds.push(c);
                    combinators.push(Combinator::Descendant);
                }
                Some(_) => return None,
            }
        }
        // A pseudo-element belongs to the last compound.
        if let Some(CompoundSelector { simples, .. }) = compounds.last_mut() {
            if let Some(SimpleSelector::PseudoClass(p)) = simples.last() {
                if let PseudoClass::Any(names) = &**p {
                    if let Some(name) = names.first() {
                        pseudo_element = Some(name.clone());
                        simples.pop();
                    }
                }
            }
        }
        // Recompute specificity without the pseudo-element marker (it was
        // already counted as a type selector by the parser).
        Some(Selector { compounds, combinators, pseudo_element, specificity })
    }

    fn compound(&mut self) -> Option<CompoundSelector> {
        let mut simples = Vec::new();
        let mut specificity = Specificity::default();
        while let Some(b) = self.peek() {
            match b {
                b'*' => {
                    self.pos += 1;
                    simples.push(SimpleSelector::Universal);
                }
                b'#' => {
                    self.pos += 1;
                    let name = self.ident()?;
                    specificity.a += 1;
                    simples.push(SimpleSelector::Id(name));
                }
                b'.' => {
                    self.pos += 1;
                    let name = self.ident()?;
                    specificity.b += 1;
                    simples.push(SimpleSelector::Class(name));
                }
                b'[' => {
                    self.pos += 1;
                    let sel = self.attribute()?;
                    specificity.b += 1;
                    simples.push(sel);
                }
                b':' => {
                    self.pos += 1;
                    let double = self.peek() == Some(b':');
                    if double {
                        self.pos += 1;
                        let name = self.ident()?.to_ascii_lowercase();
                        specificity.c += 1;
                        if (name == "slotted" || name == "part") && self.peek() == Some(b'(') {
                            let inner = self.argument()?;
                            simples.push(SimpleSelector::PseudoClass(Box::new(PseudoClass::Any(vec![format!(
                                "{}({})",
                                name,
                                inner.trim()
                            )]))));
                        } else {
                            simples.push(SimpleSelector::PseudoClass(Box::new(PseudoClass::Any(vec![name]))));
                        }
                    } else {
                        let name = self.ident()?.to_ascii_lowercase();
                        // CSS 2.1 legacy single-colon pseudo-elements. They are
                        // pseudo-elements, not classes: MDN writes
                        // `.menu__tab-button:after`, and reading it as an
                        // unknown class dropped every generated icon on the
                        // page.
                        if matches!(name.as_str(), "before" | "after" | "first-line" | "first-letter")
                        {
                            specificity.c += 1;
                            simples.push(SimpleSelector::PseudoClass(Box::new(
                                PseudoClass::Any(vec![name]),
                            )));
                        } else {
                            let (pseudo, spec) = self.pseudo(&name)?;
                            specificity = specificity.add(spec);
                            simples.push(SimpleSelector::PseudoClass(Box::new(pseudo)));
                        }
                    }
                }
                b if is_ident_start(b) || b == b'\\' => {
                    let name = self.ident()?;
                    if self.peek() == Some(b'|') {
                        // Ignore namespace prefixes; match on the local name.
                        self.pos += 1;
                        let local = self.ident()?;
                        specificity.c += 1;
                        simples.push(SimpleSelector::Type(local.to_ascii_lowercase()));
                    } else {
                        specificity.c += 1;
                        simples.push(SimpleSelector::Type(name.to_ascii_lowercase()));
                    }
                }
                _ => break,
            }
        }
        if simples.is_empty() {
            return None;
        }
        Some(CompoundSelector { simples, specificity })
    }

    fn attribute(&mut self) -> Option<SimpleSelector> {
        self.skip_ws();
        let mut name = String::new();
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':') {
                name.push(b as char);
                self.pos += 1;
            } else if b == b'|' && self.s.get(self.pos + 1) != Some(&b'=') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if name.is_empty() {
            return None;
        }
        self.skip_ws();
        let op = match (self.peek(), self.s.get(self.pos + 1)) {
            (Some(b']'), _) => {
                self.pos += 1;
                AttrOp::Exists
            }
            (Some(b'='), _) => {
                self.pos += 1;
                AttrOp::Equals
            }
            (Some(b'~'), Some(b'=')) => {
                self.pos += 2;
                AttrOp::Includes
            }
            (Some(b'|'), Some(b'=')) => {
                self.pos += 2;
                AttrOp::DashMatch
            }
            (Some(b'^'), Some(b'=')) => {
                self.pos += 2;
                AttrOp::Prefix
            }
            (Some(b'$'), Some(b'=')) => {
                self.pos += 2;
                AttrOp::Suffix
            }
            (Some(b'*'), Some(b'=')) => {
                self.pos += 2;
                AttrOp::Substring
            }
            _ => return None,
        };
        if op == AttrOp::Exists {
            return Some(SimpleSelector::Attribute {
                name: name.to_ascii_lowercase(),
                op,
                value: String::new(),
                case_insensitive: false,
            });
        }
        self.skip_ws();
        let value = match self.peek() {
            Some(q @ (b'"' | b'\'')) => {
                self.pos += 1;
                let mut v = String::new();
                while let Some(b) = self.peek() {
                    if b == q {
                        self.pos += 1;
                        break;
                    }
                    if b == b'\\' {
                        self.pos += 1;
                        if let Some(esc) = self.peek() {
                            v.push(esc as char);
                            self.pos += 1;
                            continue;
                        }
                    }
                    v.push(b as char);
                    self.pos += 1;
                }
                v
            }
            _ => self.ident()?,
        };
        self.skip_ws();
        let mut ci = false;
        if let Some(b) = self.peek() {
            if b == b'i' || b == b'I' {
                ci = true;
                self.pos += 1;
                self.skip_ws();
            }
        }
        if self.peek() != Some(b']') {
            return None;
        }
        self.pos += 1;
        Some(SimpleSelector::Attribute {
            name: name.to_ascii_lowercase(),
            op,
            value,
            case_insensitive: ci,
        })
    }

    fn pseudo(&mut self, name: &str) -> Option<(PseudoClass, Specificity)> {
        let mut spec = Specificity { a: 0, b: 1, c: 0 };
        let arg = if self.peek() == Some(b'(') {
            Some(self.argument()?)
        } else {
            None
        };
        let pseudo = match name {
            "first-child" => PseudoClass::FirstChild,
            "last-child" => PseudoClass::LastChild,
            "only-child" => PseudoClass::OnlyChild,
            "first-of-type" => PseudoClass::FirstOfType,
            "last-of-type" => PseudoClass::LastOfType,
            "only-of-type" => PseudoClass::OnlyOfType,
            "nth-child" => {
                let (a, b) = parse_anb(arg.as_deref()?)?;
                PseudoClass::NthChild(a, b)
            }
            "nth-last-child" => {
                let (a, b) = parse_anb(arg.as_deref()?)?;
                PseudoClass::NthLastChild(a, b)
            }
            "nth-of-type" => {
                let (a, b) = parse_anb(arg.as_deref()?)?;
                PseudoClass::NthOfType(a, b)
            }
            "nth-last-of-type" => {
                let (a, b) = parse_anb(arg.as_deref()?)?;
                PseudoClass::NthLastOfType(a, b)
            }
            "root" => PseudoClass::Root,
            "host" => {
                let list = match arg.as_deref() {
                    Some(a) => Some(Selector::parse_list(a)?),
                    None => None,
                };
                PseudoClass::Host(list)
            }
            "empty" => PseudoClass::Empty,
            "not" => {
                let list = Selector::parse_list(arg.as_deref()?)?;
                spec = list.iter().map(|s| s.specificity).max().unwrap_or_default();
                PseudoClass::Not(list)
            }
            "is" | "matches" | "-webkit-any" | "any" => {
                let list = Selector::parse_list(arg.as_deref()?)?;
                spec = list.iter().map(|s| s.specificity).max().unwrap_or_default();
                PseudoClass::Is(list)
            }
            "where" => {
                let list = Selector::parse_list(arg.as_deref()?)?;
                spec = Specificity::default();
                PseudoClass::Where(list)
            }
            "has" => {
                let entries = parse_relative_list(arg.as_deref()?)?;
                spec = entries.iter().map(|e| e.selector.specificity).max().unwrap_or_default();
                PseudoClass::Has(entries)
            }
            "link" | "any-link" => PseudoClass::Link,
            "visited" => PseudoClass::Visited,
            "checked" => PseudoClass::Checked,
            "disabled" => PseudoClass::Disabled,
            "enabled" => PseudoClass::Enabled,
            "required" => PseudoClass::Required,
            "optional" => PseudoClass::Optional,
            "valid" => PseudoClass::Valid,
            "invalid" | "user-invalid" => PseudoClass::Invalid,
            "focus" | "focus-visible" => PseudoClass::Focus,
            "focus-within" => PseudoClass::FocusWithin,
            "hover" => PseudoClass::Hover,
            "active" => PseudoClass::Active,
            "target" => PseudoClass::Target,
            "scope" => PseudoClass::Scope,
            "placeholder-shown" => PseudoClass::PlaceholderShown,
            "lang" => PseudoClass::Lang(arg?.trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase()),
            // Vendor / unsupported pseudo-classes never match.
            _ => PseudoClass::Any(vec![format!("__never_{name}")]),
        };
        Some((pseudo, spec))
    }

    fn argument(&mut self) -> Option<String> {
        // Assumes current byte is '('.
        self.pos += 1;
        let start = self.pos;
        let mut depth = 1;
        let mut in_string: Option<u8> = None;
        while let Some(b) = self.peek() {
            match in_string {
                Some(q) => {
                    if b == q {
                        in_string = None;
                    }
                }
                None => match b {
                    b'"' | b'\'' => in_string = Some(b),
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            let out = String::from_utf8_lossy(&self.s[start..self.pos]).into_owned();
                            self.pos += 1;
                            return Some(out.trim().to_string());
                        }
                    }
                    _ => {}
                },
            }
            self.pos += 1;
        }
        None
    }

    fn ident(&mut self) -> Option<String> {
        let mut out = String::new();
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b >= 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else if b == b'\\' {
                self.pos += 1;
                if let Some(esc) = self.peek() {
                    out.push(esc as char);
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

pub fn parse_anb(text: &str) -> Option<(i32, i32)> {
    let s: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    if s == "odd" {
        return Some((2, 1));
    }
    if s == "even" {
        return Some((2, 0));
    }
    if let Ok(b) = s.parse::<i32>() {
        return Some((0, b));
    }
    let (a_part, b_part) = s.split_once('n')?;
    let a = match a_part {
        "" | "+" => 1,
        "-" => -1,
        other => other.parse::<i32>().ok()?,
    };
    let b = if b_part.is_empty() {
        0
    } else {
        let cleaned = b_part.strip_prefix('+').unwrap_or(b_part);
        cleaned.parse::<i32>().ok()?
    };
    Some((a, b))
}

/// Dynamic state supplied by the browser when matching.
#[derive(Debug, Default, Clone)]
pub struct MatchContext<'a> {
    pub hover: Option<NodeId>,
    pub active: Option<NodeId>,
    pub focus: Option<NodeId>,
    pub scope: Option<NodeId>,
    pub target: Option<&'a str>,
    pub visited: &'a [NodeId],
}

pub fn matches_selector_list(doc: &Document, node: NodeId, list: &[Selector], ctx: &MatchContext) -> bool {
    list.iter().any(|s| matcher(doc, node, s, ctx))
}

pub fn matcher(doc: &Document, node: NodeId, sel: &Selector, ctx: &MatchContext) -> bool {
    if doc.node(node).is_none() || !doc.node(node).map(|n| n.is_element()).unwrap_or(false) {
        return false;
    }
    let idx = sel.compounds.len() - 1;
    match_from(doc, node, sel, idx, ctx)
}

fn match_from(doc: &Document, node: NodeId, sel: &Selector, idx: usize, ctx: &MatchContext) -> bool {
    if !matches_compound(doc, node, &sel.compounds[idx], ctx) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    match sel.combinators[idx - 1] {
        Combinator::Child => match match_parent(doc, node, ctx) {
            Some(p) => match_from(doc, p, sel, idx - 1, ctx),
            None => false,
        },
        Combinator::Descendant => {
            let mut cur = match_parent(doc, node, ctx);
            while let Some(p) = cur {
                if match_from(doc, p, sel, idx - 1, ctx) {
                    return true;
                }
                cur = match_parent(doc, p, ctx);
            }
            false
        }
        Combinator::NextSibling => match doc.prev_element_sibling(node) {
            Some(s) => match_from(doc, s, sel, idx - 1, ctx),
            None => false,
        },
        Combinator::SubsequentSibling => {
            let mut cur = doc.prev_element_sibling(node);
            while let Some(s) = cur {
                if match_from(doc, s, sel, idx - 1, ctx) {
                    return true;
                }
                cur = doc.prev_element_sibling(s);
            }
            false
        }
    }
}

/// The parent for combinator matching. Inside the shadow tree a style
/// sheet is scoped to, the shadow root's place is taken by its host, which
/// is the top of the tree (`:host .item`, `:host > slot`); nothing outside
/// the host is reachable.
fn match_parent(doc: &Document, node: NodeId, ctx: &MatchContext) -> Option<NodeId> {
    if let Some(root) = ctx.scope {
        if doc.is_shadow_root(root) {
            if doc.host_of(root) == Some(node) {
                return None;
            }
            let p = doc.parent(node)?;
            if p == root {
                return doc.host_of(root);
            }
            return Some(p);
        }
    }
    doc.parent(node)
}

fn matches_compound(doc: &Document, node: NodeId, compound: &CompoundSelector, ctx: &MatchContext) -> bool {
    // Seen from its shadow tree, the host is featureless: only a compound
    // with `:host` can match it.
    if let Some(root) = ctx.scope {
        if doc.is_shadow_root(root) && doc.host_of(root) == Some(node) {
            let has_host = compound
                .simples
                .iter()
                .any(|s| matches!(s, SimpleSelector::PseudoClass(p) if matches!(**p, PseudoClass::Host(_))));
            if !has_host {
                return false;
            }
        }
    }
    compound.simples.iter().all(|s| matches_simple(doc, node, s, ctx))
}

fn matches_simple(doc: &Document, node: NodeId, simple: &SimpleSelector, ctx: &MatchContext) -> bool {
    let elem = match doc.node(node) {
        Some(e) if e.is_element() => e,
        _ => return false,
    };
    match simple {
        SimpleSelector::Universal => true,
        SimpleSelector::Type(t) => elem.tag().eq_ignore_ascii_case(t),
        SimpleSelector::Id(id) => doc.attr(node, "id") == Some(id.as_str()),
        SimpleSelector::Class(c) => doc.has_class(node, c),
        SimpleSelector::Attribute { name, op, value, case_insensitive } => {
            let actual = match doc.attr(node, name) {
                Some(a) => a.to_string(),
                None => return false,
            };
            let (actual_cmp, value_cmp) = if *case_insensitive {
                (actual.to_ascii_lowercase(), value.to_ascii_lowercase())
            } else {
                (actual.clone(), value.clone())
            };
            match op {
                AttrOp::Exists => true,
                AttrOp::Equals => actual_cmp == value_cmp,
                AttrOp::Includes => actual_cmp.split_ascii_whitespace().any(|w| w == value_cmp),
                AttrOp::DashMatch => actual_cmp == value_cmp || actual_cmp.starts_with(&format!("{}-", value_cmp)),
                AttrOp::Prefix => !value_cmp.is_empty() && actual_cmp.starts_with(&value_cmp),
                AttrOp::Suffix => !value_cmp.is_empty() && actual_cmp.ends_with(&value_cmp),
                AttrOp::Substring => !value_cmp.is_empty() && actual_cmp.contains(&value_cmp),
            }
        }
        SimpleSelector::PseudoClass(p) => matches_pseudo(doc, node, p, ctx),
    }
}

/// Parses a `:has()` argument: a comma-separated list of relative selectors,
/// each optionally led by `>`, `+` or `~`.
fn parse_relative_list(text: &str) -> Option<Vec<HasEntry>> {
    let mut out = Vec::new();
    for part in split_top_level_list(text) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (combinator, rest) = if let Some(r) = part.strip_prefix('>') {
            (RelativeCombinator::Child, r)
        } else if let Some(r) = part.strip_prefix('+') {
            (RelativeCombinator::NextSibling, r)
        } else if let Some(r) = part.strip_prefix('~') {
            (RelativeCombinator::SubsequentSibling, r)
        } else {
            (RelativeCombinator::Descendant, part)
        };
        out.push(HasEntry { combinator, selector: Selector::parse(rest.trim())? });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Splits on commas that are not inside parentheses, brackets or strings.
fn split_top_level_list(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    for (i, ch) in text.char_indices() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(&text[start..i]);
                    start = i + 1;
                }
                _ => {}
            },
        }
    }
    out.push(&text[start..]);
    out
}

thread_local! {
    /// `:has()` answers for the current style pass, keyed by the argument's
    /// address and the element. Without it every ancestor of a large subtree
    /// re-walks its descendants for the same selector.
    static HAS_CACHE: std::cell::RefCell<std::collections::HashMap<(usize, NodeId), bool>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Drops cached `:has()` results. Call before a style pass: the DOM cannot
/// change between the queries of one pass, but it can between passes.
pub fn clear_has_cache() {
    HAS_CACHE.with(|c| c.borrow_mut().clear());
}

fn has_descendant(doc: &Document, node: NodeId, sel: &Selector, ctx: &MatchContext) -> bool {
    let mut stack: Vec<NodeId> = doc.children(node).to_vec();
    while let Some(n) = stack.pop() {
        if doc.node(n).map(|e| e.is_element()).unwrap_or(false) && matcher(doc, n, sel, ctx) {
            return true;
        }
        stack.extend(doc.children(n).iter().copied());
    }
    false
}

fn matches_pseudo(doc: &Document, node: NodeId, pseudo: &PseudoClass, ctx: &MatchContext) -> bool {
    match pseudo {
        PseudoClass::FirstChild => doc.prev_element_sibling(node).is_none(),
        PseudoClass::LastChild => doc.next_element_sibling(node).is_none(),
        PseudoClass::OnlyChild => doc.prev_element_sibling(node).is_none() && doc.next_element_sibling(node).is_none(),
        PseudoClass::NthChild(a, b) => anb_matches(*a, *b, doc.element_index(node, false)),
        PseudoClass::NthLastChild(a, b) => anb_matches(*a, *b, doc.element_index(node, true)),
        PseudoClass::FirstOfType => {
            doc.prev_element_sibling(node).map(|s| doc.tag_name(s) != doc.tag_name(node)).unwrap_or(true)
        }
        PseudoClass::LastOfType => {
            doc.next_element_sibling(node).map(|s| doc.tag_name(s) != doc.tag_name(node)).unwrap_or(true)
        }
        PseudoClass::OnlyOfType => {
            let tag = doc.tag_name(node);
            doc.element_siblings(node).into_iter().filter(|s| doc.tag_name(*s) == tag).count() == 1
        }
        PseudoClass::NthOfType(a, b) => anb_matches(*a, *b, doc.element_index_of_type(node, false)),
        PseudoClass::NthLastOfType(a, b) => anb_matches(*a, *b, doc.element_index_of_type(node, true)),
        PseudoClass::Root => doc.document_element() == Some(node),
        PseudoClass::Empty => doc
            .children(node)
            .iter()
            .all(|c| match doc.node(*c) {
                Some(n) => match &n.node_type {
                    crate::NodeType::Comment(_) => true,
                    crate::NodeType::Text(t) => t.is_empty(),
                    _ => false,
                },
                None => true,
            }),
        PseudoClass::Not(list) => !list.iter().any(|s| matcher(doc, node, s, ctx)),
        PseudoClass::Is(list) | PseudoClass::Where(list) => list.iter().any(|s| matcher(doc, node, s, ctx)),
        PseudoClass::Has(entries) => {
            let key = (pseudo as *const PseudoClass as usize, node);
            if let Some(hit) = HAS_CACHE.with(|c| c.borrow().get(&key).copied()) {
                return hit;
            }
            let matched = entries.iter().any(|entry| match entry.combinator {
                RelativeCombinator::Descendant => has_descendant(doc, node, &entry.selector, ctx),
                RelativeCombinator::Child => doc
                    .element_children(node)
                    .iter()
                    .any(|c| matcher(doc, *c, &entry.selector, ctx)),
                RelativeCombinator::NextSibling => doc
                    .next_element_sibling(node)
                    .map(|s| matcher(doc, s, &entry.selector, ctx))
                    .unwrap_or(false),
                RelativeCombinator::SubsequentSibling => {
                    let mut cur = doc.next_element_sibling(node);
                    while let Some(s) = cur {
                        if matcher(doc, s, &entry.selector, ctx) {
                            return true;
                        }
                        cur = doc.next_element_sibling(s);
                    }
                    false
                }
            });
            HAS_CACHE.with(|c| c.borrow_mut().insert(key, matched));
            matched
        }
        PseudoClass::Link => {
            matches!(doc.tag_name(node), "a" | "area" | "link")
                && doc.attr(node, "href").is_some()
                && !ctx.visited.contains(&node)
        }
        PseudoClass::Visited => ctx.visited.contains(&node),
        PseudoClass::Checked => doc.attr(node, "checked").is_some() || doc.attr(node, "selected").is_some(),
        PseudoClass::Disabled => doc.attr(node, "disabled").is_some(),
        PseudoClass::Enabled => is_form_control(doc.tag_name(node)) && doc.attr(node, "disabled").is_none(),
        PseudoClass::Required => doc.attr(node, "required").is_some(),
        PseudoClass::Optional => is_form_control(doc.tag_name(node)) && doc.attr(node, "required").is_none(),
        PseudoClass::Focus => ctx.focus == Some(node),
        PseudoClass::FocusWithin => {
            let mut cur = ctx.focus;
            let mut depth = 0;
            while let Some(n) = cur {
                if n == node {
                    return true;
                }
                cur = doc.parent(n).or_else(|| doc.host_of(n));
                depth += 1;
                if depth > 512 {
                    break;
                }
            }
            false
        }
        PseudoClass::Hover => ctx.hover == Some(node),
        PseudoClass::Active => ctx.active == Some(node),
        PseudoClass::Target => {
            matches!(ctx.target, Some(t) if doc.attr(node, "id") == Some(t))
        }
        PseudoClass::Scope => ctx.scope.map(|s| s == node).unwrap_or_else(|| doc.document_element() == Some(node)),
        PseudoClass::Host(list) => {
            let host = ctx.scope.and_then(|root| doc.host_of(root));
            if host != Some(node) {
                false
            } else if let Some(list) = list {
                // The argument tests the host as an ordinary element in its
                // own tree (`:host([loaded])`, `:host(:not(.open))`).
                let outer = MatchContext { scope: None, ..ctx.clone() };
                list.iter().any(|sel| matcher(doc, node, sel, &outer))
            } else {
                true
            }
        }
        // Only while the field is empty: typing replaces the placeholder.
        PseudoClass::PlaceholderShown => {
            matches!(doc.tag_name(node), "input" | "textarea")
                && doc.attr(node, "placeholder").is_some()
                && control_value(doc, node).is_empty()
        }
        PseudoClass::Valid => validity(doc, node) == Some(true),
        PseudoClass::Invalid => validity(doc, node) == Some(false),
        PseudoClass::Lang(lang) => {
            let mut cur = Some(node);
            while let Some(n) = cur {
                if let Some(l) = doc.attr(n, "lang").or_else(|| doc.attr(n, "xml:lang")) {
                    let l = l.to_ascii_lowercase();
                    return l == *lang || l.starts_with(&format!("{lang}-"));
                }
                cur = doc.parent(n);
            }
            false
        }
        PseudoClass::Any(_) => false,
    }
}

/// The value constraint validation sees: a textarea's text, a select's
/// selected (or first) option, an input's `value`.
fn control_value(doc: &Document, node: NodeId) -> String {
    match doc.tag_name(node) {
        "textarea" => doc.text_content(node),
        "select" => {
            // Options directly inside the select or inside an optgroup.
            let mut opts: Vec<NodeId> = Vec::new();
            for c in doc.children(node).iter().copied() {
                match doc.tag_name(c) {
                    "option" => opts.push(c),
                    "optgroup" => opts.extend(doc.children(c).iter().copied().filter(|o| doc.tag_name(*o) == "option")),
                    _ => {}
                }
            }
            let pick = opts
                .iter()
                .find(|o| doc.attr(**o, "selected").is_some())
                .or(opts.first())
                .copied();
            pick.map(|o| doc.attr(o, "value").map(|v| v.to_string()).unwrap_or_else(|| doc.text_content(o).trim().to_string()))
                .unwrap_or_default()
        }
        _ => doc.attr(node, "value").unwrap_or("").to_string(),
    }
}

/// Constraint validation for `:valid`/`:invalid`: `None` for an element
/// that is not a candidate (not a submittable control, disabled, read-only,
/// or a button), else whether its value satisfies `required`, the email/url
/// syntax and number range. Chromium's test page marks the empty required
/// name field red through `input:invalid`.
fn validity(doc: &Document, node: NodeId) -> Option<bool> {
    let tag = doc.tag_name(node);
    if !matches!(tag, "input" | "select" | "textarea") || doc.attr(node, "disabled").is_some() {
        return None;
    }
    let ty = doc.attr(node, "type").unwrap_or("text").to_ascii_lowercase();
    if tag == "input" && matches!(ty.as_str(), "hidden" | "submit" | "reset" | "button" | "image") {
        return None;
    }
    if tag != "select" && doc.attr(node, "readonly").is_some() {
        return None;
    }
    let value = control_value(doc, node);
    let required = doc.attr(node, "required").is_some();
    if tag == "input" && matches!(ty.as_str(), "checkbox" | "radio") {
        return Some(!required || doc.attr(node, "checked").is_some() || ty == "radio");
    }
    if value.is_empty() {
        return Some(!required);
    }
    let ok = match ty.as_str() {
        "email" if tag == "input" => value.split(',').all(|v| {
            let v = v.trim();
            matches!(v.split_once('@'), Some((a, b)) if !a.is_empty() && !b.is_empty() && !v.contains(' '))
        }),
        "url" if tag == "input" => value.split_once(':').is_some_and(|(scheme, _)| {
            !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        }),
        "number" | "range" if tag == "input" => match value.trim().parse::<f64>() {
            Ok(n) => {
                let bound = |a: &str| doc.attr(node, a).and_then(|v| v.trim().parse::<f64>().ok());
                bound("min").is_none_or(|m| n >= m) && bound("max").is_none_or(|m| n <= m)
            }
            Err(_) => false,
        },
        _ => true,
    };
    Some(ok)
}

fn is_form_control(tag: &str) -> bool {
    matches!(
        tag,
        "input" | "button" | "select" | "textarea" | "option" | "optgroup" | "fieldset"
    )
}

/// A structural pseudo-class whose answer depends only on where an element
/// sits among its siblings, never on live state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StructuralTest {
    FirstChild,
    LastChild,
    OnlyChild,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
}

/// Where an element sits among its siblings, 1-based. The style cache keys on
/// the *answers* of the structural tests a page uses, not on the raw position,
/// so two rows that both match `:nth-child(odd)` share one computed style.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SiblingPosition {
    pub index: usize,
    pub count: usize,
    pub type_index: usize,
    pub type_count: usize,
}

impl StructuralTest {
    pub fn matches(self, pos: SiblingPosition) -> bool {
        match self {
            StructuralTest::FirstChild => pos.index == 1,
            StructuralTest::LastChild => pos.index == pos.count,
            StructuralTest::OnlyChild => pos.count == 1,
            StructuralTest::NthChild(a, b) => anb_matches(a, b, pos.index),
            StructuralTest::NthLastChild(a, b) => {
                anb_matches(a, b, (pos.count + 1).saturating_sub(pos.index))
            }
            StructuralTest::FirstOfType => pos.type_index == 1,
            StructuralTest::LastOfType => pos.type_index == pos.type_count,
            StructuralTest::OnlyOfType => pos.type_count == 1,
            StructuralTest::NthOfType(a, b) => anb_matches(a, b, pos.type_index),
            StructuralTest::NthLastOfType(a, b) => {
                anb_matches(a, b, (pos.type_count + 1).saturating_sub(pos.type_index))
            }
        }
    }

    fn of(pseudo: &PseudoClass) -> Option<StructuralTest> {
        Some(match pseudo {
            PseudoClass::FirstChild => StructuralTest::FirstChild,
            PseudoClass::LastChild => StructuralTest::LastChild,
            PseudoClass::OnlyChild => StructuralTest::OnlyChild,
            PseudoClass::NthChild(a, b) => StructuralTest::NthChild(*a, *b),
            PseudoClass::NthLastChild(a, b) => StructuralTest::NthLastChild(*a, *b),
            PseudoClass::FirstOfType => StructuralTest::FirstOfType,
            PseudoClass::LastOfType => StructuralTest::LastOfType,
            PseudoClass::OnlyOfType => StructuralTest::OnlyOfType,
            PseudoClass::NthOfType(a, b) => StructuralTest::NthOfType(*a, *b),
            PseudoClass::NthLastOfType(a, b) => StructuralTest::NthLastOfType(*a, *b),
            _ => return None,
        })
    }
}

/// Whether one selector's match on an element is a function of facts a style
/// cache can key on: the element's own tag and attributes, its ancestors' tag
/// and attributes (through the parent's computed style), and the answers of
/// the structural pseudo-classes listed in `tests`. Returns `None` when the
/// selector reads anything else — a sibling combinator, a pseudo-class that
/// depends on live state (`:hover`, `:checked`, `:link`, `:has()`, `:empty`,
/// `:scope`, `:host()`), or a structural test on an ancestor.
///
/// This is the exclusion list the cache depends on: a wrong `Some` here is a
/// wrong computed style, so anything not proven static returns `None`.
pub fn selector_cache_tests(sel: &Selector) -> Option<Vec<StructuralTest>> {
    if sel
        .combinators
        .iter()
        .any(|c| matches!(c, Combinator::NextSibling | Combinator::SubsequentSibling))
    {
        return None;
    }
    let last = sel.compounds.len().checked_sub(1)?;
    let mut tests = Vec::new();
    for (i, compound) in sel.compounds.iter().enumerate() {
        let subject = i == last;
        for simple in &compound.simples {
            if !simple_cache_static(simple, subject, &mut tests) {
                return None;
            }
        }
    }
    Some(tests)
}

fn simple_cache_static(
    simple: &SimpleSelector,
    subject: bool,
    tests: &mut Vec<StructuralTest>,
) -> bool {
    match simple {
        SimpleSelector::Universal
        | SimpleSelector::Type(_)
        | SimpleSelector::Id(_)
        | SimpleSelector::Class(_)
        | SimpleSelector::Attribute { .. } => true,
        SimpleSelector::PseudoClass(pc) => match &**pc {
            // `:root` is answered by the ancestor chain the key already holds.
            PseudoClass::Root => true,
            // The arguments of `:not`/`:is`/`:where` test the same element.
            // A compound-only argument adds only facts the key holds (an
            // element's own attributes); a complex one would read ancestors'
            // positions, which the key does not hold.
            PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
                list.iter().all(|inner| {
                    inner.pseudo_element.is_none()
                        && inner.compounds.len() == 1
                        && inner.compounds[0]
                            .simples
                            .iter()
                            .all(|s| simple_cache_static(s, subject, tests))
                })
            }
            other => {
                if !subject {
                    return false;
                }
                match StructuralTest::of(other) {
                    Some(t) => {
                        tests.push(t);
                        true
                    }
                    None => false,
                }
            }
        },
    }
}

fn anb_matches(a: i32, b: i32, index: usize) -> bool {
    let i = index as i32;
    if a == 0 {
        return i == b;
    }
    let diff = i - b;
    diff % a == 0 && diff / a >= 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_is_a_pseudo_element() {
        let sel = Selector::parse("#host::part(btn)").expect("parse part selector");
        assert_eq!(sel.pseudo_element.as_deref(), Some("part(btn)"));
        assert_eq!(sel.compounds.len(), 1);
        assert_eq!(sel.compounds[0].specificity.c, 1);
    }

    #[test]
    fn parses_compound_and_specificity() {
        let s = Selector::parse("div.foo#bar[data-x=\"1\"]").unwrap();
        assert_eq!(s.compounds.len(), 1);
        assert_eq!(s.specificity, Specificity { a: 1, b: 2, c: 1 });
    }

    #[test]
    fn parses_combinators() {
        let s = Selector::parse("main > ul li + a ~ span").unwrap();
        assert_eq!(s.compounds.len(), 5);
        assert_eq!(
            s.combinators,
            vec![
                Combinator::Child,
                Combinator::Descendant,
                Combinator::NextSibling,
                Combinator::SubsequentSibling
            ]
        );
    }

    #[test]
    fn parses_has_relative_selectors() {
        let s = Selector::parse("article:has(> img, + .note)").unwrap();
        match &s.compounds[0].simples[1] {
            SimpleSelector::PseudoClass(p) => match &**p {
                PseudoClass::Has(entries) => {
                    assert_eq!(entries.len(), 2);
                    assert_eq!(entries[0].combinator, RelativeCombinator::Child);
                    assert_eq!(entries[1].combinator, RelativeCombinator::NextSibling);
                }
                other => panic!("expected :has, got {other:?}"),
            },
            other => panic!("expected a pseudo-class, got {other:?}"),
        }
    }

    #[test]
    fn parses_pseudo_elements_and_not() {
        let s = Selector::parse("p::before").unwrap();
        assert_eq!(s.pseudo_element.as_deref(), Some("before"));
        let s = Selector::parse("a:not(.x, .y):hover").unwrap();
        assert_eq!(s.compounds[0].simples.len(), 3);
    }

    #[test]
    fn nth_formulas() {
        assert_eq!(parse_anb("2n+1"), Some((2, 1)));
        assert_eq!(parse_anb("odd"), Some((2, 1)));
        assert_eq!(parse_anb("-n+3"), Some((-1, 3)));
        assert_eq!(parse_anb("3"), Some((0, 3)));
        assert!(anb_matches(2, 1, 3));
        assert!(!anb_matches(2, 1, 4));
        assert!(anb_matches(-1, 3, 2));
    }
}
