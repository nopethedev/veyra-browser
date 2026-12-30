//! The cascade: matching rules to elements, ordering declarations by origin,
//! importance and specificity, inheritance, custom properties and `var()`.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use veyra_common::{Color, ColorProfiles, Point, Rect, Url};
use veyra_dom::selector::{CompoundSelector, PseudoClass, SiblingPosition, SimpleSelector, StructuralTest};
use veyra_dom::{matcher, Combinator, Document, MatchContext, NodeId, Selector, Specificity};
use veyra_common::Size;

static STYLE_CHILD_SUBTREE_SKIPS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Number of descendant subtrees skipped by `style_children` because the
/// parent's memo key id and the DOM subtree epochs proved nothing changed.
pub fn style_children_skip_count() -> u64 {
    STYLE_CHILD_SUBTREE_SKIPS.load(std::sync::atomic::Ordering::Relaxed)
}

use crate::parser::{
    media_matches, parse_declarations, parse_stylesheet, ContainerQuery, Declaration, MediaCondition,
    Origin, StyleRule, Stylesheet,
};
use crate::style::{ComputedStyle, ContainerType, StyleCtx};
use crate::values::BoxSizing;
use crate::ua::UA_CSS;
use crate::values::{Display, Length, MediaEnv};

/// One winning declaration, with the selector that supplied it.
#[derive(Debug, Clone)]
pub struct CascadedDeclaration {
    pub property: String,
    pub value: String,
    pub selector: String,
    pub origin: Origin,
    pub important: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    Placeholder,
}

impl PseudoElement {
    pub fn css_name(&self) -> &'static str {
        match self {
            PseudoElement::Before => "before",
            PseudoElement::After => "after",
            PseudoElement::Marker => "marker",
            PseudoElement::Placeholder => "placeholder",
        }
    }
    pub fn parse(name: &str) -> Option<PseudoElement> {
        Some(match name {
            "before" => PseudoElement::Before,
            "after" => PseudoElement::After,
            "marker" => PseudoElement::Marker,
            "placeholder" => PseudoElement::Placeholder,
            _ => return None,
        })
    }
}

/// Ceiling on memo entries. A page that never stops adding classes would
/// otherwise grow it for as long as it stays open.
const MEMO_CAP: usize = 120_000;

#[derive(Debug, Default, Clone)]
pub struct StyleStats {
    pub elements: usize,
    pub matched_rules: usize,
    pub candidates: usize,
    pub declarations: usize,
    pub pseudo_elements: usize,
    /// Elements served from the style memo instead of the cascade.
    pub style_cache_hits: usize,
    /// Entries in the memo at the end of the pass, and how many times it was
    /// thrown away early (a cap or an invalidation).
    pub style_cache_entries: usize,
    pub style_cache_resets: usize,
    pub ms: u64,
    pub sheets: usize,
    pub css_bytes: usize,
}

/// How far a change to one class can reach, from what the loaded selectors
/// do with it. Ordered: each level restyles a superset of the one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClassReach {
    /// No selector mentions the class: no style can change.
    None,
    /// Only the element's own compound tests it: the element restyles, and
    /// its descendants only through what they inherit.
    Subject,
    /// A descendant or child combinator follows it: the element's subtree.
    Subtree,
    /// A sibling combinator follows it, or it sits inside `:is()`, `:not()`,
    /// `:has()` and the like: restyle from the parent.
    Siblings,
}

#[derive(Default)]
struct ClassReachIndex {
    key: u64,
    classes: HashMap<String, ClassReach>,
    /// What a `[class…]` attribute selector can see of any class change.
    any_class: ClassReach,
}

impl Default for ClassReach {
    fn default() -> Self {
        ClassReach::None
    }
}

fn position_reach(sel: &Selector, i: usize) -> ClassReach {
    if sel.combinators[i.min(sel.combinators.len())..]
        .iter()
        .any(|c| matches!(c, Combinator::NextSibling | Combinator::SubsequentSibling))
    {
        ClassReach::Siblings
    } else if i + 1 >= sel.compounds.len() {
        ClassReach::Subject
    } else {
        ClassReach::Subtree
    }
}

/// Records what `simple` (in a compound whose change reaches `reach`) does
/// with classes. A compound-only argument of `:not()`/`:is()`/`:where()`
/// tests the same element as the compound it sits in; any other selector
/// argument (complex ones, `:has()`, `:host()`) is assumed to reach siblings.
fn note_class_use(index: &mut ClassReachIndex, simple: &SimpleSelector, reach: ClassReach) {
    use veyra_dom::selector::{AttrOp, PseudoClass};
    match simple {
        SimpleSelector::Class(c) => {
            let e = index.classes.entry(c.clone()).or_default();
            *e = (*e).max(reach);
        }
        // `[class]` only tests presence, which a change between two
        // non-empty lists keeps (the caller handles a list becoming empty).
        SimpleSelector::Attribute { name, op, .. } if name.eq_ignore_ascii_case("class") && *op != AttrOp::Exists => {
            index.any_class = index.any_class.max(reach);
        }
        SimpleSelector::PseudoClass(pc) => {
            let (list, nested): (Vec<&Selector>, bool) = match &**pc {
                PseudoClass::Not(l) | PseudoClass::Is(l) | PseudoClass::Where(l) => (l.iter().collect(), false),
                PseudoClass::Host(Some(l)) => (l.iter().collect(), true),
                PseudoClass::Has(entries) => (entries.iter().map(|e| &e.selector).collect(), true),
                _ => (Vec::new(), false),
            };
            for inner in list {
                let compound_only = !nested && inner.compounds.len() == 1;
                for compound in &inner.compounds {
                    for simple in &compound.simples {
                        note_class_use(index, simple, if compound_only { reach } else { ClassReach::Siblings });
                    }
                }
            }
        }
        _ => {}
    }
}

/// What a rule's subject selector requires of an element, for restyling
/// only the elements a stylesheet change can reach.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InvalidationKey {
    Id(String),
    Class(String),
    Tag(String),
}

impl InvalidationKey {
    pub fn matches(&self, doc: &Document, node: NodeId) -> bool {
        match self {
            InvalidationKey::Id(v) => doc.attr(node, "id") == Some(v.as_str()),
            InvalidationKey::Class(v) => doc
                .attr(node, "class")
                .map(|c| c.split_ascii_whitespace().any(|x| x == v))
                .unwrap_or(false),
            InvalidationKey::Tag(v) => doc.tag_name(node).eq_ignore_ascii_case(v),
        }
    }
}

/// Text identity of a rule: selector, declarations and conditions.
fn rule_signature(rule: &StyleRule) -> String {
    let mut sig = rule.selector_text.clone();
    for d in &rule.declarations {
        sig.push('|');
        sig.push_str(&d.name);
        sig.push(':');
        sig.push_str(&d.value);
        if d.important {
            sig.push('!');
        }
    }
    sig.push_str(&format!("|{:?}|{:?}|{:?}", rule.media, rule.layer, rule.container));
    sig
}

/// Subject keys of one rule; `None` when some selector has none.
fn rule_keys(rule: &StyleRule) -> Option<Vec<InvalidationKey>> {
    let mut out = Vec::new();
    for sel in &rule.selectors {
        let compound = sel.compounds.last()?;
        let mut key = None;
        for simple in &compound.simples {
            match simple {
                SimpleSelector::Id(v) => key = Some(InvalidationKey::Id(v.clone())),
                SimpleSelector::Class(v) if !matches!(key, Some(InvalidationKey::Id(_))) => {
                    key = Some(InvalidationKey::Class(v.clone()))
                }
                SimpleSelector::Type(v) if key.is_none() => key = Some(InvalidationKey::Tag(v.clone())),
                _ => {}
            }
        }
        out.push(key?);
    }
    Some(out)
}

fn sheet_keys(sheet: &Stylesheet) -> Option<Vec<InvalidationKey>> {
    let mut out = Vec::new();
    for rule in &sheet.rules {
        out.extend(rule_keys(rule)?);
    }
    Some(out)
}

#[derive(Default)]
struct RuleIndex {
    /// (sheet index, rule index, pseudo mask) where sheet 0 is the UA sheet.
    /// Mask bits: 1 normal, 2 `::before`, 4 `::after`, 8 other pseudo-element.
    entries: Vec<(usize, usize, u8)>,
    by_id: HashMap<String, Vec<u32>>,
    by_class: HashMap<String, Vec<u32>>,
    by_tag: HashMap<String, Vec<u32>>,
    universal: Vec<u32>,
    /// Per entry: for each of its selectors, the hashed ids, classes and
    /// tags that some strict ancestor of the subject must carry. `None` when
    /// a selector has no such requirement, so the entry can never be skipped.
    ancestors: Vec<Option<Vec<Vec<u32>>>>,
    /// Per entry: every selector of the rule is a pure function of the facts a
    /// style-cache key holds (see `selector_cache_tests`). An element with any
    /// entry that is not is never served from the cache.
    cacheable: Vec<bool>,
    /// Per entry: some selector tests the subject's sibling position or uses a
    /// sibling combinator. Only those rules can change an existing child's
    /// style when a sibling is added or removed.
    position_sensitive: Vec<bool>,
    /// Any selector anywhere uses `:has()`, whose answer can change for an
    /// ancestor or sibling on a child-list mutation.
    has_relative: bool,
    /// Every structural test used by a cacheable rule, deduplicated. The key
    /// records which of them an element passes, so a page's `:nth-child` rules
    /// do not force a key per position.
    struct_tests: Vec<StructuralTest>,
    /// Pseudo-element bits (as in `entries`) of rules whose subject could be
    /// any element, and those of rules whose subject is a named tag. An
    /// element outside both sets has no pseudo-element cascade to run: the
    /// only pseudo rules in the UA sheet are `q::before` and `q::after`, and
    /// running a cascade for them on every other element cost half of all
    /// cascades on a 12,007-element page.
    pseudo_any: u8,
    pseudo_by_tag: HashMap<String, u8>,
    /// Subject tags that `:*-of-type` rules ask about; empty with
    /// `of_type_any` false means no of-type rule exists. `of_type_any` is set
    /// when a rule uses an of-type pseudo-class without a type tag.
    of_type_tags: std::collections::HashSet<String>,
    of_type_any: bool,
}

/// Hash of an ancestor feature: kind byte (`#` id, `.` class, ` ` tag)
/// then the name (tags lower-cased, as the matcher compares them).
fn feature_hash(kind: u8, name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5 ^ kind as u32;
    h = h.wrapping_mul(0x0100_0193);
    for b in name.bytes() {
        let b = if kind == b' ' { b.to_ascii_lowercase() } else { b };
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    h
}

/// A 2,048-bit Bloom filter of the ids, classes and tags on an element's
/// ancestors. A descendant selector whose ancestor features are not all in
/// the filter cannot match, so the matcher never walks to the root for it
/// (`.navbar a` tested against every link in a 1,400-row table).
struct AncestorFilter([u64; 32]);

impl AncestorFilter {
    fn insert(&mut self, h: u32) {
        let a = (h & 2047) as usize;
        let b = ((h >> 11) & 2047) as usize;
        self.0[a >> 6] |= 1 << (a & 63);
        self.0[b >> 6] |= 1 << (b & 63);
    }
    fn may_contain(&self, h: u32) -> bool {
        let a = (h & 2047) as usize;
        let b = ((h >> 11) & 2047) as usize;
        self.0[a >> 6] & (1 << (a & 63)) != 0 && self.0[b >> 6] & (1 << (b & 63)) != 0
    }
    fn of(doc: &Document, node: NodeId) -> AncestorFilter {
        let mut f = AncestorFilter([0; 32]);
        let mut cur = doc.parent(node);
        while let Some(p) = cur {
            if doc.is_element(p) {
                f.insert(feature_hash(b' ', doc.tag_name(p)));
                if let Some(id) = doc.attr(p, "id") {
                    f.insert(feature_hash(b'#', id));
                }
                if let Some(classes) = doc.attr(p, "class") {
                    for c in classes.split_ascii_whitespace() {
                        f.insert(feature_hash(b'.', c));
                    }
                }
            }
            cur = doc.parent(p);
        }
        f
    }
}

/// Whether any selector in a rule reads sibling position or a sibling
/// combinator, so adding/removing a child can change an existing sibling's
/// style. `:empty` is excluded: it depends on the element's own children, and
/// the element whose child list changed is restyled on its own.
fn compound_has_relative(c: &CompoundSelector) -> bool {
    c.simples.iter().any(|s| match s {
        SimpleSelector::PseudoClass(pc) => match &**pc {
            PseudoClass::Has(_) => true,
            PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
                list.iter().any(selector_has_relative)
            }
            _ => false,
        },
        _ => false,
    })
}

fn selector_has_relative(sel: &Selector) -> bool {
    sel.compounds.iter().any(compound_has_relative)
}

fn simple_position_sensitive(s: &SimpleSelector) -> bool {
    match s {
        SimpleSelector::PseudoClass(pc) => match &**pc {
            PseudoClass::FirstChild
            | PseudoClass::LastChild
            | PseudoClass::OnlyChild
            | PseudoClass::NthChild(..)
            | PseudoClass::NthLastChild(..)
            | PseudoClass::FirstOfType
            | PseudoClass::LastOfType
            | PseudoClass::OnlyOfType
            | PseudoClass::NthOfType(..)
            | PseudoClass::NthLastOfType(..) => true,
            PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
                list.iter().any(selector_position_sensitive)
            }
            _ => false,
        },
        _ => false,
    }
}

fn selector_position_sensitive(sel: &Selector) -> bool {
    sel.combinators.iter().any(|c| {
        matches!(c, Combinator::NextSibling | Combinator::SubsequentSibling)
    }) || sel
        .compounds
        .last()
        .is_some_and(|c| c.simples.iter().any(simple_position_sensitive))
}

/// Drop the subject's pure-position pseudo-classes so a rule can be tested
/// for reach without knowing which sibling positions a later mutation gives.
/// Returns `None` for nested positional tests, which stay conservative.
fn relaxed_subject(compound: &CompoundSelector) -> Option<CompoundSelector> {
    let mut out = compound.clone();
    let mut simples = Vec::with_capacity(out.simples.len());
    for s in out.simples.drain(..) {
        match &s {
            SimpleSelector::PseudoClass(pc) => match &**pc {
                PseudoClass::FirstChild
                | PseudoClass::LastChild
                | PseudoClass::OnlyChild
                | PseudoClass::NthChild(..)
                | PseudoClass::NthLastChild(..)
                | PseudoClass::FirstOfType
                | PseudoClass::LastOfType
                | PseudoClass::OnlyOfType
                | PseudoClass::NthOfType(..)
                | PseudoClass::NthLastOfType(..) => {}
                PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
                    if list.iter().any(selector_position_sensitive) {
                        return None;
                    }
                    simples.push(s);
                }
                PseudoClass::Has(_) => return None,
                _ => simples.push(s),
            },
            _ => simples.push(s),
        }
    }
    if simples.is_empty() {
        simples.push(SimpleSelector::Universal);
    }
    out.simples = simples;
    Some(out)
}

fn relaxed_selector(sel: &Selector) -> Option<Selector> {
    let mut out = sel.clone();
    let last = out.compounds.last()?;
    *out.compounds.last_mut()? = relaxed_subject(last)?;
    Some(out)
}

fn pseudo_has_of_type(pc: &PseudoClass) -> bool {
    match pc {
        PseudoClass::FirstOfType
        | PseudoClass::LastOfType
        | PseudoClass::OnlyOfType
        | PseudoClass::NthOfType(..)
        | PseudoClass::NthLastOfType(..) => true,
        PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => list.iter().any(|sel| {
            sel.compounds.last().is_some_and(|c| {
                c.simples
                    .iter()
                    .any(|s| matches!(s, SimpleSelector::PseudoClass(p) if pseudo_has_of_type(p)))
            })
        }),
        _ => false,
    }
}

/// Counts the asked-of-type tags among `kids`, in first-seen order. Only tags
/// some `:*-of-type` selector names get an entry.
fn of_type_counts<'a>(
    doc: &'a Document,
    kids: &[NodeId],
    tags: &std::collections::HashSet<String>,
) -> Vec<(&'a str, usize)> {
    let mut counts: Vec<(&'a str, usize)> = Vec::with_capacity(tags.len().min(kids.len()));
    if tags.is_empty() {
        return counts;
    }
    for k in kids {
        let tag = doc.tag_name(*k);
        if !tags.contains(tag) {
            continue;
        }
        if let Some(e) = counts.iter_mut().find(|(t, _)| *t == tag) {
            e.1 += 1;
        } else {
            counts.push((tag, 1));
        }
    }
    counts
}

impl RuleIndex {
    fn add(&mut self, sheet: usize, rule: usize, selectors: &[Selector], plain: bool) {
        let eid = self.entries.len() as u32;
        // A rule inside a container query, or one with any selector that reads
        // live state, makes every element it is a candidate for uncacheable.
        let mut cacheable = plain;
        for sel in selectors {
            match veyra_dom::selector::selector_cache_tests(sel) {
                Some(tests) => {
                    for t in tests {
                        if !self.struct_tests.contains(&t) {
                            self.struct_tests.push(t);
                        }
                    }
                }
                None => cacheable = false,
            }
        }
        let mut mask = 0u8;
        for sel in selectors {
            mask |= match sel.pseudo_element.as_deref() {
                None => 1,
                Some("before") => 2,
                Some("after") => 4,
                Some(_) => 8,
            };
        }
        self.entries.push((sheet, rule, mask));
        self.cacheable.push(cacheable);
        self.position_sensitive
            .push(selectors.iter().any(selector_position_sensitive));
        self.has_relative |= selectors.iter().any(selector_has_relative);
        for sel in selectors {
            let Some(name) = sel.pseudo_element.as_deref() else { continue };
            let bit = match name {
                "before" => 2u8,
                "after" => 4,
                _ => 8,
            };
            let tag = sel.compounds.last().and_then(|c| {
                c.simples.iter().find_map(|simple| match simple {
                    SimpleSelector::Type(t) if t != "*" => Some(t.clone()),
                    _ => None,
                })
            });
            match tag {
                Some(t) => *self.pseudo_by_tag.entry(t.to_ascii_lowercase()).or_default() |= bit,
                None => self.pseudo_any |= bit,
            }
        }
        // Which subject tags an `:*-of-type` test can apply to. Only those
        // tags need a type index and count in the key's SiblingPosition.
        for sel in selectors {
            let Some(compound) = sel.compounds.last() else { continue };
            let has_of_type = compound
                .simples
                .iter()
                .any(|s| matches!(s, SimpleSelector::PseudoClass(pc) if pseudo_has_of_type(pc)));
            if !has_of_type {
                continue;
            }
            let tag = compound.simples.iter().find_map(|simple| match simple {
                SimpleSelector::Type(t) if t != "*" => Some(t.to_ascii_lowercase()),
                _ => None,
            });
            match tag {
                Some(t) => {
                    self.of_type_tags.insert(t);
                }
                None => self.of_type_any = true,
            }
        }
        // Compound i must match a strict ancestor of the subject exactly when
        // the combinator to its right is a descendant or child combinator: an
        // ancestor of a sibling (or of an ancestor) is still an ancestor.
        let mut reqs: Vec<Vec<u32>> = Vec::new();
        let mut filterable = !selectors.is_empty();
        for sel in selectors {
            let mut req = Vec::new();
            for (i, comb) in sel.combinators.iter().enumerate() {
                if !matches!(comb, Combinator::Descendant | Combinator::Child) {
                    continue;
                }
                let Some(compound) = sel.compounds.get(i) else { continue };
                for simple in &compound.simples {
                    match simple {
                        SimpleSelector::Id(v) => req.push(feature_hash(b'#', v)),
                        SimpleSelector::Class(v) => req.push(feature_hash(b'.', v)),
                        SimpleSelector::Type(v) if v != "*" => req.push(feature_hash(b' ', v)),
                        _ => {}
                    }
                }
            }
            if req.is_empty() || sel.combinators.len() + 1 != sel.compounds.len() {
                filterable = false;
            }
            reqs.push(req);
        }
        self.ancestors.push(if filterable { Some(reqs) } else { None });
        for sel in selectors {
            if sel
                .pseudo_element
                .as_deref()
                .is_some_and(|p| p.starts_with("part("))
            {
                // A document `::part()` rule is matched against a node inside
                // the host's shadow tree, but the selector's subject is the
                // host; index it as universal so the part node is a candidate.
                self.universal.push(eid);
                continue;
            }
            let Some(compound) = sel.compounds.last() else { continue };
            let mut id: Option<&String> = None;
            let mut class: Option<&String> = None;
            let mut tag: Option<&String> = None;
            for simple in &compound.simples {
                match simple {
                    SimpleSelector::Id(v) => id = Some(v),
                    SimpleSelector::Class(v) => class = Some(v),
                    SimpleSelector::Type(v) => tag = Some(v),
                    _ => {}
                }
            }
            if let Some(id) = id {
                self.by_id.entry(id.clone()).or_default().push(eid);
            } else if let Some(class) = class {
                self.by_class.entry(class.clone()).or_default().push(eid);
            } else if let Some(tag) = tag {
                self.by_tag.entry(tag.to_ascii_lowercase()).or_default().push(eid);
            } else {
                self.universal.push(eid);
            }
        }
    }

    /// Whether any indexed rule whose subject could be this node targets
    /// `want` (2 `::before`, 4 `::after`, 8 other pseudo-element). Cheap test
    /// without building a candidate vec: only skips work when the answer is
    /// definitely no; ancestor filtering is left to `candidates`.
    fn has_pseudo_candidate(&self, doc: &Document, node: NodeId, want: u8) -> bool {
        if self.universal.iter().any(|e| self.entries[*e as usize].2 & want != 0) {
            return true;
        }
        if let Some(id) = doc.attr(node, "id") {
            if let Some(rules) = self.by_id.get(id) {
                if rules.iter().any(|e| self.entries[*e as usize].2 & want != 0) {
                    return true;
                }
            }
        }
        if let Some(classes) = doc.attr(node, "class") {
            for class in classes.split_ascii_whitespace() {
                if let Some(rules) = self.by_class.get(class) {
                    if rules.iter().any(|e| self.entries[*e as usize].2 & want != 0) {
                        return true;
                    }
                }
            }
        }
        let tag = doc.tag_name(node);
        if let Some(rules) = self.by_tag.get(tag) {
            if rules.iter().any(|e| self.entries[*e as usize].2 & want != 0) {
                return true;
            }
        }
        if tag.bytes().any(|b| b.is_ascii_uppercase()) {
            if let Some(rules) = self.by_tag.get(&tag.to_ascii_lowercase()) {
                if rules.iter().any(|e| self.entries[*e as usize].2 & want != 0) {
                    return true;
                }
            }
        }
        false
    }

    fn candidates(&self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Vec<u32> {
        let want = match pseudo {
            // Part rules are pseudo-element selectors but apply to the normal
            // style of a node inside the host's shadow tree.
            None => 1u8 | 8,
            Some("before") => 2,
            Some("after") => 4,
            Some(_) => 8,
        };
        let mut out = self.universal.clone();
        if let Some(id) = doc.attr(node, "id") {
            if let Some(rules) = self.by_id.get(id) {
                out.extend_from_slice(rules);
            }
        }
        if let Some(classes) = doc.attr(node, "class") {
            for class in classes.split_ascii_whitespace() {
                if let Some(rules) = self.by_class.get(class) {
                    out.extend_from_slice(rules);
                }
            }
        }
        let tag = doc.tag_name(node).to_ascii_lowercase();
        if let Some(rules) = self.by_tag.get(&tag) {
            out.extend_from_slice(rules);
        }
        out.sort_unstable();
        out.dedup();
        out.retain(|eid| self.entries[*eid as usize].2 & want != 0);
        // Shadow trees match across host boundaries, which the plain parent
        // chain below does not follow; keep every candidate there.
        if doc.shadow_roots.is_empty() && out.iter().any(|e| self.ancestors[*e as usize].is_some()) {
            let filter = AncestorFilter::of(doc, node);
            out.retain(|eid| match &self.ancestors[*eid as usize] {
                None => true,
                Some(sels) => sels.iter().any(|req| req.iter().all(|h| filter.may_contain(*h))),
            });
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionEventKind {
    Run,
    Start,
    End,
    Cancel,
}

impl TransitionEventKind {
    pub fn name(self) -> &'static str {
        match self {
            TransitionEventKind::Run => "transitionrun",
            TransitionEventKind::Start => "transitionstart",
            TransitionEventKind::End => "transitionend",
            TransitionEventKind::Cancel => "transitioncancel",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TransitionEvent {
    pub node: NodeId,
    pub kind: TransitionEventKind,
    pub property: String,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationEventKind {
    Start,
    End,
    Iteration,
    Cancel,
}

impl AnimationEventKind {
    pub fn name(self) -> &'static str {
        match self {
            AnimationEventKind::Start => "animationstart",
            AnimationEventKind::End => "animationend",
            AnimationEventKind::Iteration => "animationiteration",
            AnimationEventKind::Cancel => "animationcancel",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnimationEvent {
    pub node: NodeId,
    pub kind: AnimationEventKind,
    pub name: String,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaapiKind {
    Animation,
    Transition,
}

#[derive(Debug, Clone)]
pub struct WaapiTiming {
    pub delay_ms: f64,
    pub duration_ms: f64,
    pub iterations: f64,
    pub direction: &'static str,
    pub fill: &'static str,
    pub easing: String,
}

/// A snapshot of one laid-out box for scroll/view timeline evaluation.
#[derive(Debug, Clone)]
pub struct TimelineNode {
    pub parent: Option<NodeId>,
    /// Document tree order used when resolving `timeline-scope` names.
    pub order: usize,
    /// Padding box in document coordinates: the scrollport for a scroller.
    pub rect: Rect,
    pub scroll_size: Size,
    pub is_scroll_container: bool,
    pub root_scroller: bool,
    pub scroll: Point,
}

/// Geometry the style engine needs to resolve scroll and view timelines.
/// Built from layout after it runs; empty when the page has no scroll-driven
/// animations, so ordinary pages pay nothing for it.
#[derive(Debug, Clone)]
pub struct TimelineEnv {
    pub viewport: Size,
    pub root_scroll: Point,
    pub root_content_size: Size,
    pub root_node: Option<NodeId>,
    pub nodes: HashMap<NodeId, TimelineNode>,
}

#[derive(Debug, Clone)]
pub struct WaapiTimelineInfo {
    pub kind: &'static str,
    pub source: Option<NodeId>,
    pub subject: Option<NodeId>,
    pub axis: &'static str,
    pub inset: String,
    pub progress: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct WaapiAnimationInfo {
    pub kind: WaapiKind,
    pub id: u64,
    pub node: NodeId,
    pub name: String,
    pub play_state: &'static str,
    pub current_time_ms: Option<f64>,
    pub timing: WaapiTiming,
    pub active_time_ms: f64,
    pub progress: Option<f32>,
    pub current_iteration: Option<f64>,
    pub end_time_ms: f64,
    pub playback_rate: f64,
    pub is_css: bool,
    pub timeline: Option<WaapiTimelineInfo>,
    pub composite: &'static str,
    pub replace_state: &'static str,
}

#[derive(Debug, Clone)]
struct RetiredWaapi {
    kind: WaapiKind,
    id: u64,
    node: NodeId,
    name: String,
    play_state: &'static str,
    timing: WaapiTiming,
    end_time_ms: f64,
    playback_rate: f64,
    is_css: bool,
    composite: &'static str,
    replace_state: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineScroller {
    Root,
    Nearest,
    Node(NodeId),
}

/// A resolved (or still named) scroll/view timeline binding on an animation.
#[derive(Debug, Clone)]
pub enum TimelineBinding {
    Scroll { scroller: TimelineScroller, axis: crate::style::TimelineAxis },
    View {
        subject: NodeId,
        scroller: TimelineScroller,
        axis: crate::style::TimelineAxis,
        inset_start: crate::style::TimelineInset,
        inset_end: crate::style::TimelineInset,
    },
    Named(String),
    Inactive,
}

#[derive(Debug, Clone)]
struct ActiveAnimation {
    id: u64,
    node: NodeId,
    slot: usize,
    name: String,
    duration_ms: f32,
    delay_ms: f32,
    iteration_count: f32,
    direction: crate::style::AnimationDirection,
    fill_mode: crate::style::AnimationFillMode,
    play_state: crate::style::AnimationPlayState,
    timing: crate::style::TransitionTiming,
    steps: Vec<crate::parser::KeyframeStep>,
    elapsed_ms: f64,
    last_tick: Instant,
    playback_rate: f32,
    script_override: Option<crate::style::AnimationPlayState>,
    started: bool,
    finished: bool,
    iteration_fired: u32,
    scripted: bool,
    idle: bool,
    timeline: Option<TimelineBinding>,
    range_start: crate::style::AnimationRangeEdge,
    range_end: crate::style::AnimationRangeEdge,
    composite: crate::style::CompositeOperation,
    persisted: bool,
    removed: bool,
}

impl ActiveAnimation {
    fn elapsed_at(&self, now: Instant) -> f64 {
        if self.play_state == crate::style::AnimationPlayState::Running && !self.finished {
            (self.elapsed_ms
                + now.saturating_duration_since(self.last_tick).as_secs_f64()
                    * 1000.0
                    * self.playback_rate as f64)
                .max(0.0)
        } else {
            self.elapsed_ms
        }
    }

    fn active_time_at(&self, now: Instant) -> f64 {
        self.elapsed_at(now) - self.delay_ms as f64
    }

    fn end_time_ms(&self) -> f64 {
        if self.iteration_count.is_infinite() {
            f64::INFINITY
        } else {
            self.delay_ms as f64
                + self.iteration_count as f64 * self.duration_ms.max(0.0) as f64
        }
    }
}

fn animation_waapi_timing(a: &ActiveAnimation) -> WaapiTiming {
    let direction = match a.direction {
        crate::style::AnimationDirection::Normal => "normal",
        crate::style::AnimationDirection::Reverse => "reverse",
        crate::style::AnimationDirection::Alternate => "alternate",
        crate::style::AnimationDirection::AlternateReverse => "alternate-reverse",
    };
    let fill = match a.fill_mode {
        crate::style::AnimationFillMode::None => "none",
        crate::style::AnimationFillMode::Forwards => "forwards",
        crate::style::AnimationFillMode::Backwards => "backwards",
        crate::style::AnimationFillMode::Both => "both",
    };
    WaapiTiming {
        delay_ms: a.delay_ms as f64,
        duration_ms: a.duration_ms.max(0.0) as f64,
        iterations: a.iteration_count as f64,
        direction,
        fill,
        easing: a.timing.css(),
    }
}

#[derive(Debug, Clone, Copy)]
struct ViewRanges {
    cover: [f32; 2],
    contain: [f32; 2],
    entry: [f32; 2],
    exit: [f32; 2],
    entry_crossing: [f32; 2],
    exit_crossing: [f32; 2],
}

#[derive(Debug, Clone)]
struct DesiredAnimation {
    slot: usize,
    name: String,
    duration_ms: f32,
    delay_ms: f32,
    iteration_count: f32,
    direction: crate::style::AnimationDirection,
    fill_mode: crate::style::AnimationFillMode,
    play_state: crate::style::AnimationPlayState,
    timing: crate::style::TransitionTiming,
    timeline_spec: Option<crate::style::AnimationTimelineSpec>,
    range_start: crate::style::AnimationRangeEdge,
    range_end: crate::style::AnimationRangeEdge,
    composite: crate::style::CompositeOperation,
}

fn desired_animations(style: &ComputedStyle) -> Vec<DesiredAnimation> {
    let at = |len: usize, i: usize| if len == 0 { 0 } else { i % len };
    let mut out = Vec::new();
    for (slot, raw_name) in style.animation_names.iter().enumerate() {
        let name = raw_name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("none") {
            continue;
        }
        out.push(DesiredAnimation {
            slot,
            name: name.to_string(),
            duration_ms: style
                .animation_durations
                .get(at(style.animation_durations.len(), slot))
                .copied()
                .unwrap_or(0.0),
            delay_ms: style
                .animation_delays
                .get(at(style.animation_delays.len(), slot))
                .copied()
                .unwrap_or(0.0),
            iteration_count: style
                .animation_iteration_counts
                .get(at(style.animation_iteration_counts.len(), slot))
                .copied()
                .unwrap_or(1.0),
            direction: style
                .animation_directions
                .get(at(style.animation_directions.len(), slot))
                .copied()
                .unwrap_or(crate::style::AnimationDirection::Normal),
            fill_mode: style
                .animation_fill_modes
                .get(at(style.animation_fill_modes.len(), slot))
                .copied()
                .unwrap_or(crate::style::AnimationFillMode::None),
            play_state: style
                .animation_play_states
                .get(at(style.animation_play_states.len(), slot))
                .copied()
                .unwrap_or(crate::style::AnimationPlayState::Running),
            timing: style
                .animation_timings
                .get(at(style.animation_timings.len(), slot))
                .copied()
                .unwrap_or(crate::style::TransitionTiming::Ease),
            timeline_spec: style
                .animation_timelines
                .get(at(style.animation_timelines.len(), slot))
                .cloned(),
            range_start: style
                .animation_range_starts
                .get(at(style.animation_range_starts.len(), slot))
                .copied()
                .unwrap_or(crate::style::AnimationRangeEdge::Normal),
            range_end: style
                .animation_range_ends
                .get(at(style.animation_range_ends.len(), slot))
                .copied()
                .unwrap_or(crate::style::AnimationRangeEdge::Normal),
            composite: style
                .animation_compositions
                .get(at(style.animation_compositions.len(), slot))
                .copied()
                .unwrap_or(crate::style::CompositeOperation::Replace),
        });
    }
    out
}

#[derive(Debug, Clone)]
struct ActiveTransition {
    id: u64,
    node: NodeId,
    property: String,
    start_style: Rc<ComputedStyle>,
    elapsed_ms: f64,
    last_tick: std::time::Instant,
    playback_rate: f32,
    paused: bool,
    duration_ms: f32,
    delay_ms: f32,
    timing: crate::style::TransitionTiming,
    run_fired: bool,
    start_fired: bool,
}

impl ActiveTransition {
    fn elapsed_at(&self, now: Instant) -> f64 {
        if self.paused {
            self.elapsed_ms
        } else {
            (self.elapsed_ms
                + now.saturating_duration_since(self.last_tick).as_secs_f64()
                    * 1000.0
                    * self.playback_rate as f64)
                .max(0.0)
        }
    }

    fn end_time_ms(&self) -> f64 {
        self.delay_ms as f64 + self.duration_ms.max(0.0) as f64
    }
}

fn transition_waapi_timing(t: &ActiveTransition) -> WaapiTiming {
    WaapiTiming {
        delay_ms: t.delay_ms as f64,
        duration_ms: t.duration_ms.max(0.0) as f64,
        iterations: 1.0,
        direction: "normal",
        fill: "backwards",
        easing: t.timing.css(),
    }
}

pub struct StyleEngine {
    pub ua: Stylesheet,
    /// Whether `ua` carries the quirks-mode additions.
    ua_quirks: bool,
    pub author: Vec<Stylesheet>,
    /// Shadow scope for each author sheet (`None` for document sheets).
    pub author_scopes: Vec<Option<NodeId>>,
    /// Built-in colour profiles resolved from the loaded `@color-profile` rules.
    pub color_profiles: ColorProfiles,
    rule_index: RuleIndex,
    pub media: MediaEnv,
    pub root_font_size: f32,
    pub hover: Option<NodeId>,
    pub active: Option<NodeId>,
    pub focus: Option<NodeId>,
    pub target: Option<String>,
    pub visited: Vec<NodeId>,
    pub styles: veyra_dom::NodeMap<Rc<ComputedStyle>>,
    pub pseudo: HashMap<(NodeId, PseudoElement), Rc<ComputedStyle>>,
    /// Cascade-layer rank for every layer of every sheet, `[0]` being the UA
    /// sheet. Indexed like `author` is: `layer_ranks[sheet][rule.layer]`.
    layer_ranks: Vec<Vec<u32>>,
    pub stats: StyleStats,
    pub fallback: ComputedStyle,
    class_reach: std::cell::RefCell<ClassReachIndex>,
    /// Memo of computed styles, keyed by everything the cascade can read about
    /// an element (see `StyleKey`). It survives between passes: a restyle after
    /// a DOM change hits it for every element the change did not touch. See
    /// `clear_style_memo` for what throws it away.
    style_cache: HashMap<u64, Vec<MemoEntry>, FxBuild>,
    memo_entries: usize,
    /// Per-node hash of its tag and attribute set, with the document attribute
    /// epoch it was built at. A restyle reuses it while the epoch matches.
    fact_hashes: HashMap<NodeId, (u64, u64), FxBuild>,
    next_style_key: u32,
    /// Memo key id of every element, kept so a restyle can read its parent's
    /// key instead of rebuilding the ancestor chain from the DOM each time.
    /// Exact because it is dropped whenever the facts a key holds change (see
    /// `invalidate_keys`), not verified on read.
    node_keys: HashMap<NodeId, u32, FxBuild>,
    /// Per element: the proof that its whole subtree can be skipped in
    /// `style_children`. Holds (DOM style epoch, shadow epoch, memo key id of
    /// the element, number of elements below it) recorded when the subtree was
    /// last styled in full. A skip needs every field to still match.
    clean_subtrees: HashMap<NodeId, (u64, u64, u32, u64), FxBuild>,
    /// True inside `compute()`, which clears `styles` and `pseudo` before the
    /// walk. Skipping a child subtree there would leave its styles missing.
    in_full_pass: bool,
    /// The document base a cached style may have resolved a URL against.
    memo_base: Option<Url>,
    /// Set when the document uses a query container: `cq` units resolve
    /// against a container's size, which the key does not hold, so nothing is
    /// cached until the sheets change.
    memo_unsafe: bool,
    memo_resets: usize,
    /// Structural tests the cacheable rules use; empty means no test is
    /// needed and two same-looking elements always share a key.
    struct_tests: Vec<StructuralTest>,
    /// Whether this pass may use the cache: no shadow tree (its scoping is not
    /// in the key) and a chain that has been cacheable all the way up.
    cache_pass: bool,
    /// Which pseudo-elements any loaded rule targets: bit 2 `::before`, bit 4
    /// `::after`, as in `RuleIndex::entries`. When no rule targets one, its
    /// cascade per element cannot produce `content` and is skipped.
    pseudo_masks: u8,
    /// Whether any declaration that won a cascade so far uses a `ch` or `ex`
    /// unit, the only lengths the document-wide font ratios can move. A page
    /// with none of them needs no restyle when the ratios change.
    font_units_used: std::cell::Cell<bool>,
    /// Computed-style entries rewritten since the page last read this list.
    /// `style_changes_all` means the whole map was rebuilt or cleared, so the
    /// consumer must scan all entries once.
    pub style_changes_all: bool,
    transition_targets: HashMap<NodeId, Rc<ComputedStyle>>,
    /// Interned whole computed styles: fingerprint -> distinct values.
    style_intern: HashMap<u64, Vec<Rc<ComputedStyle>>>,
    active_transitions: Vec<ActiveTransition>,
    pending_transition_events: Vec<TransitionEvent>,
    active_animations: Vec<ActiveAnimation>,
    /// Layout snapshot for scroll-driven animations; `None` unless needed.
    pub timeline_env: Option<TimelineEnv>,
    pending_animation_events: Vec<AnimationEvent>,
    next_waapi_id: u64,
    cancelled_animations: Vec<(NodeId, usize, String)>,
    retired_waapi: Vec<RetiredWaapi>,
    pub changed_style_nodes: Vec<NodeId>,
    pub changed_style_pseudos: Vec<(NodeId, PseudoElement)>,
}

/// Fast hasher for memo lookups. The memo keys are already compared in full
/// on every hit, so the hash only has to spread them; this avoids paying for
/// SipHash on every tag and attribute string of every element in a restyle.
#[derive(Default)]
struct FxHasher {
    h: u64,
}
const FX_K: u64 = 0x517cc1b727220a95;

#[inline]
fn fx_add(mut h: u64, v: u64) -> u64 {
    h = (h.rotate_left(5) ^ v).wrapping_mul(FX_K);
    h
}

#[inline]
fn fx_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    h = fx_add(h, bytes.len() as u64);
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let mut v = 0u64;
        for (i, b) in chunk.iter().enumerate() {
            v |= (*b as u64) << (8 * i);
        }
        h = fx_add(h, v);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut v = 0u64;
        for (i, b) in rem.iter().enumerate() {
            v |= (*b as u64) << (8 * i);
        }
        h = fx_add(h, v);
    }
    h
}

impl std::hash::Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.h
    }
    fn write(&mut self, bytes: &[u8]) {
        self.h = fx_bytes(self.h, bytes);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.h = fx_add(self.h, i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.h = fx_add(self.h, i);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.h = fx_add(self.h, i as u64);
    }
}

type FxBuild = std::hash::BuildHasherDefault<FxHasher>;

/// Everything the cascade can read about one element that a key can hold:
/// its tag and full attribute set, the answers of the structural tests its
/// candidate rules use, and its parent's key. Anything else a selector could
/// read makes its rule uncacheable (`selector_cache_tests`), so an element
/// whose candidates include such a rule never reaches this map.
///
/// Only stored on a miss: a lookup hashes the facts straight from the DOM and
/// compares them against stored entries without allocating.
struct StyleKey {
    tag: String,
    attrs: Vec<(String, String)>,
    struct_bits: Vec<u64>,
    parent: Option<u32>,
}

impl StyleKey {
    fn of(
        doc: &Document,
        node: NodeId,
        parent: Option<u32>,
        bits: &[u64],
    ) -> StyleKey {
        StyleKey {
            tag: doc.tag_name(node).to_string(),
            attrs: doc.attrs(node).to_vec(),
            struct_bits: bits.to_vec(),
            parent,
        }
    }

    /// Compares this stored key with the current DOM facts for `node` without
    /// cloning anything.
    fn matches(
        &self,
        doc: &Document,
        node: NodeId,
        parent: Option<u32>,
        bits: &[u64],
    ) -> bool {
        self.parent == parent
            && self.tag.as_str() == doc.tag_name(node)
            && self.struct_bits.as_slice() == bits
            && self.attrs.as_slice() == doc.attrs(node)
    }
}

/// Hash of the facts a key holds, from the DOM, without building a key.
/// `bits` are the structural test answers for this element, at most 8 words
/// (the memo is off above 512 tests).
fn fact_hash(doc: &Document, node: NodeId) -> u64 {
    let mut h = 0x9e37_79b9_7f4a_7c15u64;
    h = fx_bytes(h, doc.tag_name(node).as_bytes());
    let attrs = doc.attrs(node);
    h = fx_add(h, attrs.len() as u64);
    for (k, v) in attrs {
        h = fx_bytes(h, k.as_bytes());
        h = fx_bytes(h, v.as_bytes());
    }
    h
}

fn key_hash_from_fact(fact: u64, parent: Option<u32>, bits: &[u64]) -> u64 {
    let mut h = fx_add(fact, bits.len() as u64);
    for w in bits {
        h = fx_add(h, *w);
    }
    fx_add(h, parent.map(|p| p as u64 + 1).unwrap_or(0))
}

struct MemoEntry {
    key: StyleKey,
    style: Rc<ComputedStyle>,
    id: u32,
}


fn tests_need_type_counts(tests: &[StructuralTest]) -> bool {
    tests.iter().any(|t| {
        matches!(
            t,
            StructuralTest::FirstOfType
                | StructuralTest::LastOfType
                | StructuralTest::OnlyOfType
                | StructuralTest::NthOfType(..)
                | StructuralTest::NthLastOfType(..)
        )
    })
}

impl StyleEngine {
    /// How far adding or removing `class` on an element can change styles.
    /// Built once per set of loaded sheets.
    pub fn class_reach(&self, class: &str) -> ClassReach {
        let key = self
            .sheets_fingerprint()
            .wrapping_mul(1_000_003)
            .wrapping_add(self.ua.rules.len() as u64);
        let mut index = self.class_reach.borrow_mut();
        if index.key != key || key == 0 {
            *index = ClassReachIndex { key, ..Default::default() };
            for sheet in std::iter::once(&self.ua).chain(self.author.iter()) {
                for rule in &sheet.rules {
                    for sel in &rule.selectors {
                        for (i, compound) in sel.compounds.iter().enumerate() {
                            let reach = position_reach(sel, i);
                            for simple in &compound.simples {
                                note_class_use(&mut index, simple, reach);
                            }
                        }
                    }
                }
            }
        }
        index.classes.get(class).copied().unwrap_or_default().max(index.any_class)
    }

    /// Restyles one element whose own selector matches may have changed but
    /// whose descendants' may not (`ClassReach::Subject`): when its computed
    /// style comes out the same, nothing below it can change either.
    pub fn restyle_element(&mut self, doc: &Document, node: NodeId) {
        if !doc.is_element(node) {
            return;
        }
        let Some(old) = self.styles.get(&node).cloned() else {
            self.restyle_subtree(doc, node);
            return;
        };
        let parent_style = doc
            .parent(node)
            .and_then(|p| self.styles.get(&p).cloned())
            .unwrap_or_else(|| Rc::new(self.fallback.clone()));
        self.note_memo_env(doc);
        let parent_key = self.parent_key_of(doc, node);
        let pos = self.position_of(doc, node);
        let (style, _kid) =
            self.styled(doc, node, &parent_style, parent_key, parent_key.is_some(), pos);
        if *style != *old {
            self.restyle_subtree(doc, node);
            return;
        }
        // Same style: keep the shared allocation so paint sees no change, but
        // its `::before`/`::after` may still have matched differently.
        self.pseudo.remove(&(node, PseudoElement::Before));
        self.pseudo.remove(&(node, PseudoElement::After));
        self.compute_pseudos(doc, node, &old);
    }
    /// Lower-case names of the attributes any loaded rule can observe: tested
    /// by a selector (`[aria-expanded="true"]`) or read by `attr()`. A change
    /// to any other non-presentational attribute cannot alter a style.
    pub fn referenced_attributes(&self) -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        for sheet in std::iter::once(&self.ua).chain(self.author.iter()) {
            for rule in &sheet.rules {
                collect_selector_attrs(&rule.selector_text, &mut out);
                for d in &rule.declarations {
                    if d.value.contains("attr(") {
                        collect_attr_functions(&d.value, &mut out);
                    }
                }
            }
        }
        out
    }

    /// Changes whenever the set of author sheets or their rules changes.
    pub fn sheets_fingerprint(&self) -> u64 {
        let mut h = self.author.len() as u64;
        for sheet in &self.author {
            h = h.wrapping_mul(1_000_003).wrapping_add(sheet.rules.len() as u64);
            h = h.wrapping_mul(1_000_003).wrapping_add(sheet.bytes as u64);
            h = h.wrapping_mul(1_000_003).wrapping_add(sheet.color_profiles.len() as u64);
        }
        h
    }

    /// Builds the built-in profile map from every loaded sheet; later rules
    /// override earlier ones, and an unusable rule clears its own alias.
    fn collect_color_profiles(&self) -> ColorProfiles {
        let mut profiles = ColorProfiles::default();
        for sheet in std::iter::once(&self.ua).chain(self.author.iter()) {
            for rule in &sheet.color_profiles {
                match rule.builtin() {
                    Some(profile) => profiles.define(&rule.name, profile),
                    None => profiles.remove(&rule.name),
                }
            }
        }
        profiles
    }

    pub fn color_profiles(&self) -> &ColorProfiles {
        &self.color_profiles
    }

    pub fn new() -> StyleEngine {
        let base = Url::parse("about:blank").unwrap();
        let ua = parse_stylesheet(UA_CSS, &base, Origin::UserAgent);
        StyleEngine {
            ua,
            ua_quirks: false,
            author: Vec::new(),
            author_scopes: Vec::new(),
            color_profiles: ColorProfiles::default(),
            rule_index: RuleIndex::default(),
            layer_ranks: Vec::new(),
            media: MediaEnv::default(),
            root_font_size: 16.0,
            hover: None,
            active: None,
            focus: None,
            target: None,
            visited: Vec::new(),
            styles: Default::default(),
            pseudo: HashMap::new(),
            stats: StyleStats::default(),
            fallback: ComputedStyle::initial(),
            class_reach: Default::default(),
            style_cache: HashMap::default(),
            memo_entries: 0,
            fact_hashes: HashMap::default(),
            next_style_key: 0,
            node_keys: HashMap::default(),
            clean_subtrees: HashMap::default(),
            in_full_pass: false,
            memo_base: None,
            memo_unsafe: false,
            memo_resets: 0,
            struct_tests: Vec::new(),
            cache_pass: false,
            pseudo_masks: 0xFF,
            font_units_used: std::cell::Cell::new(false),
            style_changes_all: false,
            transition_targets: HashMap::default(),
            style_intern: HashMap::default(),
            active_transitions: Vec::new(),
            pending_transition_events: Vec::new(),
            active_animations: Vec::new(),
            timeline_env: None,
            pending_animation_events: Vec::new(),
            next_waapi_id: 1,
            cancelled_animations: Vec::new(),
            retired_waapi: Vec::new(),
            changed_style_nodes: Vec::new(),
            changed_style_pseudos: Vec::new(),
        }
    }

    /// Hands the page the style entries rewritten since the last call. The
    /// caller returns the emptied vectors through `recycle_style_changes` so
    /// their buffers are reused.
    pub fn take_style_changes(
        &mut self,
    ) -> (bool, Vec<NodeId>, Vec<(NodeId, PseudoElement)>) {
        (
            std::mem::replace(&mut self.style_changes_all, false),
            std::mem::take(&mut self.changed_style_nodes),
            std::mem::take(&mut self.changed_style_pseudos),
        )
    }

    pub fn recycle_style_changes(
        &mut self,
        mut nodes: Vec<NodeId>,
        mut pseudos: Vec<(NodeId, PseudoElement)>,
    ) {
        nodes.clear();
        pseudos.clear();
        self.changed_style_nodes = nodes;
        self.changed_style_pseudos = pseudos;
    }

    fn put_style(&mut self, node: NodeId, style: Rc<ComputedStyle>) {
        let now = std::time::Instant::now();
        self.sync_animations(node, &style, now);
        let old = self.styles.get(&node).cloned();
        let prev_target = self.transition_targets.get(&node).cloned();
        if old.is_some() || prev_target.is_some() {
            // What the page showed just before this style change.
            let old_displayed = match (&old, &prev_target) {
                (Some(d), _) => d.clone(),
                (None, Some(t)) => self.render_transition_style(node, t, now),
                _ => style.clone(),
            };
            let old_target = prev_target.unwrap_or_else(|| old_displayed.clone());
            let changed = crate::style::changed_transition_properties(&old_target, &style);
            if !changed.is_empty() {
                let current = if self.active_transitions.iter().any(|t| t.node == node) {
                    self.render_transition_style(node, &old_target, now)
                } else {
                    old_displayed.clone()
                };
                let mut cancelled: Vec<(NodeId, String, f64)> = Vec::new();
                for key in changed {
                    let old = self
                        .active_transitions
                        .iter()
                        .find(|t| t.node == node && t.property == key)
                        .cloned();
                    if let Some(t) = &old {
                        let elapsed = t.elapsed_at(now);
                        cancelled.push((node, key.clone(), elapsed));
                        self.retire_waapi(
                            WaapiKind::Transition,
                            t.id,
                            t.node,
                            t.property.clone(),
                            "idle",
                            transition_waapi_timing(t),
                            t.end_time_ms(),
                            t.playback_rate as f64,
                            false,
                        );
                    }
                    self.active_transitions.retain(|t| !(t.node == node && t.property == key));
                    if let Some((duration_ms, delay_ms, timing)) = style.transition_for(&key) {
                        let id = self.next_waapi_id;
                        self.next_waapi_id += 1;
                        self.active_transitions.push(ActiveTransition {
                            id,
                            node,
                            property: key.clone(),
                            start_style: current.clone(),
                            elapsed_ms: 0.0,
                            last_tick: now,
                            playback_rate: 1.0,
                            paused: false,
                            duration_ms,
                            delay_ms,
                            timing,
                            run_fired: true,
                            start_fired: false,
                        });
                        self.pending_transition_events.push(TransitionEvent {
                            node,
                            kind: TransitionEventKind::Run,
                            property: key,
                            elapsed_ms: 0.0,
                        });
                    }
                }
                for (n, property, elapsed_ms) in cancelled {
                    self.pending_transition_events.push(TransitionEvent {
                        node: n,
                        kind: TransitionEventKind::Cancel,
                        property,
                        elapsed_ms,
                    });
                }
            }
            // A transition whose property left the new transition-property list
            // is cancelled, as CSS Transitions specifies.
            let mut removed: Vec<ActiveTransition> = Vec::new();
            self.active_transitions.retain(|t| {
                if t.node == node && style.transition_for(&t.property).is_none() {
                    removed.push(t.clone());
                    false
                } else {
                    true
                }
            });
            for t in removed {
                let elapsed = t.elapsed_at(now);
                self.pending_transition_events.push(TransitionEvent {
                    node,
                    kind: TransitionEventKind::Cancel,
                    property: t.property.clone(),
                    elapsed_ms: elapsed,
                });
                let timing = transition_waapi_timing(&t);
                let end_time = t.end_time_ms();
                let rate = t.playback_rate as f64;
                self.retire_waapi(
                    WaapiKind::Transition,
                    t.id,
                    t.node,
                    t.property,
                    "idle",
                    timing,
                    end_time,
                    rate,
                    false,
                );
            }
        }
        self.transition_targets.insert(node, style.clone());
        let animated = self.render_animation_style(node, &style, now);
        let has_active = self.active_transitions.iter().any(|t| t.node == node);
        let displayed = if has_active {
            self.render_transition_style(node, &animated, now)
        } else {
            animated
        };
        if old.as_ref().is_some_and(|o| Rc::ptr_eq(o, &displayed) || **o == *displayed) {
            return;
        }
        let displayed = self.intern_style(displayed);
        self.styles.insert(node, displayed);
        if !self.style_changes_all {
            self.changed_style_nodes.push(node);
        }
    }

    /// Drops spare hash-map buckets and style interning buckets after a load.
    pub fn shrink_to_fit(&mut self) {
        self.styles.shrink_to_fit();
        self.pseudo.shrink_to_fit();
        self.style_intern.shrink_to_fit();
        for b in self.style_intern.values_mut() { b.shrink_to_fit(); }
        self.style_cache.shrink_to_fit();
        for b in self.style_cache.values_mut() { b.shrink_to_fit(); }
        self.transition_targets.shrink_to_fit();
        self.fact_hashes.shrink_to_fit();
        self.node_keys.shrink_to_fit();
        self.changed_style_nodes.shrink_to_fit();
        self.changed_style_pseudos.shrink_to_fit();
    }

    /// Live allocated bytes for the style maps and unique computed values.
    pub fn memory_bytes(&self) -> (usize, usize) {
        let mut maps = self.styles.capacity() * std::mem::size_of::<(NodeId, Rc<ComputedStyle>)>();
        maps += self.pseudo.capacity() * std::mem::size_of::<((NodeId, PseudoElement), Rc<ComputedStyle>)>();
        maps += self.style_intern.capacity() * std::mem::size_of::<(u64, Vec<Rc<ComputedStyle>>)>();
        for b in self.style_intern.values() { maps += b.capacity() * std::mem::size_of::<Rc<ComputedStyle>>(); }
        maps += self.transition_targets.capacity() * std::mem::size_of::<(NodeId, Rc<ComputedStyle>)>();
        maps += self.fact_hashes.capacity() * std::mem::size_of::<(NodeId, (u64, u64))>();
        maps += self.node_keys.capacity() * std::mem::size_of::<(NodeId, u32)>();
        let values = self.style_intern.values().map(|b| b.len()).sum::<usize>() * std::mem::size_of::<ComputedStyle>();
        (maps + values, values / std::mem::size_of::<ComputedStyle>())
    }

    fn intern_style(&mut self, style: Rc<ComputedStyle>) -> Rc<ComputedStyle> {
        let h = style.fingerprint();
        let bucket = self.style_intern.entry(h).or_default();
        for existing in bucket.iter() {
            if **existing == *style {
                return existing.clone();
            }
        }
        bucket.push(style.clone());
        style
    }

    fn keyframe_steps_for(&self, name: &str) -> Option<Vec<crate::parser::KeyframeStep>> {
        std::iter::once(&self.ua)
            .chain(self.author.iter())
            .rev()
            .find_map(|sheet| {
                sheet
                    .keyframes
                    .iter()
                    .rev()
                    .find(|k| k.name == name)
                    .map(|k| k.steps.clone())
            })
    }

    /// Updates the layout geometry snapshot. Returns true when the snapshot
    /// changed and active scroll-driven animations need a restyle.
    pub fn set_timeline_env(&mut self, env: TimelineEnv) -> bool {
        let changed = match &self.timeline_env {
            None => true,
            Some(old) => {
                old.viewport != env.viewport
                    || old.root_scroll != env.root_scroll
                    || old.root_content_size != env.root_content_size
                    || old.root_node != env.root_node
                    || old.nodes.len() != env.nodes.len()
                    || old.nodes.iter().any(|(n, a)| {
                        env.nodes.get(n).map_or(true, |b| {
                            a.parent != b.parent
                                || a.rect != b.rect
                                || a.scroll_size != b.scroll_size
                                || a.is_scroll_container != b.is_scroll_container
                                || a.root_scroller != b.root_scroller
                                || a.scroll != b.scroll
                        })
                    })
            }
        };
        self.timeline_env = Some(env);
        if changed { self.has_scroll_timeline_animations() } else { false }
    }

    pub fn clear_timeline_env(&mut self) {
        self.timeline_env = None;
    }

    pub fn has_scroll_timeline_animations(&self) -> bool {
        self.active_animations.iter().any(|a| a.timeline.is_some())
    }

    /// Nodes with active animations whose progress depends on scroll geometry.
    pub fn scroll_timeline_animation_nodes(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        for a in &self.active_animations {
            if a.timeline.is_some() && !a.idle && !out.contains(&a.node) {
                out.push(a.node);
            }
        }
        out
    }

    /// Live root-scroll update without rebuilding geometry.
    pub fn set_root_scroll(&mut self, scroll: Point) -> bool {
        let Some(env) = self.timeline_env.as_mut() else { return false };
        if env.root_scroll == scroll {
            return false;
        }
        env.root_scroll = scroll;
        self.has_scroll_timeline_animations()
    }

    /// Live nested-scroller offset update without rebuilding geometry.
    pub fn set_node_scroll(&mut self, node: NodeId, scroll: Point) -> bool {
        let Some(env) = self.timeline_env.as_mut() else { return false };
        let Some(n) = env.nodes.get_mut(&node) else { return false };
        if n.scroll == scroll {
            return false;
        }
        n.scroll = scroll;
        self.has_scroll_timeline_animations()
    }

    fn style_for_lookup(&self, node: NodeId, self_node: NodeId, self_style: &ComputedStyle) -> Option<Rc<ComputedStyle>> {
        if node == self_node {
            return Some(Rc::new(self_style.clone()));
        }
        self.styles.get(&node).cloned()
    }

    fn binding_from_declaring_style(
        &self,
        declaring: NodeId,
        style: &ComputedStyle,
        name: &str,
    ) -> Option<TimelineBinding> {
        if let Some(idx) = style.scroll_timeline_names.iter().position(|n| n == name) {
            let axis = style
                .scroll_timeline_axes
                .get(if style.scroll_timeline_axes.is_empty() { 0 } else { idx % style.scroll_timeline_axes.len() })
                .copied()
                .unwrap_or(crate::style::TimelineAxis::Block);
            return Some(TimelineBinding::Scroll { scroller: TimelineScroller::Node(declaring), axis });
        }
        if let Some(idx) = style.view_timeline_names.iter().position(|n| n == name) {
            let at = |len: usize, i: usize| if len == 0 { 0 } else { i % len };
            let axis = style
                .view_timeline_axes
                .get(at(style.view_timeline_axes.len(), idx))
                .copied()
                .unwrap_or(crate::style::TimelineAxis::Block);
            let (inset_start, inset_end) = style
                .view_timeline_insets
                .get(at(style.view_timeline_insets.len(), idx))
                .copied()
                .unwrap_or((crate::style::TimelineInset::Auto, crate::style::TimelineInset::Auto));
            return Some(TimelineBinding::View {
                subject: declaring,
                scroller: TimelineScroller::Nearest,
                axis,
                inset_start,
                inset_end,
            });
        }
        None
    }

    fn binding_for(
        &self,
        node: NodeId,
        style: &ComputedStyle,
        spec: &crate::style::AnimationTimelineSpec,
    ) -> TimelineBinding {
        use crate::style::{AnimationTimelineSpec, ScrollScroller, TimelineAxis};
        match spec {
            AnimationTimelineSpec::Auto => TimelineBinding::Inactive,
            AnimationTimelineSpec::None => TimelineBinding::Inactive,
            AnimationTimelineSpec::Scroll { scroller, axis } => {
                let scroller = match scroller {
                    ScrollScroller::Root => TimelineScroller::Root,
                    ScrollScroller::Nearest => TimelineScroller::Nearest,
                    ScrollScroller::SelfElement => TimelineScroller::Node(node),
                };
                TimelineBinding::Scroll { scroller, axis: *axis }
            }
            AnimationTimelineSpec::View { axis, inset_start, inset_end } => TimelineBinding::View {
                subject: node,
                scroller: TimelineScroller::Nearest,
                axis: *axis,
                inset_start: *inset_start,
                inset_end: *inset_end,
            },
            AnimationTimelineSpec::Named(name) => {
                if let Some(b) = self.binding_from_declaring_style(node, style, name) {
                    return b;
                }
                if let Some(env) = &self.timeline_env {
                    let mut cur = env.nodes.get(&node).and_then(|n| n.parent);
                    while let Some(anc) = cur {
                        if let Some(st) = self.styles.get(&anc) {
                            if let Some(b) = self.binding_from_declaring_style(anc, st, name) {
                                return b;
                            }
                        }
                        cur = env.nodes.get(&anc).and_then(|n| n.parent);
                    }
                    if let Some(b) = self.find_scoped_binding(env, node, name) {
                        return b;
                    }
                }
                TimelineBinding::Named(name.clone())
            }
        }
    }

    fn resolve_named_binding(&self, owner: NodeId, name: &str) -> Option<TimelineBinding> {
        let env = self.timeline_env.as_ref()?;
        // A named timeline declared on the animated element itself.
        if let Some(st) = self.styles.get(&owner) {
            if let Some(b) = self.binding_from_declaring_style(owner, st, name) {
                return Some(b);
            }
        }
        let mut cur = env.nodes.get(&owner).and_then(|n| n.parent);
        while let Some(anc) = cur {
            if let Some(st) = self.styles.get(&anc) {
                if let Some(b) = self.binding_from_declaring_style(anc, st, name) {
                    return Some(b);
                }
            }
            cur = env.nodes.get(&anc).and_then(|n| n.parent);
        }
        self.find_scoped_binding(env, owner, name)
    }

    /// Resolves a named timeline declared anywhere inside the subtree of an
    /// ancestor whose `timeline-scope` lists `name` (CSS Scroll-driven
    /// Animations). Nearest scope ancestor wins; declarations are taken in
    /// document tree order.
    fn find_scoped_binding(
        &self,
        env: &TimelineEnv,
        owner: NodeId,
        name: &str,
    ) -> Option<TimelineBinding> {
        let is_descendant = |node: NodeId, ancestor: NodeId| -> bool {
            let mut cur = Some(node);
            while let Some(n) = cur {
                if n == ancestor {
                    return true;
                }
                cur = env.nodes.get(&n).and_then(|x| x.parent);
            }
            false
        };
        let mut cur = Some(owner);
        while let Some(anc) = cur {
            if let Some(st) = self.styles.get(&anc) {
                if st.timeline_scope.iter().any(|n| n == name) {
                    let mut candidates: Vec<(usize, NodeId)> = env
                        .nodes
                        .iter()
                        .filter(|(n, _)| is_descendant(**n, anc))
                        .map(|(n, node)| (node.order, *n))
                        .collect();
                    candidates.sort_by_key(|(order, _)| *order);
                    for (_, n) in candidates {
                        if let Some(st) = self.styles.get(&n) {
                            if let Some(b) = self.binding_from_declaring_style(n, st, name) {
                                return Some(b);
                            }
                        }
                    }
                }
            }
            cur = env.nodes.get(&anc).and_then(|n| n.parent);
        }
        None
    }

    fn resolve_scroller(
        &self,
        env: &TimelineEnv,
        start: NodeId,
        scroller: TimelineScroller,
        include_self: bool,
    ) -> Option<TimelineScroller> {
        match scroller {
            TimelineScroller::Root => return Some(TimelineScroller::Root),
            TimelineScroller::Node(n) => {
                if env.nodes.get(&n).map_or(false, |node| node.root_scroller) {
                    return Some(TimelineScroller::Root);
                }
                return Some(TimelineScroller::Node(n));
            }
            TimelineScroller::Nearest => {}
        }
        let mut cur = if include_self {
            Some(start)
        } else {
            env.nodes.get(&start).and_then(|n| n.parent)
        };
        while let Some(n) = cur {
            if let Some(node) = env.nodes.get(&n) {
                if node.root_scroller {
                    return Some(TimelineScroller::Root);
                }
                if node.is_scroll_container {
                    return Some(TimelineScroller::Node(n));
                }
                cur = node.parent;
            } else {
                break;
            }
        }
        Some(TimelineScroller::Root)
    }

    fn inset_px(inset: crate::style::TimelineInset, extent: f32) -> f32 {
        match inset {
            crate::style::TimelineInset::Auto => 0.0,
            crate::style::TimelineInset::Percent(p) => p * extent,
            crate::style::TimelineInset::Px(v) => v,
        }
    }

    fn evaluate_timeline(&self, anim: &ActiveAnimation) -> Option<(f32, f32, Option<ViewRanges>)> {
        let env = self.timeline_env.as_ref()?;
        let binding = match anim.timeline.as_ref()? {
            TimelineBinding::Inactive => return None,
            TimelineBinding::Named(name) => self.resolve_named_binding(anim.node, name)?,
            b => b.clone(),
        };
        let axis_vertical = |axis: crate::style::TimelineAxis| -> bool {
            matches!(axis, crate::style::TimelineAxis::Block | crate::style::TimelineAxis::Y)
        };
        match binding {
            TimelineBinding::Scroll { scroller, axis } => {
                let scroller = self.resolve_scroller(env, anim.node, scroller, false)?;
                let vertical = axis_vertical(axis);
                let (offset, viewport, scroll_size) = match scroller {
                    TimelineScroller::Root => {
                        if vertical {
                            (env.root_scroll.y, env.viewport.h, env.root_content_size.h)
                        } else {
                            (env.root_scroll.x, env.viewport.w, env.root_content_size.w)
                        }
                    }
                    TimelineScroller::Node(n) => {
                        let node = env.nodes.get(&n)?;
                        if !node.is_scroll_container {
                            return None;
                        }
                        if vertical {
                            (node.scroll.y, node.rect.h, node.scroll_size.h)
                        } else {
                            (node.scroll.x, node.rect.w, node.scroll_size.w)
                        }
                    }
                    TimelineScroller::Nearest => return None,
                };
                let max = (scroll_size - viewport).max(0.0);
                if max <= 0.0 {
                    return None;
                }
                let t = (offset / max).clamp(0.0, 1.0);
                Some((t, max, None))
            }
            TimelineBinding::View { subject, scroller, axis, inset_start, inset_end } => {
                let scroller = self.resolve_scroller(env, subject, scroller, false)?;
                let vertical = axis_vertical(axis);
                let subj = env.nodes.get(&subject)?;
                let (offset, viewport_size, scroller_origin, scroll_size) = match scroller {
                    TimelineScroller::Root => {
                        if vertical {
                            (env.root_scroll.y, env.viewport.h, 0.0, env.root_content_size.h)
                        } else {
                            (env.root_scroll.x, env.viewport.w, 0.0, env.root_content_size.w)
                        }
                    }
                    TimelineScroller::Node(n) => {
                        let node = env.nodes.get(&n)?;
                        if vertical {
                            (node.scroll.y, node.rect.h, node.rect.y, node.scroll_size.h)
                        } else {
                            (node.scroll.x, node.rect.w, node.rect.x, node.scroll_size.w)
                        }
                    }
                    TimelineScroller::Nearest => return None,
                };
                let (b, h) = if vertical {
                    (subj.rect.y - scroller_origin, subj.rect.h)
                } else {
                    (subj.rect.x - scroller_origin, subj.rect.w)
                };
                let ins_start = Self::inset_px(inset_start, viewport_size);
                let ins_end = Self::inset_px(inset_end, viewport_size);
                let v_eff = viewport_size - ins_start - ins_end;
                if v_eff <= 0.0 { return None; }
                let s_eff = offset + ins_start;
                let cover0 = b - v_eff;
                let cover_len = v_eff + h;
                if cover_len <= 1e-6 { return None; }
                let t = (s_eff - cover0) / cover_len;
                let f = |x: f32| (x - cover0) / cover_len;
                let contain_a = b.min(b + h - v_eff);
                let contain_b = b.max(b + h - v_eff);
                let ranges = ViewRanges {
                    cover: [0.0, 1.0],
                    contain: [f(contain_a), f(contain_b)],
                    entry: [0.0, f(contain_a)],
                    exit: [f(contain_b), 1.0],
                    entry_crossing: [0.0, f(b + h - v_eff)],
                    exit_crossing: [f(b), 1.0],
                };
                // A timeline with no scrollable overflow is still valid when
                // the document is not scrollable at all; its progress is fixed
                // at the clamped fraction.
                let _ = scroll_size;
                Some((t, cover_len, Some(ranges)))
            }
            TimelineBinding::Named(_) | TimelineBinding::Inactive => None,
        }
    }

    fn resolve_range_edge(
        edge: crate::style::AnimationRangeEdge,
        end: bool,
        cover_px: f32,
        ranges: Option<&ViewRanges>,
    ) -> f32 {
        use crate::style::{AnimationRangeEdge, TimelineRangeName};
        match edge {
            AnimationRangeEdge::Normal => {
                if end { 1.0 } else { 0.0 }
            }
            AnimationRangeEdge::Offset { name, percent, px } => {
                let (base_start, base_end) = match (name, ranges) {
                    (Some(TimelineRangeName::Cover), Some(r)) => (r.cover[0], r.cover[1]),
                    (Some(TimelineRangeName::Contain), Some(r)) => (r.contain[0], r.contain[1]),
                    (Some(TimelineRangeName::Entry), Some(r)) => (r.entry[0], r.entry[1]),
                    (Some(TimelineRangeName::Exit), Some(r)) => (r.exit[0], r.exit[1]),
                    (Some(TimelineRangeName::EntryCrossing), Some(r)) => (r.entry_crossing[0], r.entry_crossing[1]),
                    (Some(TimelineRangeName::ExitCrossing), Some(r)) => (r.exit_crossing[0], r.exit_crossing[1]),
                    _ => (0.0, 1.0),
                };
                if let Some(p) = percent {
                    base_start + (base_end - base_start) * p
                } else if let Some(v) = px {
                    base_start + if cover_px > 0.0 { v / cover_px } else { 0.0 }
                } else if end {
                    base_end
                } else {
                    base_start
                }
            }
        }
    }

    fn scroll_progress(&self, anim: &ActiveAnimation) -> Option<f32> {
        use crate::style::{AnimationDirection, AnimationFillMode};
        let (t, cover_px, ranges) = self.evaluate_timeline(anim)?;
        let start = Self::resolve_range_edge(anim.range_start, false, cover_px, ranges.as_ref());
        let end = Self::resolve_range_edge(anim.range_end, true, cover_px, ranges.as_ref());
        let backwards = matches!(anim.fill_mode, AnimationFillMode::Backwards | AnimationFillMode::Both);
        let forwards = matches!(anim.fill_mode, AnimationFillMode::Forwards | AnimationFillMode::Both);
        let iters = anim.iteration_count as f64;
        let active_frac: f32;
        if end <= start + 1e-9 {
            if (t - start).abs() < 1e-6 {
                active_frac = 0.0;
            } else if t < start {
                if !backwards { return None; }
                active_frac = 0.0;
            } else {
                if !forwards { return None; }
                active_frac = 1.0;
            }
        } else if t < start - 1e-7 {
            if !backwards { return None; }
            active_frac = 0.0;
        } else if t >= end - 1e-7 {
            if !forwards { return None; }
            active_frac = 1.0;
        } else {
            active_frac = ((t - start) / (end - start)).clamp(0.0, 1.0);
        }
        let (iteration_index, local) = if active_frac >= 1.0 {
            if iters.is_finite() {
                if iters <= 0.0 { return None; }
                let idx = (iters.ceil() - 1.0).max(0.0);
                let frac = if (iters - iters.floor()).abs() < 1e-6 { 1.0 } else { iters - iters.floor() };
                (idx, frac as f32)
            } else {
                (0.0, 0.0)
            }
        } else {
            let iters = if iters.is_finite() && iters > 0.0 { iters } else { 1.0 };
            let total = (active_frac as f64 * iters).max(0.0);
            let idx = total.floor();
            (idx, (total - idx) as f32)
        };
        let progress = match anim.direction {
            AnimationDirection::Normal => local,
            AnimationDirection::Reverse => 1.0 - local,
            AnimationDirection::Alternate => {
                if (iteration_index as u64) % 2 == 0 { local } else { 1.0 - local }
            }
            AnimationDirection::AlternateReverse => {
                if (iteration_index as u64) % 2 == 0 { 1.0 - local } else { local }
            }
        };
        Some(progress.clamp(0.0, 1.0))
    }

    fn animation_progress(&self, anim: &ActiveAnimation, now: Instant) -> Option<f32> {
        match &anim.timeline {
            Some(TimelineBinding::Inactive) => None,
            Some(_) => self.scroll_progress(anim),
            None => Self::time_animation_progress(anim, now),
        }
    }

    fn timeline_info_for(&self, anim: &ActiveAnimation) -> Option<WaapiTimelineInfo> {
        let env = self.timeline_env.as_ref()?;
        let binding = match anim.timeline.as_ref()? {
            TimelineBinding::Inactive => return None,
            TimelineBinding::Named(name) => self.resolve_named_binding(anim.node, name)?,
            b => b.clone(),
        };
        let progress = self.evaluate_timeline(anim).map(|(t, _, _)| t);
        match binding {
            TimelineBinding::Scroll { scroller, axis } => {
                let resolved = self.resolve_scroller(env, anim.node, scroller, false);
                let source = match resolved {
                    Some(TimelineScroller::Node(n)) => Some(n),
                    Some(TimelineScroller::Root) => env.root_node,
                    _ => None,
                };
                Some(WaapiTimelineInfo {
                    kind: "scroll",
                    source,
                    subject: None,
                    axis: axis.css(),
                    inset: "auto".into(),
                    progress,
                })
            }
            TimelineBinding::View { subject, scroller, axis, inset_start, inset_end } => {
                let resolved = self.resolve_scroller(env, subject, scroller, false);
                let source = match resolved {
                    Some(TimelineScroller::Node(n)) => Some(n),
                    Some(TimelineScroller::Root) => env.root_node,
                    _ => None,
                };
                let inset = if inset_start == inset_end {
                    inset_start.css()
                } else {
                    format!("{} {}", inset_start.css(), inset_end.css())
                };
                Some(WaapiTimelineInfo {
                    kind: "view",
                    source,
                    subject: Some(subject),
                    axis: axis.css(),
                    inset,
                    progress,
                })
            }
            _ => None,
        }
    }

    fn sync_animations(&mut self, node: NodeId, style: &ComputedStyle, now: Instant) {
        let desired = desired_animations(style);
        let desired: Vec<(DesiredAnimation, Option<TimelineBinding>)> = desired
            .into_iter()
            .map(|spec| {
                let binding = match &spec.timeline_spec {
                    None | Some(crate::style::AnimationTimelineSpec::Auto) => None,
                    Some(crate::style::AnimationTimelineSpec::None) => Some(TimelineBinding::Inactive),
                    Some(spec) => Some(self.binding_for(node, style, spec)),
                };
                (spec, binding)
            })
            .collect();
        // Forget cancellation records once the CSS animation list stops naming
        // them, so adding the same name again later starts a new animation.
        self.cancelled_animations.retain(|(n, slot, name)| {
            *n != node
                || desired
                    .iter()
                    .any(|(s, _)| s.slot == *slot && s.name == *name)
        });
        let mut existing = Vec::new();
        let mut others = Vec::with_capacity(self.active_animations.len());
        for anim in self.active_animations.drain(..) {
            if anim.node == node && !anim.scripted {
                existing.push(anim);
            } else {
                others.push(anim);
            }
        }
        self.active_animations = others;
        let mut kept = Vec::new();
        let mut new_animations: Vec<(u64, Vec<String>)> = Vec::new();
        for (spec, binding) in desired {
            if self
                .cancelled_animations
                .iter()
                .any(|(n, slot, name)| *n == node && *slot == spec.slot && *name == spec.name)
            {
                continue;
            }
            if let Some(pos) = existing
                .iter()
                .position(|a| a.slot == spec.slot && a.name == spec.name)
            {
                let mut a = existing.remove(pos);
                a.elapsed_ms = a.elapsed_at(now);
                a.last_tick = now;
                a.duration_ms = spec.duration_ms;
                a.delay_ms = spec.delay_ms;
                a.iteration_count = spec.iteration_count;
                a.direction = spec.direction;
                a.fill_mode = spec.fill_mode;
                a.play_state = a.script_override.unwrap_or(spec.play_state);
                a.timing = spec.timing;
                a.timeline = binding;
                a.range_start = spec.range_start;
                a.range_end = spec.range_end;
                a.composite = spec.composite;
                kept.push(a);
            } else if let Some(steps) = self.keyframe_steps_for(&spec.name) {
                let id = self.next_waapi_id;
                self.next_waapi_id += 1;
                new_animations.push((id, step_property_names(&steps)));
                kept.push(ActiveAnimation {
                    id,
                    node,
                    slot: spec.slot,
                    name: spec.name,
                    duration_ms: spec.duration_ms,
                    delay_ms: spec.delay_ms,
                    iteration_count: spec.iteration_count,
                    direction: spec.direction,
                    fill_mode: spec.fill_mode,
                    play_state: spec.play_state,
                    timing: spec.timing,
                    steps,
                    elapsed_ms: 0.0,
                    last_tick: now,
                    playback_rate: 1.0,
                    script_override: None,
                    started: false,
                    finished: false,
                    iteration_fired: 0,
                    scripted: false,
                    idle: false,
                    timeline: binding,
                    range_start: spec.range_start,
                    range_end: spec.range_end,
                    composite: spec.composite,
                    persisted: false,
                    removed: false,
                });
            }
        }
        for a in existing {
            let elapsed = a.elapsed_at(now);
            let timing = animation_waapi_timing(&a);
            self.retire_waapi(
                WaapiKind::Animation,
                a.id,
                a.node,
                a.name.clone(),
                "idle",
                timing,
                a.end_time_ms(),
                a.playback_rate as f64,
                true,
            );
            self.pending_animation_events.push(AnimationEvent {
                node,
                kind: AnimationEventKind::Cancel,
                name: a.name,
                elapsed_ms: elapsed + a.delay_ms as f64,
            });
        }
        self.active_animations.extend(kept);
    }

    fn retire_waapi(
        &mut self,
        kind: WaapiKind,
        id: u64,
        node: NodeId,
        name: String,
        play_state: &'static str,
        timing: WaapiTiming,
        end_time_ms: f64,
        playback_rate: f64,
        is_css: bool,
    ) {
        let composite = "replace";
        let replace_state = "active";
        if self.retired_waapi.len() > 1024 {
            self.retired_waapi.drain(..256);
        }
        self.retired_waapi.push(RetiredWaapi {
            kind,
            id,
            node,
            name,
            play_state,
            timing,
            end_time_ms,
            playback_rate,
            is_css,
            composite,
            replace_state,
        });
    }

    fn time_animation_progress(anim: &ActiveAnimation, now: Instant) -> Option<f32> {
        if anim.idle {
            return None;
        }
        use crate::style::{AnimationDirection, AnimationFillMode};
        let backwards = matches!(anim.fill_mode, AnimationFillMode::Backwards | AnimationFillMode::Both);
        let forwards = matches!(anim.fill_mode, AnimationFillMode::Forwards | AnimationFillMode::Both);
        let active = anim.active_time_at(now);
        let dur = anim.duration_ms.max(0.0) as f64;
        let iters = anim.iteration_count as f64;
        let sample_time = if active < 0.0 {
            if !backwards {
                return None;
            }
            0.0
        } else if dur <= 0.0 {
            if !forwards {
                return None;
            }
            0.0
        } else if iters.is_finite() && active >= iters * dur - 1e-9 {
            if !forwards || iters <= 0.0 {
                return None;
            }
            iters * dur
        } else {
            active
        };
        let (iteration_index, local) = if dur <= 0.0 {
            (0.0, 1.0)
        } else if iters.is_finite() && sample_time >= iters * dur - 1e-9 {
            if iters <= 0.0 {
                return None;
            }
            let idx = (iters.ceil() - 1.0).max(0.0);
            let frac = if (iters - iters.floor()).abs() < 1e-6 {
                1.0
            } else {
                iters - iters.floor()
            };
            (idx, frac)
        } else {
            let total = (sample_time / dur).max(0.0);
            (total.floor(), total - total.floor())
        };
        let progress = match anim.direction {
            AnimationDirection::Normal => local,
            AnimationDirection::Reverse => 1.0 - local,
            AnimationDirection::Alternate => {
                if (iteration_index as u64) % 2 == 0 {
                    local
                } else {
                    1.0 - local
                }
            }
            AnimationDirection::AlternateReverse => {
                if (iteration_index as u64) % 2 == 0 {
                    1.0 - local
                } else {
                    local
                }
            }
        };
        Some(progress.clamp(0.0, 1.0) as f32)
    }

    fn animation_keyframe_style(
        &self,
        base: &ComputedStyle,
        anim: &ActiveAnimation,
        progress: f32,
    ) -> ComputedStyle {
        let base_url = self
            .memo_base
            .clone()
            .unwrap_or_else(|| Url::parse("about:blank").unwrap());
        let mut entries: Vec<(f32, usize, &Declaration, crate::style::CompositeOperation)> = Vec::new();
        for (step_idx, step) in anim.steps.iter().enumerate() {
            let step_comp = step.composite.unwrap_or(anim.composite);
            for offset in &step.offsets {
                for d in &step.declarations {
                    if !d.important {
                        entries.push((*offset, step_idx, d, step_comp));
                    }
                }
            }
        }
        entries.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        let mut offsets: Vec<f32> = entries.iter().map(|e| e.0).collect();
        offsets.push(0.0);
        offsets.push(1.0);
        offsets.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        offsets.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        let style_at = |offset: f32| -> ComputedStyle {
            let mut style = base.clone();
            let mut composites: Vec<(String, crate::style::CompositeOperation)> = Vec::new();
            for (_, _, d, comp) in entries.iter().filter(|e| (e.0 - offset).abs() < 1e-6) {
                let value = resolve_vars(&d.value, &base.custom_properties, 0);
                let ctx = StyleCtx {
                    font_size: base.font_size,
                    root_font_size: self.root_font_size,
                    viewport: self.media.viewport,
                    current_color: base.color,
                    base_url: base_url.clone(),
                    prefers_dark: self.media.prefers_dark,
                    color_profiles: self.color_profiles.clone(),
                };
                apply_declaration(&mut style, base, &d.name, &value, ctx);
                for prop in declaration_canonical_properties(&d.name) {
                    composites.retain(|(p, _)| p != prop);
                    composites.push((prop.to_string(), *comp));
                }
            }
            let declared = style.clone();
            let mut composed = declared.clone();
            for (prop, comp) in composites {
                if comp != crate::style::CompositeOperation::Replace {
                    crate::style::apply_composite_property(
                        &mut composed,
                        base,
                        &declared,
                        &prop,
                        comp,
                    );
                }
            }
            composed
        };
        if offsets.len() < 2 {
            return style_at(0.0);
        }
        let mut seg = 0usize;
        while seg + 1 < offsets.len() && progress > offsets[seg + 1] + 1e-6 {
            seg += 1;
        }
        if seg + 1 >= offsets.len() {
            return style_at(offsets[offsets.len() - 1]);
        }
        let a_off = offsets[seg];
        let b_off = offsets[seg + 1];
        let a = style_at(a_off);
        let b = style_at(b_off);
        let raw = ((progress - a_off) / (b_off - a_off).max(1e-6)).clamp(0.0, 1.0);
        let eased = anim.timing.apply(raw);
        let mut out = b.clone();
        for key in crate::style::changed_transition_properties(&a, &b) {
            crate::style::apply_interpolated_property(&mut out, &key, &a, &b, eased);
        }
        out
    }

    fn render_animation_style(
        &self,
        node: NodeId,
        target: &Rc<ComputedStyle>,
        now: Instant,
    ) -> Rc<ComputedStyle> {
        if !self.active_animations.iter().any(|a| a.node == node) {
            return target.clone();
        }
        let mut out = (**target).clone();
        let mut touched = false;
        for anim in self.active_animations.iter().filter(|a| a.node == node) {
            if anim.removed || anim.idle {
                continue;
            }
            let Some(progress) = self.animation_progress(anim, now) else { continue };
            let frame = self.animation_keyframe_style(&out, anim, progress);
            let mut keys = animation_affected_properties(&out, &frame, anim);
            keys.sort();
            keys.dedup();
            for key in keys {
                crate::style::apply_interpolated_property(&mut out, &key, &frame, &frame, 1.0);
                touched = true;
            }
        }
        if touched {
            Rc::new(out)
        } else {
            target.clone()
        }
    }

    pub fn has_running_animations(&self) -> bool {
        self.active_animations
            .iter()
            .any(|a| a.timeline.is_none() && !a.finished && !a.idle && a.play_state == crate::style::AnimationPlayState::Running)
    }

    pub fn rendering_animation_nodes(&self, _now: Instant) -> Vec<NodeId> {
        let mut out = Vec::new();
        for a in &self.active_animations {
            if a.timeline.is_none()
                && !a.finished
                && !a.idle
                && a.play_state == crate::style::AnimationPlayState::Running
                && !out.contains(&a.node)
            {
                out.push(a.node);
            }
        }
        out
    }

    pub fn advance_animations(&mut self, now: Instant) -> Vec<AnimationEvent> {
        let mut events = std::mem::take(&mut self.pending_animation_events);
        let mut finished_now: Vec<u64> = Vec::new();
        for a in &mut self.active_animations {
            if a.timeline.is_some() {
                continue;
            }
            if a.finished || a.idle {
                continue;
            }
            let raw = a.elapsed_at(now);
            a.elapsed_ms = raw;
            a.last_tick = now;
            if a.play_state == crate::style::AnimationPlayState::Paused {
                continue;
            }
            if a.playback_rate < 0.0 {
                if raw <= 1e-9 {
                    a.elapsed_ms = 0.0;
                    if !a.finished { finished_now.push(a.id); }
                    a.finished = true;
                    if !a.scripted {
                        events.push(AnimationEvent {
                            node: a.node,
                            kind: AnimationEventKind::End,
                            name: a.name.clone(),
                            elapsed_ms: 0.0,
                        });
                    }
                }
                continue;
            }
            let active = raw - a.delay_ms as f64;
            if !a.started && active >= 0.0 {
                a.started = true;
                if !a.scripted {
                    events.push(AnimationEvent {
                        node: a.node,
                        kind: AnimationEventKind::Start,
                        name: a.name.clone(),
                        elapsed_ms: 0.0,
                    });
                }
            }
            if !a.started {
                continue;
            }
            let dur = a.duration_ms.max(0.0) as f64;
            let iters = a.iteration_count as f64;
            if dur <= 0.0 {
                if iters.is_finite() {
                    if !a.finished { finished_now.push(a.id); }
                    a.finished = true;
                    a.elapsed_ms = (a.delay_ms.max(0.0) as f64).max(0.0);
                    if !a.scripted {
                        events.push(AnimationEvent {
                            node: a.node,
                            kind: AnimationEventKind::End,
                            name: a.name.clone(),
                            elapsed_ms: 0.0,
                        });
                    }
                }
                continue;
            }
            if iters.is_infinite() {
                let completed = (active / dur).floor().max(0.0) as u32;
                while a.iteration_fired < completed {
                    a.iteration_fired += 1;
                    if !a.scripted {
                        events.push(AnimationEvent {
                            node: a.node,
                            kind: AnimationEventKind::Iteration,
                            name: a.name.clone(),
                            elapsed_ms: a.iteration_fired as f64 * dur,
                        });
                    }
                }
            } else {
                while ((a.iteration_fired + 1) as f64) * dur <= active + 1e-6
                    && ((a.iteration_fired + 1) as f64) < iters - 1e-6
                {
                    a.iteration_fired += 1;
                    if !a.scripted {
                        events.push(AnimationEvent {
                            node: a.node,
                            kind: AnimationEventKind::Iteration,
                            name: a.name.clone(),
                            elapsed_ms: a.iteration_fired as f64 * dur,
                        });
                    }
                }
                if active >= iters * dur - 1e-9 {
                    if !a.finished { finished_now.push(a.id); }
                    a.finished = true;
                    a.elapsed_ms = a.delay_ms.max(0.0) as f64 + iters * dur;
                    if !a.scripted {
                        events.push(AnimationEvent {
                            node: a.node,
                            kind: AnimationEventKind::End,
                            name: a.name.clone(),
                            elapsed_ms: iters * dur,
                        });
                    }
                }
            }
        }
        for id in finished_now {
            self.mark_older_finished_replaced(id);
        }
        events
    }

    fn render_transition_style(
        &self,
        node: NodeId,
        target: &Rc<ComputedStyle>,
        now: std::time::Instant,
    ) -> Rc<ComputedStyle> {
        if !self.active_transitions.iter().any(|t| t.node == node) {
            return target.clone();
        }
        let mut out = (**target).clone();
        for tr in self.active_transitions.iter().filter(|t| t.node == node) {
            let elapsed = tr.elapsed_at(now) as f32;
            let raw = if elapsed <= tr.delay_ms {
                0.0
            } else {
                ((elapsed - tr.delay_ms) / tr.duration_ms.max(0.001)).clamp(0.0, 1.0)
            };
            let eased = tr.timing.apply(raw);
            crate::style::apply_interpolated_property(
                &mut out,
                &tr.property,
                &tr.start_style,
                target,
                eased,
            );
        }
        Rc::new(out)
    }

    pub fn has_active_transitions(&self) -> bool {
        !self.active_transitions.is_empty()
    }

    pub fn active_transition_nodes(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        for tr in &self.active_transitions {
            if !out.contains(&tr.node) {
                out.push(tr.node);
            }
        }
        out
    }

    /// Nodes whose transition is past its delay now, so their displayed value
    /// can change (including one that finishes on this pass).
    pub fn rendering_transition_nodes(&self, now: std::time::Instant) -> Vec<NodeId> {
        let mut out = Vec::new();
        for tr in &self.active_transitions {
            if tr.paused {
                continue;
            }
            let elapsed = tr.elapsed_at(now) as f32;
            if elapsed >= tr.delay_ms && !out.contains(&tr.node) {
                out.push(tr.node);
            }
        }
        out
    }

    pub fn active_transition_properties(&self, node: NodeId) -> Vec<(String, f64)> {
        let now = std::time::Instant::now();
        self.active_transitions
            .iter()
            .filter(|t| t.node == node)
            .map(|t| (t.property.clone(), t.elapsed_at(now) / 1000.0))
            .collect()
    }

    /// Fires transitionstart once the delay has passed and transitionend when
    /// the duration completes, pruning finished transitions. Pending run and
    /// cancel events are returned too.
    pub fn advance_transitions(&mut self, now: std::time::Instant) -> Vec<TransitionEvent> {
        let mut events = std::mem::take(&mut self.pending_transition_events);
        let mut i = 0;
        let mut retired = Vec::new();
        while i < self.active_transitions.len() {
            if self.active_transitions[i].paused {
                i += 1;
                continue;
            }
            let elapsed = self.active_transitions[i].elapsed_at(now) as f32;
            if !self.active_transitions[i].start_fired && elapsed >= self.active_transitions[i].delay_ms {
                self.active_transitions[i].start_fired = true;
                let tr = &self.active_transitions[i];
                events.push(TransitionEvent {
                    node: tr.node,
                    kind: TransitionEventKind::Start,
                    property: tr.property.clone(),
                    elapsed_ms: 0.0,
                });
            }
            let end = self.active_transitions[i].delay_ms + self.active_transitions[i].duration_ms;
            let finished = elapsed >= end
                || (self.active_transitions[i].playback_rate < 0.0 && elapsed <= 0.0);
            if finished {
                let tr = self.active_transitions.remove(i);
                events.push(TransitionEvent {
                    node: tr.node,
                    kind: TransitionEventKind::End,
                    property: tr.property.clone(),
                    elapsed_ms: tr.duration_ms as f64,
                });
                retired.push(tr);
            } else {
                i += 1;
            }
        }
        for tr in retired {
            self.retire_waapi(
                WaapiKind::Transition,
                tr.id,
                tr.node,
                tr.property.clone(),
                "finished",
                transition_waapi_timing(&tr),
                tr.end_time_ms(),
                tr.playback_rate as f64,
                false,
            );
        }
        events
    }

    fn animation_info(&self, a: &ActiveAnimation, now: Instant) -> WaapiAnimationInfo {
        let raw = a.elapsed_at(now);
        let end = a.end_time_ms();
        let current = if end.is_finite() { raw.min(end).max(0.0) } else { raw.max(0.0) };
        let is_scroll = a.timeline.is_some();
        let play_state = if a.idle || matches!(a.timeline, Some(TimelineBinding::Inactive)) {
            "idle"
        } else if a.finished && !is_scroll {
            "finished"
        } else if a.play_state == crate::style::AnimationPlayState::Paused {
            "paused"
        } else {
            "running"
        };
        let progress = self.animation_progress(a, now);
        let current_iteration = if is_scroll {
            progress.map(|_| 0.0)
        } else { progress.and_then(|_| {
            let dur = a.duration_ms.max(0.0) as f64;
            if dur <= 0.0 {
                return Some(0.0);
            }
            let active = a.active_time_at(now);
            let iters = a.iteration_count as f64;
            if active < 0.0 {
                Some(0.0)
            } else if iters.is_finite() && active >= iters * dur - 1e-9 {
                if iters <= 0.0 {
                    None
                } else {
                    Some((iters.ceil() - 1.0).max(0.0))
                }
            } else {
                Some((active / dur).floor().max(0.0))
            }
        }) };
        let timeline = if is_scroll { self.timeline_info_for(a) } else { None };
        let current_time_ms = if is_scroll {
            timeline.as_ref().and_then(|t| t.progress).map(|p| p as f64 * 1000.0)
        } else if a.idle {
            None
        } else {
            Some(current)
        };
        WaapiAnimationInfo {
            kind: WaapiKind::Animation,
            id: a.id,
            node: a.node,
            name: a.name.clone(),
            play_state,
            current_time_ms,
            timing: animation_waapi_timing(a),
            active_time_ms: if is_scroll { 0.0 } else if a.idle { 0.0 } else { a.active_time_at(now) },
            progress,
            current_iteration,
            end_time_ms: end,
            playback_rate: a.playback_rate as f64,
            is_css: !a.scripted,
            timeline,
            composite: a.composite.css(),
            replace_state: if a.removed { "removed" } else if a.persisted { "persisted" } else { "active" },
        }
    }

    fn transition_info(t: &ActiveTransition, now: Instant) -> WaapiAnimationInfo {
        let raw = t.elapsed_at(now);
        let end = t.end_time_ms();
        let current = raw.min(end).max(0.0);
        let active_time = current - t.delay_ms as f64;
        let progress = if raw <= t.delay_ms as f64 {
            Some(0.0)
        } else {
            Some(((raw - t.delay_ms as f64) / t.duration_ms.max(0.001) as f64).clamp(0.0, 1.0) as f32)
        };
        WaapiAnimationInfo {
            kind: WaapiKind::Transition,
            id: t.id,
            node: t.node,
            name: t.property.clone(),
            play_state: if t.paused { "paused" } else { "running" },
            current_time_ms: Some(current),
            timing: transition_waapi_timing(t),
            active_time_ms: active_time,
            progress,
            current_iteration: Some(0.0),
            end_time_ms: end,
            playback_rate: t.playback_rate as f64,
            is_css: false,
            timeline: None,
            composite: "replace",
            replace_state: "active",
        }
    }

    fn retired_info(r: &RetiredWaapi) -> WaapiAnimationInfo {
        let finished = r.play_state == "finished";
        WaapiAnimationInfo {
            kind: r.kind,
            id: r.id,
            node: r.node,
            name: r.name.clone(),
            play_state: r.play_state,
            current_time_ms: if finished { Some(r.end_time_ms) } else { None },
            timing: r.timing.clone(),
            active_time_ms: if finished {
                r.end_time_ms - r.timing.delay_ms
            } else {
                0.0
            },
            progress: if finished { Some(1.0) } else { None },
            current_iteration: if finished { Some(0.0) } else { None },
            end_time_ms: r.end_time_ms,
            playback_rate: r.playback_rate,
            is_css: r.is_css,
            timeline: None,
            composite: r.composite,
            replace_state: r.replace_state,
        }
    }

    /// Animations that `getAnimations()` exposes as relevant: running or paused
    /// animations, filling finished animations, and active transitions.
    pub fn waapi_animations(&self, node: Option<NodeId>, now: Instant) -> Vec<WaapiAnimationInfo> {
        let mut out = Vec::new();
        for a in &self.active_animations {
            if a.idle || a.removed || node.is_some_and(|n| n != a.node) {
                continue;
            }
            let relevant = if a.finished {
                matches!(
                    a.fill_mode,
                    crate::style::AnimationFillMode::Forwards | crate::style::AnimationFillMode::Both
                )
            } else {
                true
            };
            if relevant {
                out.push(self.animation_info(a, now));
            }
        }
        for t in &self.active_transitions {
            if node.is_some_and(|n| n != t.node) {
                continue;
            }
            out.push(Self::transition_info(t, now));
        }
        out
    }

    /// Current style produced by one animation or transition, for
    /// `commitStyles()`: the frame plus the properties it animates.
    pub fn waapi_commit_style(
        &self,
        kind: WaapiKind,
        id: u64,
        target: &Rc<ComputedStyle>,
        now: Instant,
    ) -> Option<(NodeId, Rc<ComputedStyle>, Vec<String>)> {
        match kind {
            WaapiKind::Animation => {
                let a = self.active_animations.iter().find(|a| a.id == id)?;
                let progress = self.animation_progress(a, now)?;
                let frame = self.animation_keyframe_style(target, a, progress);
                let mut keys = animation_affected_properties(target, &frame, a);
                keys.sort();
                keys.dedup();
                Some((a.node, Rc::new(frame), keys))
            }
            WaapiKind::Transition => {
                let t = self.active_transitions.iter().find(|t| t.id == id)?;
                let frame = self.render_transition_style(t.node, target, now);
                let keys = vec![t.property.clone()];
                Some((t.node, frame, keys))
            }
        }
    }

    pub fn waapi_info(&self, kind: WaapiKind, id: u64, now: Instant) -> Option<WaapiAnimationInfo> {
        match kind {
            WaapiKind::Animation => {
                if let Some(a) = self.active_animations.iter().find(|a| a.id == id) {
                    return Some(self.animation_info(a, now));
                }
            }
            WaapiKind::Transition => {
                if let Some(t) = self.active_transitions.iter().find(|t| t.id == id) {
                    return Some(Self::transition_info(t, now));
                }
            }
        }
        self.retired_waapi
            .iter()
            .rev()
            .find(|r| r.kind == kind && r.id == id)
            .map(Self::retired_info)
    }

    /// Creates a script-driven animation record on `node`. The record lives
    /// beside CSS animations, so it uses the same clock, style application,
    /// restyle, layout and paint path.
    pub fn create_script_animation(
        &mut self,
        node: NodeId,
        steps: Vec<crate::parser::KeyframeStep>,
        timing: WaapiTiming,
        idle: bool,
        timeline: Option<TimelineBinding>,
        composite: crate::style::CompositeOperation,
        now: Instant,
    ) -> u64 {
        let id = self.next_waapi_id;
        self.next_waapi_id += 1;
        let direction = crate::style::AnimationDirection::parse(timing.direction)
            .unwrap_or(crate::style::AnimationDirection::Normal);
        let fill_mode = crate::style::AnimationFillMode::parse(timing.fill)
            .unwrap_or(crate::style::AnimationFillMode::None);
        let easing = crate::style::parse_transition_timing(&timing.easing)
            .unwrap_or(crate::style::TransitionTiming::Ease);
        self.active_animations.push(ActiveAnimation {
            id,
            node,
            slot: usize::MAX,
            name: String::new(),
            duration_ms: timing.duration_ms.max(0.0) as f32,
            delay_ms: timing.delay_ms as f32,
            iteration_count: timing.iterations as f32,
            direction,
            fill_mode,
            play_state: if idle {
                crate::style::AnimationPlayState::Paused
            } else {
                crate::style::AnimationPlayState::Running
            },
            timing: easing,
            steps,
            elapsed_ms: 0.0,
            last_tick: now,
            playback_rate: 1.0,
            script_override: None,
            started: false,
            finished: false,
            iteration_fired: 0,
            scripted: true,
            idle,
            timeline,
            range_start: crate::style::AnimationRangeEdge::Normal,
            range_end: crate::style::AnimationRangeEdge::Normal,
            composite,
            persisted: false,
            removed: false,
        });
        id
    }

    /// Marks scripted finished filling animations that are fully covered by a
    /// newer finished filling animation on the same target as removed, unless
    /// persisted. CSS animations are prescribed by markup and never removed.
    fn mark_older_finished_replaced(&mut self, _finished_id: u64) {
        let n = self.active_animations.len();
        let mut remove = vec![false; n];
        for i in 0..n {
            let a = &self.active_animations[i];
            if !a.scripted || a.persisted || a.removed || a.idle || !a.finished {
                continue;
            }
            if !matches!(
                a.fill_mode,
                crate::style::AnimationFillMode::Forwards | crate::style::AnimationFillMode::Both
            ) {
                continue;
            }
            let props = step_property_names(&a.steps);
            if props.is_empty() {
                continue;
            }
            for b in &self.active_animations {
                if b.id <= a.id || b.node != a.node || !b.scripted || b.removed || b.idle || !b.finished {
                    continue;
                }
                if !matches!(
                    b.fill_mode,
                    crate::style::AnimationFillMode::Forwards | crate::style::AnimationFillMode::Both
                ) {
                    continue;
                }
                let b_props = step_property_names(&b.steps);
                if props.iter().any(|p| b_props.contains(p)) {
                    remove[i] = true;
                    break;
                }
            }
        }
        for (i, r) in remove.into_iter().enumerate() {
            if r {
                self.active_animations[i].removed = true;
            }
        }
    }

    /// `Animation.persist()` keeps a finished filling animation in the list.
    pub fn waapi_persist(&mut self, kind: WaapiKind, id: u64) -> Option<NodeId> {
        match kind {
            WaapiKind::Animation => {
                let a = self.active_animations.iter_mut().find(|a| a.id == id)?;
                a.persisted = true;
                a.removed = false;
                Some(a.node)
            }
            WaapiKind::Transition => None,
        }
    }

    /// Updates the effect-level composite operation of a scripted animation.
    pub fn waapi_set_composite(
        &mut self,
        kind: WaapiKind,
        id: u64,
        composite: crate::style::CompositeOperation,
    ) -> Option<NodeId> {
        match kind {
            WaapiKind::Animation => {
                let a = self.active_animations.iter_mut().find(|a| a.id == id)?;
                a.composite = composite;
                Some(a.node)
            }
            WaapiKind::Transition => None,
        }
    }

    /// Updates timing on an existing animation without replacing its record.
    pub fn waapi_update_timing(
        &mut self,
        kind: WaapiKind,
        id: u64,
        timing: &WaapiTiming,
        now: Instant,
    ) -> Option<NodeId> {
        match kind {
            WaapiKind::Animation => {
                let a = self.active_animations.iter_mut().find(|a| a.id == id)?;
                let raw = a.elapsed_at(now);
                a.elapsed_ms = raw;
                a.last_tick = now;
                a.duration_ms = timing.duration_ms.max(0.0) as f32;
                a.delay_ms = timing.delay_ms as f32;
                a.iteration_count = timing.iterations as f32;
                if let Some(d) = crate::style::AnimationDirection::parse(timing.direction) {
                    a.direction = d;
                }
                if let Some(f) = crate::style::AnimationFillMode::parse(timing.fill) {
                    a.fill_mode = f;
                }
                if let Some(e) = crate::style::parse_transition_timing(&timing.easing) {
                    a.timing = e;
                }
                if !a.idle && !a.finished {
                    let end = a.end_time_ms();
                    if end.is_finite() && raw >= end {
                        a.finished = true;
                        a.started = true;
                    }
                }
                Some(a.node)
            }
            WaapiKind::Transition => None,
        }
    }

    /// Changes playback rate while keeping the current time continuous.
    pub fn waapi_set_playback_rate(
        &mut self,
        kind: WaapiKind,
        id: u64,
        rate: f64,
        now: Instant,
    ) -> Result<Option<NodeId>, &'static str> {
        if !rate.is_finite() {
            return Err("TypeError");
        }
        match kind {
            WaapiKind::Animation => {
                let a = self
                    .active_animations
                    .iter_mut()
                    .find(|a| a.id == id)
                    .ok_or("NotFound")?;
                a.elapsed_ms = a.elapsed_at(now);
                a.last_tick = now;
                a.playback_rate = rate as f32;
                Ok(Some(a.node))
            }
            WaapiKind::Transition => {
                let t = self
                    .active_transitions
                    .iter_mut()
                    .find(|t| t.id == id)
                    .ok_or("NotFound")?;
                t.elapsed_ms = t.elapsed_at(now);
                t.last_tick = now;
                t.playback_rate = rate as f32;
                Ok(Some(t.node))
            }
        }
    }

    pub fn waapi_pause(&mut self, kind: WaapiKind, id: u64, now: Instant) -> Option<NodeId> {
        match kind {
            WaapiKind::Animation => {
                let a = self.active_animations.iter_mut().find(|a| a.id == id)?;
                if a.idle {
                    a.idle = false;
                    a.elapsed_ms = 0.0;
                    a.started = false;
                } else {
                    a.elapsed_ms = a.elapsed_at(now);
                }
                a.last_tick = now;
                a.play_state = crate::style::AnimationPlayState::Paused;
                a.script_override = Some(crate::style::AnimationPlayState::Paused);
                Some(a.node)
            }
            WaapiKind::Transition => {
                let t = self.active_transitions.iter_mut().find(|t| t.id == id)?;
                t.elapsed_ms = t.elapsed_at(now);
                t.last_tick = now;
                t.paused = true;
                Some(t.node)
            }
        }
    }

    pub fn waapi_play(&mut self, kind: WaapiKind, id: u64, now: Instant) -> Option<NodeId> {
        match kind {
            WaapiKind::Animation => {
                let a = self.active_animations.iter_mut().find(|a| a.id == id)?;
                if a.idle {
                    a.idle = false;
                    a.elapsed_ms = 0.0;
                    a.last_tick = now;
                    a.finished = false;
                    a.started = false;
                    a.iteration_fired = 0;
                    a.play_state = crate::style::AnimationPlayState::Running;
                    a.script_override = Some(crate::style::AnimationPlayState::Running);
                    return Some(a.node);
                }
                let elapsed = a.elapsed_at(now);
                a.elapsed_ms = elapsed;
                a.last_tick = now;
                if a.finished {
                    a.finished = false;
                    a.iteration_fired = 0;
                    a.started = false;
                    if a.playback_rate >= 0.0 {
                        a.elapsed_ms = 0.0;
                    } else {
                        let end = a.end_time_ms();
                        if end.is_finite() {
                            a.elapsed_ms = end.max(0.0);
                        }
                    }
                }
                a.play_state = crate::style::AnimationPlayState::Running;
                a.script_override = Some(crate::style::AnimationPlayState::Running);
                Some(a.node)
            }
            WaapiKind::Transition => {
                let t = self.active_transitions.iter_mut().find(|t| t.id == id)?;
                t.elapsed_ms = t.elapsed_at(now);
                t.last_tick = now;
                t.paused = false;
                Some(t.node)
            }
        }
    }

    pub fn waapi_cancel(&mut self, kind: WaapiKind, id: u64, now: Instant) -> Option<NodeId> {
        match kind {
            WaapiKind::Animation => {
                let idx = self.active_animations.iter().position(|a| a.id == id)?;
                if self.active_animations[idx].scripted {
                    let a = &mut self.active_animations[idx];
                    let node = a.node;
                    if a.idle {
                        return Some(node);
                    }
                    a.idle = true;
                    a.finished = false;
                    a.started = false;
                    a.elapsed_ms = 0.0;
                    a.last_tick = now;
                    a.play_state = crate::style::AnimationPlayState::Paused;
                    a.script_override = None;
                    a.iteration_fired = 0;
                    return Some(node);
                }
                let a = self.active_animations.remove(idx);
                let elapsed = a.elapsed_at(now);
                self.pending_animation_events.push(AnimationEvent {
                    node: a.node,
                    kind: AnimationEventKind::Cancel,
                    name: a.name.clone(),
                    elapsed_ms: elapsed + a.delay_ms as f64,
                });
                self.cancelled_animations.push((a.node, a.slot, a.name.clone()));
                let timing = animation_waapi_timing(&a);
                let end_time = a.end_time_ms();
                let rate = a.playback_rate as f64;
                self.retire_waapi(
                    WaapiKind::Animation,
                    a.id,
                    a.node,
                    a.name,
                    "idle",
                    timing,
                    end_time,
                    rate,
                    true,
                );
                Some(a.node)
            }
            WaapiKind::Transition => {
                let idx = self.active_transitions.iter().position(|t| t.id == id)?;
                let t = self.active_transitions.remove(idx);
                let elapsed = t.elapsed_at(now);
                self.pending_transition_events.push(TransitionEvent {
                    node: t.node,
                    kind: TransitionEventKind::Cancel,
                    property: t.property.clone(),
                    elapsed_ms: elapsed,
                });
                let timing = transition_waapi_timing(&t);
                let end_time = t.end_time_ms();
                let rate = t.playback_rate as f64;
                self.retire_waapi(
                    WaapiKind::Transition,
                    t.id,
                    t.node,
                    t.property,
                    "idle",
                    timing,
                    end_time,
                    rate,
                    false,
                );
                Some(t.node)
            }
        }
    }

    pub fn waapi_finish(
        &mut self,
        kind: WaapiKind,
        id: u64,
        now: Instant,
    ) -> Result<Option<NodeId>, &'static str> {
        match kind {
            WaapiKind::Animation => {
                let idx = self
                    .active_animations
                    .iter()
                    .position(|a| a.id == id)
                    .ok_or("NotFound")?;
                if self.active_animations[idx].iteration_count.is_infinite() {
                    return Err("InvalidStateError");
                }
                let a = &mut self.active_animations[idx];
                let was_finished = a.finished;
                let scripted = a.scripted;
                let end = a.end_time_ms().max(0.0);
                a.idle = false;
                a.elapsed_ms = end;
                a.last_tick = now;
                a.finished = true;
                a.started = true;
                a.play_state = crate::style::AnimationPlayState::Running;
                a.script_override = None;
                let node = a.node;
                if !was_finished && !scripted {
                    let elapsed_ms = a.iteration_count as f64 * a.duration_ms.max(0.0) as f64;
                    self.pending_animation_events.push(AnimationEvent {
                        node,
                        kind: AnimationEventKind::End,
                        name: a.name.clone(),
                        elapsed_ms,
                    });
                }
                self.mark_older_finished_replaced(id);
                Ok(Some(node))
            }
            WaapiKind::Transition => {
                let idx = self
                    .active_transitions
                    .iter()
                    .position(|t| t.id == id)
                    .ok_or("NotFound")?;
                let t = self.active_transitions.remove(idx);
                self.pending_transition_events.push(TransitionEvent {
                    node: t.node,
                    kind: TransitionEventKind::End,
                    property: t.property.clone(),
                    elapsed_ms: t.duration_ms as f64,
                });
                let node = t.node;
                self.retire_waapi(
                    WaapiKind::Transition,
                    t.id,
                    node,
                    t.property.clone(),
                    "finished",
                    transition_waapi_timing(&t),
                    t.end_time_ms(),
                    t.playback_rate as f64,
                    false,
                );
                Ok(Some(node))
            }
        }
    }

    pub fn waapi_reverse(&mut self, kind: WaapiKind, id: u64, now: Instant) -> Option<NodeId> {
        match kind {
            WaapiKind::Animation => {
                let a = self.active_animations.iter_mut().find(|a| a.id == id)?;
                let old_rate = a.playback_rate;
                let was_idle = a.idle;
                if was_idle {
                    a.idle = false;
                    a.elapsed_ms = 0.0;
                } else {
                    a.elapsed_ms = a.elapsed_at(now);
                }
                a.last_tick = now;
                a.playback_rate = if old_rate == 0.0 { -1.0 } else { -old_rate };
                if was_idle {
                    a.finished = false;
                    a.iteration_fired = 0;
                    if a.playback_rate < 0.0 {
                        let end = a.end_time_ms();
                        if end.is_finite() {
                            a.elapsed_ms = end.max(0.0);
                        }
                    }
                    a.started = true;
                } else if a.finished {
                    a.finished = false;
                    a.iteration_fired = 0;
                    if a.playback_rate < 0.0 {
                        let end = a.end_time_ms();
                        if end.is_finite() {
                            a.elapsed_ms = end.max(0.0);
                        }
                        a.started = true;
                    } else {
                        a.elapsed_ms = 0.0;
                        a.started = false;
                    }
                }
                a.play_state = crate::style::AnimationPlayState::Running;
                a.script_override = Some(crate::style::AnimationPlayState::Running);
                Some(a.node)
            }
            WaapiKind::Transition => {
                let t = self.active_transitions.iter_mut().find(|t| t.id == id)?;
                t.elapsed_ms = t.elapsed_at(now);
                t.last_tick = now;
                t.playback_rate = if t.playback_rate == 0.0 { -1.0 } else { -t.playback_rate };
                t.paused = false;
                Some(t.node)
            }
        }
    }

    pub fn waapi_set_current_time(
        &mut self,
        kind: WaapiKind,
        id: u64,
        time_ms: Option<f64>,
        now: Instant,
    ) -> Option<NodeId> {
        let Some(ms) = time_ms else {
            return None;
        };
        match kind {
            WaapiKind::Animation => {
                let (node, finished) = {
                    let a = self.active_animations.iter_mut().find(|a| a.id == id)?;
                    if a.idle {
                        a.idle = false;
                        a.play_state = crate::style::AnimationPlayState::Paused;
                        a.script_override = if a.scripted {
                            None
                        } else {
                            Some(crate::style::AnimationPlayState::Paused)
                        };
                    }
                    let mut elapsed = ms.max(0.0);
                    let end = a.end_time_ms();
                    let active = elapsed - a.delay_ms as f64;
                    let dur = a.duration_ms.max(0.0) as f64;
                    let iters = a.iteration_count as f64;
                    if end.is_finite() && elapsed >= end {
                        elapsed = end.max(0.0);
                        a.finished = true;
                        a.started = true;
                    } else {
                        a.finished = false;
                        a.started = active >= 0.0;
                    }
                    a.elapsed_ms = elapsed;
                    a.last_tick = now;
                    if dur > 0.0 {
                        a.iteration_fired = (active / dur).floor().clamp(0.0, iters.min(u32::MAX as f64)) as u32;
                    }
                    (a.node, a.finished)
                };
                if finished {
                    self.mark_older_finished_replaced(id);
                }
                Some(node)
            }
            WaapiKind::Transition => {
                let t = self.active_transitions.iter_mut().find(|t| t.id == id)?;
                let end = t.end_time_ms();
                t.elapsed_ms = ms.max(0.0).min(end);
                t.last_tick = now;
                Some(t.node)
            }
        }
    }

    /// Drops every memo entry. Call it whenever something the key cannot hold
    /// changes: the loaded sheets, the media state, the viewport, the document
    /// base, or (through `memo_unsafe`) whether the page uses query containers.
    /// Class, id and attribute changes need no call: they change the key, so
    /// the old entry is simply never hit again.
    pub fn clear_style_memo(&mut self, why: &str) {
        if self.memo_entries == 0 && self.style_cache.is_empty() {
            return;
        }
        if std::env::var_os("VEYRA_DEBUG_STYLE_CACHE").is_some() {
            eprintln!("[style-cache] cleared ({}): {} entries", why, self.memo_entries);
        }
        self.style_cache.clear();
        self.memo_entries = 0;
        self.fact_hashes.clear();
        self.node_keys.clear();
        self.clean_subtrees.clear();
        self.next_style_key = 0;
        self.memo_resets += 1;
    }

    /// Drops the stored key of `node` and everything below it. Their keys hold
    /// this node's id, so they are meaningless once it can have changed.
    pub fn invalidate_keys(&mut self, doc: &Document, node: NodeId) {
        if self.node_keys.is_empty() {
            return;
        }
        drop_subtree_keys(doc, node, &mut self.node_keys);
        drop_subtree_facts(doc, node, &mut self.fact_hashes);
    }

    /// Whether adding or removing a child of `parent` can change an existing
    /// child's style through sibling position, sibling combinators or `:has()`.
    /// When false, the parent itself and the added subtrees are the only work.
    pub fn child_change_position_sensitive(&self, doc: &Document, parent: NodeId) -> bool {
        if self.rule_index.has_relative {
            return true;
        }
        if self.rule_index.position_sensitive.iter().all(|v| !*v) {
            return false;
        }
        let kids: Vec<NodeId> = doc
            .children(parent)
            .iter()
            .copied()
            .filter(|c| doc.is_element(*c))
            .collect();
        if kids.is_empty() {
            return false;
        }
        let ctx = MatchContext {
            hover: self.hover,
            active: self.active,
            focus: self.focus,
            target: self.target.as_deref(),
            visited: &self.visited,
            scope: None,
        };
        for (eid, sensitive) in self.rule_index.position_sensitive.iter().enumerate() {
            if !*sensitive {
                continue;
            }
            let (sheet_idx, rule_idx, _) = self.rule_index.entries[eid];
            let rule = match sheet_idx {
                0 => self.ua.rules.get(rule_idx),
                _ => self
                    .author
                    .get(sheet_idx - 1)
                    .and_then(|sheet| sheet.rules.get(rule_idx)),
            };
            let Some(rule) = rule else { continue };
            for sel in &rule.selectors {
                if !selector_position_sensitive(sel) {
                    continue;
                }
                let sibling = sel.combinators.iter().any(|c| {
                    matches!(c, Combinator::NextSibling | Combinator::SubsequentSibling)
                });
                if sibling {
                    let Some(last) = sel.compounds.last() else { continue };
                    let Some(subject) = relaxed_subject(last) else { return true };
                    let subject_sel = Selector {
                        compounds: vec![subject],
                        combinators: Vec::new(),
                        pseudo_element: sel.pseudo_element.clone(),
                        specificity: sel.specificity,
                    };
                    if kids.iter().any(|c| matcher(doc, *c, &subject_sel, &ctx)) {
                        return true;
                    }
                } else {
                    let Some(relaxed) = relaxed_selector(sel) else { return true };
                    if kids.iter().any(|c| {
                        matcher(doc, *c, sel, &ctx) || matcher(doc, *c, &relaxed, &ctx)
                    }) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// A child list change can move each child's structural position, which is
    /// part of a key only when some rule tests one.
    pub fn invalidate_child_keys(&mut self, doc: &Document, parent: NodeId) {
        if self.node_keys.is_empty() || self.struct_tests.is_empty() {
            return;
        }
        if !self.child_change_position_sensitive(doc, parent) {
            return;
        }
        for c in doc.children(parent) {
            drop_subtree_keys(doc, *c, &mut self.node_keys);
        }
    }

    /// Re-reads the two things a pass can change that no `StyleKey` holds: the
    /// document base URL and the query-container flag.
    fn note_memo_env(&mut self, doc: &Document) {
        if self.memo_base.as_ref() != Some(&doc.base_url) {
            self.clear_style_memo("document base changed");
            self.memo_base = Some(doc.base_url.clone());
        }
    }

    pub fn add_stylesheet(&mut self, css: &str, url: &Url) -> StyleStats {
        let sheet = parse_stylesheet(css, url, Origin::Author);
        self.author.push(sheet);
        self.class_reach.get_mut().key = u64::MAX;
        self.author_scopes.push(None);
        self.clear_style_memo("stylesheet added");
        self.memo_unsafe = false;
        self.collect_stats()
    }

    /// A stylesheet declared inside a shadow root. Its selectors only match
    /// that tree (plus `:host` and `::slotted(...)`).
    pub fn add_stylesheet_scoped(&mut self, css: &str, url: &Url, scope: NodeId) -> StyleStats {
        let sheet = parse_stylesheet(css, url, Origin::Author);
        self.author.push(sheet);
        self.class_reach.get_mut().key = u64::MAX;
        self.author_scopes.push(Some(scope));
        self.clear_style_memo("scoped stylesheet added");
        self.collect_stats()
    }

    /// Applies a change to the document's own sheets without re-parsing the
    /// rest, when it is one a page makes at runtime: sheets appended (a
    /// component library injecting its `<style>`), or the text of one sheet
    /// changed (CSS-in-JS appending rules to its tag). Returns the selector
    /// keys of every rule added or removed, so the caller restyles only the
    /// elements those rules can match, or `None` when the change needs the
    /// full cascade (any other edit, or a rule whose subject has no id, class
    /// or tag, like `*` or `:root`).
    pub fn update_document_sheets(
        &mut self,
        old: &[String],
        new: &[String],
        url: &Url,
    ) -> Option<Vec<InvalidationKey>> {
        if old
            .iter()
            .chain(new.iter())
            .any(|css| css.to_ascii_lowercase().contains("@color-profile"))
        {
            return None;
        }
        let doc_sheets = self.author_scopes.iter().take_while(|s| s.is_none()).count();
        if self.author_scopes[doc_sheets..].iter().any(|s| s.is_none()) {
            return None;
        }
        let live = |list: &[String]| list.iter().filter(|c| !c.trim().is_empty()).count();
        if live(old) != doc_sheets {
            return None;
        }
        let mut keys = Vec::new();
        if new.len() > old.len() && new[..old.len()] == *old {
            // Appended sheets go after the existing document sheets.
            let mut at = doc_sheets;
            for css in &new[old.len()..] {
                if css.trim().is_empty() {
                    continue;
                }
                let sheet = parse_stylesheet(css, url, Origin::Author);
                keys.extend(sheet_keys(&sheet)?);
                self.author.insert(at, sheet);
                self.class_reach.get_mut().key = u64::MAX;
                self.author_scopes.insert(at, None);
                at += 1;
            }
        } else if new.len() == old.len() {
            let changed: Vec<usize> = (0..new.len()).filter(|i| new[*i] != old[*i]).collect();
            if changed.len() != 1 {
                return if changed.is_empty() { Some(Vec::new()) } else { None };
            }
            let i = changed[0];
            if old[i].trim().is_empty() || new[i].trim().is_empty() {
                return None;
            }
            let at = old[..i].iter().filter(|c| !c.trim().is_empty()).count();
            let sheet = parse_stylesheet(&new[i], url, Origin::Author);
            // Rules present in both versions match the same elements as
            // before; only the ones that appeared or disappeared matter.
            let before: std::collections::HashSet<String> =
                self.author[at].rules.iter().map(rule_signature).collect();
            let after: std::collections::HashSet<String> = sheet.rules.iter().map(rule_signature).collect();
            for rule in self.author[at].rules.iter().filter(|r| !after.contains(&rule_signature(r))) {
                keys.extend(rule_keys(rule)?);
            }
            for rule in sheet.rules.iter().filter(|r| !before.contains(&rule_signature(r))) {
                keys.extend(rule_keys(rule)?);
            }
            self.author[at] = sheet;
            self.class_reach.get_mut().key = u64::MAX;
        } else {
            return None;
        }
        self.rule_index = self.build_rule_index();
        self.pseudo_masks = self.rule_index.entries.iter().fold(0u8, |m, e| m | e.2);
        self.layer_ranks = build_layer_ranks(&self.ua, &self.author);
        self.stats = self.collect_stats();
        self.clear_style_memo("document sheets changed");
        self.memo_unsafe = false;
        Some(keys)
    }

    /// Replaces the sheets scoped to one shadow root (a component re-rendered
    /// its `<style>`), leaving every other sheet and computed style alone.
    /// The caller restyles the root's host afterwards.
    pub fn replace_scoped_sheets(&mut self, root: NodeId, sheets: &[String], url: &Url) {
        let mut i = 0;
        while i < self.author.len() {
            if self.author_scopes[i] == Some(root) {
                self.author.remove(i);
                self.class_reach.get_mut().key = u64::MAX;
                self.author_scopes.remove(i);
            } else {
                i += 1;
            }
        }
        for css in sheets {
            if !css.trim().is_empty() {
                self.author.push(parse_stylesheet(css, url, Origin::Author));
                self.class_reach.get_mut().key = u64::MAX;
                self.author_scopes.push(Some(root));
            }
        }
        self.rule_index = self.build_rule_index();
        self.pseudo_masks = self.rule_index.entries.iter().fold(0u8, |m, e| m | e.2);
        self.layer_ranks = build_layer_ranks(&self.ua, &self.author);
        self.stats = self.collect_stats();
        self.clear_style_memo("scoped sheets replaced");
        self.memo_unsafe = false;
    }

    pub fn clear_author_sheets(&mut self) {
        self.author.clear();
        self.class_reach.get_mut().key = u64::MAX;
        self.author_scopes.clear();
        self.styles.clear();
        self.pseudo.clear();
        self.style_intern.clear();
        self.style_changes_all = true;
        self.changed_style_nodes.clear();
        self.changed_style_pseudos.clear();
        self.clear_style_memo("author sheets cleared");
        self.memo_unsafe = false;
    }

    /// Updates `prefers-color-scheme` and drops the style memo so
    /// `light-dark()` and media queries recompute.
    pub fn set_prefers_dark(&mut self, dark: bool) {
        if self.media.prefers_dark != dark {
            self.media.prefers_dark = dark;
            self.clear_style_memo("prefers-color-scheme changed");
        }
    }

    pub fn set_viewport(&mut self, w: f32, h: f32) {
        let next = Size::new(w.max(1.0), h.max(1.0));
        if next != self.media.viewport {
            // Media queries read the viewport, and `vw`/`vh` resolve against
            // it, so every entry is suspect.
            self.media.viewport = next;
            self.clear_style_memo("viewport changed");
            return;
        }
        self.media.viewport = next;
    }

    fn collect_stats(&mut self) -> StyleStats {
        let mut stats = StyleStats {
            sheets: self.author.len() + 1,
            css_bytes: self.ua.bytes,
            ..Default::default()
        };
        for s in &self.author {
            stats.css_bytes += s.bytes;
        }
        stats.style_cache_entries = self.memo_entries;
        stats.style_cache_resets = self.memo_resets;
        stats
    }

    /// The winning declaration for each requested property on `node`, as the
    /// cascade resolves it. Unlike reading the computed style, this keeps the
    /// selector and origin that won, which the inspector shows.
    ///
    /// Scope: document and user-agent sheets, media queries and cascade layers
    /// are honoured. Shadow-scoped sheets, `::part`/`::slotted`, `@container`
    /// rules and presentation hints are not walked here (they are when the
    /// computed style is built), so a node styled only through one of those
    /// reports no winner rather than a wrong one.
    pub fn winning_declarations(
        &self,
        doc: &Document,
        node: NodeId,
        properties: &[&str],
    ) -> Vec<CascadedDeclaration> {
        let mut winners: HashMap<String, ((u8, u8, u32, u16, u16, u16, u32), u32, CascadedDeclaration)> = HashMap::new();
        let ctx = MatchContext {
            hover: self.hover,
            active: self.active,
            focus: self.focus,
            target: self.target.as_deref(),
            visited: &self.visited,
            scope: None,
        };
        let mut seq: u32 = 0;
        for (sheet_idx, sheet) in std::iter::once(&self.ua).chain(self.author.iter()).enumerate() {
            for rule in &sheet.rules {
                if !media_matches(&rule.media, &self.media) || rule.container.is_some() {
                    continue;
                }
                let mut best: Option<Specificity> = None;
                for sel in &rule.selectors {
                    if sel.pseudo_element.is_some() {
                        continue;
                    }
                    if matcher(doc, node, sel, &ctx) {
                        best = Some(match best {
                            Some(b) => b.max(sel.specificity),
                            None => sel.specificity,
                        });
                    }
                }
                let Some(spec) = best else { continue };
                let layer = rule
                    .layer
                    .and_then(|li| self.layer_ranks.get(sheet_idx).and_then(|v| v.get(li).copied()))
                    .unwrap_or(u32::MAX);
                for d in &rule.declarations {
                    if !properties.is_empty() && !properties.contains(&d.name.as_str()) {
                        continue;
                    }
                    let key = rank_key(sheet.origin, d.important, layer, spec, seq);
                    let packed = key;
                    let entry = CascadedDeclaration {
                        property: d.name.clone(),
                        value: d.value.clone(),
                        selector: rule.selector_text.clone(),
                        origin: sheet.origin,
                        important: d.important,
                    };
                    let replace = winners
                        .get(&d.name)
                        .map(|(p, _, _)| packed >= *p)
                        .unwrap_or(true);
                    if replace {
                        winners.insert(d.name.clone(), (packed, seq, entry));
                    }
                    seq = seq.wrapping_add(1);
                }
            }
        }
        if let Some(attr) = doc.attr(node, "style") {
            for d in parse_declarations(attr) {
                if !properties.is_empty() && !properties.contains(&d.name.as_str()) {
                    continue;
                }
                let key = rank_key(
                    Origin::Author,
                    d.important,
                    u32::MAX,
                    Specificity { a: 1000, b: 0, c: 0 },
                    seq,
                );
                let packed = key;
                winners.insert(
                    d.name.clone(),
                    (
                        packed,
                        seq,
                        CascadedDeclaration {
                            property: d.name.clone(),
                            value: d.value.clone(),
                            selector: "element.style".into(),
                            origin: Origin::Author,
                            important: d.important,
                        },
                    ),
                );
                seq = seq.wrapping_add(1);
            }
        }
        let mut out: Vec<(u32, CascadedDeclaration)> =
            winners.into_values().map(|(_, seq, d)| (seq, d)).collect();
        out.sort_by_key(|(seq, _)| *seq);
        out.into_iter().map(|(_, d)| d).collect()
    }

    /// True when some winning declaration uses `ch` or `ex`, so a change of
    /// the document-wide font ratios can change a length. When false nothing
    /// the ratios feed was ever asked for, and a restyle changes no style.
    pub fn uses_font_units(&self) -> bool {
        self.font_units_used.get()
    }

    pub fn style(&self, node: NodeId) -> &ComputedStyle {
        self.styles.get(&node).map(|s| s.as_ref()).unwrap_or(&self.fallback)
    }

    /// Returns a cheaply cloneable handle to an element's computed style.
    pub fn style_rc(&self, node: NodeId) -> Rc<ComputedStyle> {
        self.styles.get(&node).cloned().unwrap_or_else(|| Rc::new(self.fallback.clone()))
    }

    pub fn pseudo_style_rc(&self, node: NodeId, which: PseudoElement) -> Option<Rc<ComputedStyle>> {
        self.pseudo.get(&(node, which)).cloned()
    }

    /// `true` when an element has computed styles in the current pass.
    pub fn is_styled(&self, node: NodeId) -> bool {
        self.styles.contains_key(&node)
    }

    pub fn pseudo_style(&self, node: NodeId, which: PseudoElement) -> Option<&ComputedStyle> {
        self.pseudo.get(&(node, which)).map(|s| s.as_ref())
    }

    /// Declarations of the last `@position-try --name` rule across the sheets.
    pub fn position_try_declarations(&self, name: &str) -> Option<Vec<Declaration>> {
        let mut found = None;
        for sheet in std::iter::once(&self.ua).chain(self.author.iter()) {
            for rule in &sheet.position_try {
                if rule.name == name {
                    found = Some(rule.declarations.clone());
                }
            }
        }
        found
    }

    /// True when any computed style uses CSS anchor positioning.
    pub fn uses_anchor_positioning(&self) -> bool {
        self.styles.values().any(|s| s.has_anchor_positioning())
            || self.pseudo.values().any(|s| s.has_anchor_positioning())
    }

    pub fn compute(&mut self, doc: &Document) {
        let started = Instant::now();
        // A style pass is a stable snapshot of the DOM, so `:has()` answers
        // can be reused within it and must not survive into the next one.
        veyra_dom::selector::clear_has_cache();
        self.font_units_used.set(false);
        // A document without a doctype renders in quirks mode, which adds
        // Chromium's quirks UA rules (tables reset font inheritance, forms
        // get a bottom margin).
        if doc.quirks_mode != self.ua_quirks {
            let base = Url::parse("about:blank").unwrap();
            let css = if doc.quirks_mode {
                format!("{UA_CSS}\n{}", crate::ua::QUIRKS_CSS)
            } else {
                UA_CSS.to_string()
            };
            self.ua = parse_stylesheet(&css, &base, Origin::UserAgent);
            self.class_reach.get_mut().key = u64::MAX;
            self.ua_quirks = doc.quirks_mode;
            self.clear_style_memo("quirks mode changed");
        }
        self.note_memo_env(doc);
        self.rule_index = self.build_rule_index();
        self.pseudo_masks = self.rule_index.entries.iter().fold(0u8, |m, e| m | e.2);
        self.layer_ranks = build_layer_ranks(&self.ua, &self.author);
        self.color_profiles = self.collect_color_profiles();
        self.styles.clear();
        self.pseudo.clear();
        self.style_intern.clear();
        self.style_changes_all = true;
        self.in_full_pass = true;
        self.changed_style_nodes.clear();
        self.changed_style_pseudos.clear();
        self.stats = self.collect_stats();
        self.fallback = ComputedStyle::initial();
        // The memo survives this pass, so the next full pass (a scroll, a
        // resize that did not change the viewport, a reload of the same DOM)
        // pays only for the elements whose key changed. The structural test
        // list is part of the key layout: if its length or order moves, every
        // stored key is meaningless.
        let tests = self.rule_index.struct_tests.clone();
        if self.struct_tests != tests {
            self.clear_style_memo("structural tests changed");
        }
        self.struct_tests = tests;
        // `VEYRA_NO_STYLE_CACHE=1` runs the same binary without the memo, so
        // two renders can be compared pixel for pixel.
        self.cache_pass = std::env::var_os("VEYRA_NO_STYLE_CACHE").is_none()
            && !self.memo_unsafe
            && !doc.shadow_roots.keys().any(|host| doc.is_in_document(*host))
            && self.author_scopes.iter().all(|s| s.is_none())
            && self.struct_tests.len() <= 512;
        // Without a query container, `cq` units resolve against the viewport.
        let prev_cq = crate::values::set_container_size(self.media.viewport.w, self.media.viewport.h);
        let Some(html) = doc.document_element() else {
            crate::values::set_container_size(prev_cq.0, prev_cq.1);
            self.in_full_pass = false;
            self.stats.ms = started.elapsed().as_millis() as u64;
            return;
        };
        let root_parent = ComputedStyle::initial();
        let root_pos = SiblingPosition { index: 1, count: 1, type_index: 1, type_count: 1 };
        let root_parent = Rc::new(root_parent);
        let prev_root_font = self.root_font_size;
        let (mut root_style, mut root_key) =
            self.styled(doc, html, &root_parent, None, true, root_pos);
        // `rem` units resolve against the root font size, which no key holds.
        // If it moved, every cached entry may have resolved `rem` against the
        // old one, so drop them and key the root again.
        if (prev_root_font - root_style.font_size).abs() > 0.001 {
            self.clear_style_memo("root font size changed");
            let again = self.styled(doc, html, &root_parent, None, true, root_pos);
            root_style = again.0;
            root_key = again.1;
        }
        self.root_font_size = root_style.font_size;
        self.put_style(html, root_style.clone());
        self.stats.elements += 1;
        self.compute_pseudos(doc, html, &root_style);
        self.style_children(doc, html, &root_style, root_key, self.media.viewport.w);
        self.style_shadow_trees(doc);
        self.in_full_pass = false;
        crate::values::set_container_size(prev_cq.0, prev_cq.1);
        self.stats.ms = started.elapsed().as_millis() as u64;
        let _ = Display::Block;
        let _ = Length::Auto;
    }

    /// Restyles a single node and its subtree from the current cascade,
    /// reusing the computed styles of its ancestors. Used for on-demand style
    /// recalculation after a DOM change, which keeps `getComputedStyle` cheap
    /// on documents with thousands of elements.
    pub fn restyle_subtree(&mut self, doc: &Document, node: NodeId) {
        if !doc.is_element(node) {
            return;
        }
        // Style any ancestor that has no computed style yet (freshly inserted
        // subtrees), top-down, so inheritance is correct.
        let mut missing: Vec<NodeId> = Vec::new();
        let mut cur = node;
        while let Some(parent) = doc.parent(cur) {
            if self.styles.contains_key(&parent) {
                break;
            }
            missing.push(parent);
            cur = parent;
        }
        for n in missing.into_iter().rev() {
            let parent_style = doc
                .parent(n)
                .and_then(|p| self.styles.get(&p).cloned())
                .unwrap_or_else(|| Rc::new(self.fallback.clone()));
            let (style, matched, decls, candidates, _cacheable) = self.compute_style(doc, n, &parent_style, None);
            self.stats.matched_rules += matched;
            self.stats.candidates += candidates;
            self.stats.declarations += decls;
            let style = Rc::new(style);
            self.put_style(n, style.clone());
            self.compute_pseudos(doc, n, &style);
        }
        let parent_style = doc
            .parent(node)
            .and_then(|p| self.styles.get(&p).cloned())
            .unwrap_or_else(|| Rc::new(self.fallback.clone()));
        self.note_memo_env(doc);
        // The memo outlives passes, so a restyle starts from its ancestors'
        // keys and the untouched part of the subtree is served from it.
        let parent_key = self.parent_key_of(doc, node);
        let pos = self.position_of(doc, node);
        let (style, mut child_key) =
            self.styled(doc, node, &parent_style, parent_key, parent_key.is_some(), pos);
        // A root font-size change moves every `rem` value in the document.
        if doc.document_element() == Some(node)
            && (style.font_size - self.root_font_size).abs() > 0.001
        {
            self.root_font_size = style.font_size;
            self.clear_style_memo("root font size changed");
            child_key = None;
        }
        self.put_style(node, style.clone());
        self.compute_pseudos(doc, node, &style);
        let content_w = content_width_of(&style, self.media.viewport.w);
        self.style_children(doc, node, &style, child_key, content_w);
        // Shadow trees hosted inside the subtree inherit from their hosts, so
        // they are part of it too (outermost first).
        let mut hosts: Vec<(usize, NodeId, NodeId)> = doc
            .shadow_roots
            .iter()
            .filter_map(|(h, r)| {
                let mut depth = 0usize;
                let mut cur = Some(*h);
                while let Some(c) = cur {
                    if c == node {
                        return Some((depth, *h, *r));
                    }
                    depth += 1;
                    cur = doc.parent(c);
                }
                None
            })
            .collect();
        hosts.sort_by_key(|(d, ..)| std::cmp::Reverse(*d));
        hosts.reverse();
        for (_, host, root) in hosts {
            let Some(host_style) = self.styles.get(&host).cloned() else { continue };
            let content_w = content_width_of(&host_style, self.media.viewport.w);
            self.style_children(doc, root, &host_style, None, content_w);
        }
    }

    fn build_rule_index(&self) -> RuleIndex {
        let mut index = RuleIndex::default();
        for (si, sheet) in std::iter::once(&self.ua).chain(self.author.iter()).enumerate() {
            for (ri, rule) in sheet.rules.iter().enumerate() {
                index.add(si, ri, &rule.selectors, rule.container.is_none());
            }
        }
        index
    }

    fn style_shadow_trees(&mut self, doc: &Document) {
        let hosts: Vec<(NodeId, NodeId)> = doc.shadow_roots.iter().map(|(h, r)| (*h, *r)).collect();
        for (host, root) in hosts {
            let Some(host_style) = self.styles.get(&host).cloned() else { continue };
            let content_w = content_width_of(&host_style, self.media.viewport.w);
            self.style_children(doc, root, &host_style, None, content_w);
        }
    }

    /// Computes one element's style, through the pass memo when its whole chain
    /// from the root is cacheable. Returns the style and the key id its children
    /// should use; `None` means the chain stops here and nothing below is
    /// cached, because the parent's style is not determined by a key alone.
    fn styled(
        &mut self,
        doc: &Document,
        node: NodeId,
        parent_style: &Rc<ComputedStyle>,
        parent_key: Option<u32>,
        may_cache: bool,
        pos: SiblingPosition,
    ) -> (Rc<ComputedStyle>, Option<u32>) {
        let key_on = may_cache && self.cache_pass;
        let mut key_hash = 0u64;
        let mut bits = [0u64; 8];
        let mut words = 0usize;
        if key_on {
            for (i, t) in self.struct_tests.iter().enumerate() {
                if t.matches(pos) {
                    bits[i / 64] |= 1 << (i % 64);
                }
            }
            words = self.struct_tests.len().div_ceil(64);
            let epoch = doc.attr_epoch(node);
            let fact = match self.fact_hashes.get(&node) {
                Some(&(e, h)) if e == epoch => h,
                _ => {
                    let h = fact_hash(doc, node);
                    self.fact_hashes.insert(node, (epoch, h));
                    h
                }
            };
            key_hash = key_hash_from_fact(fact, parent_key, &bits[..words]);
            if let Some(bucket) = self.style_cache.get(&key_hash) {
                if let Some(e) = bucket
                    .iter()
                    .find(|e| e.key.matches(doc, node, parent_key, &bits[..words]))
                {
                    let (style, id) = (e.style.clone(), e.id);
                    self.stats.style_cache_hits += 1;
                    self.node_keys.insert(node, id);
                    return (style, Some(id));
                }
            }
        }
        let (style, matched, decls, candidates, cacheable) =
            self.compute_style(doc, node, parent_style, None);
        self.stats.matched_rules += matched;
        self.stats.candidates += candidates;
        self.stats.declarations += decls;
        let style = Rc::new(style);
        // A query container publishes its size for `cq` units inside its
        // descendants. That size is not part of a key, so once a page uses a
        // container the memo is off until the sheets change.
        if style.container_type != ContainerType::Normal && !self.memo_unsafe {
            self.memo_unsafe = true;
            self.cache_pass = false;
            self.clear_style_memo("query container in use");
        }
        let key_id = if key_on && cacheable && self.cache_pass {
            let id = self.next_style_key;
            self.next_style_key += 1;
            let k = StyleKey::of(doc, node, parent_key, &bits[..words]);
            self.style_cache.entry(key_hash).or_default().push(MemoEntry {
                key: k,
                style: style.clone(),
                id,
            });
            self.memo_entries += 1;
            self.node_keys.insert(node, id);
            // The memo now outlives the pass, so it needs a ceiling: drop
            // it rather than grow with every class a script ever sets.
            if self.memo_entries > MEMO_CAP {
                self.clear_style_memo("memo cap reached");
            }
            Some(id)
        } else {
            None
        };
        (style, key_id)
    }

    /// The stored memo key of `node`'s parent, read in one lookup. It is only
    /// there when the parent's own chain was keyed and nothing has invalidated
    /// it since; a miss simply means the restyle does not use the memo.
    fn parent_key_of(&self, doc: &Document, node: NodeId) -> Option<u32> {
        if !self.cache_pass {
            return None;
        }
        let parent = doc.parent(node)?;
        if !doc.is_element(parent) {
            return None;
        }
        self.node_keys.get(&parent).copied()
    }

    /// 1-based position of `node` among its element siblings, for the
    /// structural tests in the key. Only computed when a rule uses one.
    fn position_of(&self, doc: &Document, node: NodeId) -> SiblingPosition {
        if self.struct_tests.is_empty() {
            return SiblingPosition::default();
        }
        let Some(parent) = doc.parent(node) else {
            return SiblingPosition { index: 1, count: 1, type_index: 1, type_count: 1 };
        };
        let need_type = tests_need_type_counts(&self.struct_tests);
        if !need_type {
            let mut index = 0usize;
            let mut count = 0usize;
            for c in doc.children(parent) {
                if doc.is_element(*c) {
                    count += 1;
                    if *c == node {
                        index = count;
                    }
                }
            }
            if index == 0 {
                return SiblingPosition::default();
            }
            return SiblingPosition { index, count, type_index: 0, type_count: 0 };
        }
        if !self.rule_index.of_type_any {
            let tag = doc.tag_name(node);
            let asked = self.rule_index.of_type_tags.contains(tag);
            let (mut index, mut count, mut type_total, mut node_ti) = (0usize, 0usize, 0usize, 0usize);
            for c in doc.children(parent) {
                if doc.is_element(*c) {
                    count += 1;
                    if asked && doc.tag_name(*c) == tag {
                        type_total += 1;
                        if *c == node {
                            node_ti = type_total;
                        }
                    }
                    if *c == node {
                        index = count;
                    }
                }
            }
            if index == 0 {
                return SiblingPosition::default();
            }
            return SiblingPosition {
                index,
                count,
                type_index: if asked { node_ti } else { 0 },
                type_count: if asked { type_total } else { 0 },
            };
        }
        let kids: Vec<NodeId> = doc
            .children(parent)
            .iter()
            .copied()
            .filter(|c| doc.is_element(*c))
            .collect();
        let Some(i) = kids.iter().position(|c| *c == node) else {
            return SiblingPosition::default();
        };
        sibling_positions(doc, &kids).get(i).copied().unwrap_or_default()
    }

    /// Styles `parent`'s children. `parent_content_w` is the estimated content
    /// width of `parent`, used both as their containing block and to size query
    /// containers before layout has run.
    fn style_children(
        &mut self,
        doc: &Document,
        parent: NodeId,
        parent_style: &Rc<ComputedStyle>,
        parent_key: Option<u32>,
        parent_content_w: f32,
    ) -> u64 {
        let mut subtree_elements = 0u64;
        let raw: &[NodeId] = doc.children(parent);
        let all_elements = raw.iter().all(|c| doc.is_element(*c));
        let mut owned: Vec<NodeId> = Vec::new();
        let kids: &[NodeId] = if all_elements {
            raw
        } else {
            owned.extend(raw.iter().copied().filter(|c| doc.is_element(*c)));
            &owned
        };
        // Structural test answers, computed once per parent so thousands of
        // siblings cost one pass, not one walk per sibling. A page with no
        // `:*-of-type` test only needs the index and the count, which the loop
        // already has, so no per-parent vector or tag map is built.
        let need_type = tests_need_type_counts(&self.struct_tests);
        let use_specific = need_type && !self.rule_index.of_type_any;
        let positions = if self.cache_pass && !self.struct_tests.is_empty() && need_type && !use_specific {
            sibling_positions(doc, kids)
        } else {
            Vec::new()
        };
        let type_totals = if self.cache_pass && !self.struct_tests.is_empty() && use_specific {
            of_type_counts(doc, kids, &self.rule_index.of_type_tags)
        } else {
            Vec::new()
        };
        let mut seen_types: Vec<(&str, usize)> = Vec::new();
        for (i, child) in kids.iter().copied().enumerate() {
            let pos = if self.struct_tests.is_empty() || !self.cache_pass {
                SiblingPosition::default()
            } else if !need_type {
                SiblingPosition {
                    index: i + 1,
                    count: kids.len(),
                    type_index: 0,
                    type_count: 0,
                }
            } else if use_specific {
                let tag = doc.tag_name(child);
                if let Some((_, total)) = type_totals.iter().find(|(t, _)| *t == tag) {
                    let seen = match seen_types.iter_mut().find(|(t, _)| *t == tag) {
                        Some(e) => {
                            e.1 += 1;
                            e.1
                        }
                        None => {
                            seen_types.push((tag, 1));
                            1
                        }
                    };
                    SiblingPosition {
                        index: i + 1,
                        count: kids.len(),
                        type_index: seen,
                        type_count: *total,
                    }
                } else {
                    SiblingPosition {
                        index: i + 1,
                        count: kids.len(),
                        type_index: 0,
                        type_count: 0,
                    }
                }
            } else {
                positions.get(i).copied().unwrap_or_default()
            };
            let (style, child_key) =
                self.styled(doc, child, parent_style, parent_key, parent_key.is_some(), pos);
            self.put_style(child, style.clone());
            self.stats.elements += 1;
            subtree_elements += 1;
            // The child was served from the memo under the same key id, and
            // nothing in its DOM subtree or any shadow tree changed since its
            // subtree was last styled in full. Its descendant styles, pseudo
            // styles and keys are still in place, so skip the whole subtree.
            if let Some(cid) = child_key {
                if let Some(&(se, she, old_id, below)) = self.clean_subtrees.get(&child) {
                    if !self.in_full_pass
                        && old_id == cid
                        && se == doc.style_epoch(child)
                        && she == doc.shadow_epoch()
                        && doc.shadow_root(child).is_none()
                        && style.container_type == ContainerType::Normal
                    {
                        STYLE_CHILD_SUBTREE_SKIPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        self.stats.elements += below as usize;
                        subtree_elements += below;
                        continue;
                    }
                }
            }
            // Descendants of a query container resolve `cqw`/`cqh` against its
            // size, so publish the container's size for the subtree.
            let content_w = content_width_of(&style, parent_content_w);
            let prev_cq = if style.container_type == ContainerType::Normal {
                None
            } else {
                let current = crate::values::current_container_size();
                // Layout knows the container's real size; the estimate is only
                // for the first pass, before anything has been laid out.
                let recorded = crate::values::container_size_for(child.0);
                let w = match recorded {
                    Some((w, _)) if w > 0.0 => w,
                    _ => content_w,
                };
                let h = match recorded {
                    Some((_, h)) if h > 0.0 => h,
                    _ => content_height_of(&style, w, current.1),
                };
                crate::values::set_container_size(w, h);
                Some(current)
            };
            self.compute_pseudos(doc, child, &style);
            let below = self.style_children(doc, child, &style, child_key, content_w);
            subtree_elements += below;
            // Shadow content inherits from its host and must be styled while
            // the host is known. A separate pass over the shadow-root map
            // visits nested roots in hash order, so a root whose host lives
            // inside another shadow tree could be reached before that host had
            // a style and then been skipped entirely (YouTube's Polymer element
            // tree lost its scoped styles that way).
            if let Some(root) = doc.shadow_root(child) {
                let shadow_below = self.style_children(doc, root, &style, None, content_w);
                subtree_elements += shadow_below;
                let _ = shadow_below;
            } else if let Some(cid) = child_key {
                self.clean_subtrees.insert(
                    child,
                    (doc.style_epoch(child), doc.shadow_epoch(), cid, below),
                );
            }
            if let Some(prev) = prev_cq {
                crate::values::set_container_size(prev.0, prev.1);
            }
        }
        subtree_elements
    }

    /// Whether `@container` rules guarded by `cq` apply to `node`: the nearest
    /// ancestor that is a query container (with a matching name) is measured by
    /// the previous layout pass, which is why this is evaluated here rather
    /// than parsed away.
    fn container_matches(&self, doc: &Document, node: NodeId, cq: &ContainerQuery) -> bool {
        let mut cur = doc.parent(node);
        while let Some(n) = cur {
            if let Some(style) = self.styles.get(&n) {
                if style.container_type != ContainerType::Normal {
                    let named = cq.name.as_ref().map_or(true, |want| {
                        style.container_name.split_whitespace().any(|have| have == want)
                    });
                    if named {
                        let (w, h) =
                            crate::values::container_size_for(n.0).unwrap_or((0.0, 0.0));
                        return container_conditions_match(&cq.conditions, w, h);
                    }
                }
            }
            cur = doc.parent(n);
        }
        false
    }

    fn compute_pseudos(&mut self, doc: &Document, node: NodeId, parent_style: &Rc<ComputedStyle>) {
        // Which pseudo-elements a rule could target on this element: any rule
        // without a tag, plus the rules whose subject tag matches this one.
        let mut wanted = self.rule_index.pseudo_any;
        if !self.rule_index.pseudo_by_tag.is_empty() {
            let tag = doc.tag_name(node);
            for (want, bits) in &self.rule_index.pseudo_by_tag {
                if want.eq_ignore_ascii_case(tag) {
                    wanted |= *bits;
                }
            }
        }
        for pe in [PseudoElement::Before, PseudoElement::After] {
            // No rule targets this pseudo-element on this element, so its
            // cascade cannot set `content` and would find nothing else.
            if wanted & mask_of(pe) == 0 {
                continue;
            }
            // The stylesheet has some rule for this pseudo-element, but this
            // element is not a candidate for any of them: skip the whole
            // cascade. Without this, one `::after` rule anywhere made every
            // restyled element build an inherited style just to drop it.
            // Check the index keys first: building a candidate vec allocates
            // and lowercases the tag, and almost no element carries the class
            // or tag a pseudo rule names.
            if !self.rule_index.has_pseudo_candidate(doc, node, mask_of(pe)) {
                continue;
            }
            if self.rule_index.candidates(doc, node, Some(pe.css_name())).is_empty() {
                continue;
            }
            let (mut style, _, _, _, _) = self.compute_style(doc, node, parent_style, Some(pe));
            if let Some(raw) = style.content.clone() {
                Rc::make_mut(&mut style.extras).content = Some(resolve_content(&raw, doc, node));
                let style = Rc::new(style);
                let key = (node, pe);
                if !self.pseudo.get(&key).is_some_and(|old| Rc::ptr_eq(old, &style)) {
                    let style = self.intern_style(style);
                    self.pseudo.insert(key, style);
                    if !self.style_changes_all {
                        self.changed_style_pseudos.push(key);
                    }
                }
                self.stats.pseudo_elements += 1;
            }
        }
    }

    fn compute_style(
        &self,
        doc: &Document,
        node: NodeId,
        parent: &ComputedStyle,
        pseudo: Option<PseudoElement>,
    ) -> (ComputedStyle, usize, usize, usize, bool) {
        // Whether every candidate rule is a pure function of the facts a style
        // key holds. One rule that reads live state makes the whole element
        // uncacheable, which is the conservative answer.
        let mut cacheable = true;
        // (declaration, specificity, origin, source order, layer priority).
        let mut matched: Vec<(Declaration, Specificity, Origin, u32, u32)> = Vec::new();
        let mut ctx = MatchContext {
            hover: self.hover,
            active: self.active,
            focus: self.focus,
            target: self.target.as_deref(),
            visited: &self.visited,
            scope: None,
        };
        let want_pseudo = pseudo.map(|p| p.css_name());
        let mut matched_rules = 0usize;
        // A single monotonically increasing sequence number spans all sheets.
        // `rule.order` restarts at zero in every stylesheet, so using it alone
        // let an early stylesheet beat a later one that should override it
        // (MediaWiki's site styles hid the logo icon that Vector re-enabled).
        let mut seq: u32 = 0;
        if pseudo.is_none() {
            for d in presentation_hints(doc, node) {
                matched.push((d, Specificity::default(), Origin::Author, seq, 0));
                seq += 1;
            }
        }
        // Read once per element, not once per candidate rule: this is an
        // ancestor walk, and a document-sheet rule on a normal page otherwise
        // paid it for every candidate the index returned.
        let node_in_shadow = doc.is_in_shadow(node);
        let candidates = self.rule_index.candidates(doc, node, want_pseudo);
        for eid in &candidates {
            if !self.rule_index.cacheable[*eid as usize] {
                cacheable = false;
            }
            let (sheet_idx, rule_idx, _) = self.rule_index.entries[*eid as usize];
            let scope = if sheet_idx == 0 {
                None
            } else {
                self.author_scopes.get(sheet_idx - 1).copied().flatten()
            };
            // Document styles do not pierce a shadow boundary; shadow styles
            // only reach their own tree, their host (`:host`) and slotted
            // light content (`::slotted`).
            let (in_scope, assigned) = if sheet_idx == 0 {
                // User-agent defaults apply inside shadow trees too.
                (true, false)
            } else {
                match scope {
                Some(root) => {
                    let host = doc.host_of(root);
                    let in_tree = doc.in_shadow_tree(node, root);
                    let assigned = doc.assigned_in_shadow(node, root);
                    if host == Some(node) {
                        (true, false)
                    } else if in_tree {
                        (true, false)
                    } else if assigned {
                        (true, true)
                    } else {
                        (false, false)
                    }
                }
                None => (!node_in_shadow, false),
                }
            };
            let sheet = if sheet_idx == 0 {
                &self.ua
            } else {
                &self.author[sheet_idx - 1]
            };
            let rule = &sheet.rules[rule_idx];
            if !in_scope {
                // A document `::part()` rule pierces the boundary. The
                // per-selector check below skips the other selectors of a
                // mixed rule, so only allow the rule through here.
                let pierces = scope.is_none()
                    && sheet_idx != 0
                    && rule.selectors.iter().any(|s| {
                        s.pseudo_element
                            .as_deref()
                            .and_then(parse_part)
                            .is_some()
                    });
                if !pierces {
                    continue;
                }
            }
            if !media_matches(&rule.media, &self.media) {
                continue;
            }
            if let Some(cq) = &rule.container {
                if !self.container_matches(doc, node, cq) {
                    continue;
                }
            }
            let host_node = scope.and_then(|root| doc.host_of(root));
            let mut best: Option<Specificity> = None;
            for sel in &rule.selectors {
                ctx.scope = scope;
                let pseudo_element = sel.pseudo_element.as_deref();
                let part = pseudo_element.and_then(parse_part);
                let part_pierces = part.is_some() && scope.is_none() && sheet_idx != 0;
                if !in_scope && !part_pierces {
                    continue;
                }
                if let Some(part_name) = part {
                    if pseudo.is_some() || !node_in_shadow || !has_part(doc, node, part_name)
                    {
                        continue;
                    }
                    let mut host_selector = sel.clone();
                    host_selector.pseudo_element = None;
                    let host_matches = doc.shadow_roots.iter().any(|(host, root)| {
                        doc.in_shadow_tree(node, *root)
                            && matcher(doc, *host, &host_selector, &ctx)
                    });
                    if host_matches {
                        best = Some(match best {
                            Some(b) => b.max(sel.specificity),
                            None => sel.specificity,
                        });
                    }
                    continue;
                }
                let slotted = pseudo_element.and_then(parse_slotted);
                if let Some(inner) = slotted {
                    if !assigned {
                        continue;
                    }
                    if let Some(list) = Selector::parse_list(inner) {
                        if list.iter().any(|s| matcher(doc, node, s, &ctx)) {
                            best = Some(match best {
                                Some(b) => b.max(sel.specificity),
                                None => sel.specificity,
                            });
                        }
                    }
                    continue;
                }
                if pseudo_element != want_pseudo {
                    continue;
                }
                if host_node == Some(node) && scope.is_some() && !selector_has_host(sel) {
                    continue;
                }
                if matcher(doc, node, sel, &ctx) {
                    best = Some(match best {
                        Some(b) => b.max(sel.specificity),
                        None => sel.specificity,
                    });
                }
            }
            if let Some(spec) = best {
                matched_rules += 1;
                // Unlayered rules outrank every layer; inside `!important` the
                // whole layer order flips, so an unlayered important rule is the
                // weakest of them.
                let layer = rule
                    .layer
                    .and_then(|li| self.layer_ranks.get(sheet_idx).and_then(|v| v.get(li).copied()))
                    .unwrap_or(u32::MAX);
                for d in &rule.declarations {
                    let priority = if d.important { u32::MAX - layer } else { layer };
                    matched.push((d.clone(), spec, sheet.origin, seq, priority));
                    seq += 1;
                }
            }
        }
        if pseudo.is_none() {
            if let Some(attr) = doc.attr(node, "style") {
                for d in parse_declarations(attr) {
                    // The `style` attribute sits above every cascade layer.
                    matched.push((d, Specificity { a: 1000, b: 0, c: 0 }, Origin::Author, seq, u32::MAX));
                    seq += 1;
                }
            }
        }
        let _ = seq;

        // A pseudo-element with no matching declarations generates no box:
        // build no inherited style for it. For normal elements the inherited
        // base is still needed even when no rule matched.
        if pseudo.is_some() && matched.is_empty() {
            return (ComputedStyle::initial(), 0, 0, candidates.len(), cacheable);
        }
        let mut style = ComputedStyle::inherit_base(parent);
        matched.sort_by_key(|(d, spec, origin, order, layer)| {
            rank_key(*origin, d.important, *layer, *spec, *order)
        });
        // `VEYRA_DEBUG_STYLE=SomeClass` traces how a matching element's font
        // properties were decided, which is how cascade winners are audited
        // against Chromium.
        // One environment read per process instead of one per element:
        // `std::env::var` takes the environment lock and allocates, and this
        // runs for every element in the cascade.
        static DEBUG_STYLE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        let debug_style = DEBUG_STYLE
            .get_or_init(|| std::env::var("VEYRA_DEBUG_STYLE").ok())
            .as_deref();
        let debug_here = debug_style.as_ref().is_some_and(|want| {
            doc.attr(node, "class")
                .is_some_and(|class| class.contains(*want))
        });
        if debug_here {
            eprintln!(
                "STYLE-TRACE node={:?} class={:?}",
                node,
                doc.attr(node, "class").unwrap_or("")
            );
            for (d, spec, origin, order, _layer) in &matched {
                if d.name == "opacity" {
                    eprintln!(
                        "  {:?} {}: {:?} important={} spec=({},{},{}) order={}",
                        origin, d.name, d.value, d.important, spec.a, spec.b, spec.c, order
                    );
                }
                if d.name == "font-size" || d.name == "line-height" || d.name == "font" {
                    eprintln!(
                        "  {:?} {}: {:?} important={} spec=({},{},{}) order={}",
                        origin, d.name, d.value, d.important, spec.a, spec.b, spec.c, order
                    );
                }
            }
        }

        // Custom properties first, in cascade order.
        for (d, ..) in &matched {
            if d.name.starts_with("--") {
                // Store the raw token stream: variables resolve against the final
                // cascade, so a later declaration of another custom property must
                // still be visible inside this value.
                style.set_custom_property(d.name.clone(), d.value.clone());
            }
        }
        // `color-scheme` decides which arm `light-dark()` uses, so it has to be
        // known before any colour declaration is applied (rules often declare
        // `color` before `color-scheme`).
        if let Some((d, ..)) = matched.iter().rev().find(|(d, ..)| d.name == "color-scheme") {
            let value = resolve_vars(&d.value, &style.custom_properties, 0);
            let ctx = self.ctx(&style, doc);
            apply_declaration(&mut style, parent, &d.name, &value, ctx);
        }
        // Font size before everything else so relative units resolve. Only the
        // winning declaration applies, and em/percent resolve against the
        // parent: applying every matching rule in turn would compound sizes
        // (a UA `h1 { font-size: 2em }` plus an author `188%` plus `1.8em`
        // turned 16px into 108px instead of 28.8px).
        if let Some((d, ..)) = matched.iter().rev().find(|(d, ..)| d.name == "font-size") {
            let value = resolve_vars(&d.value, &style.custom_properties, 0);
            if debug_here {
                eprintln!(
                    "STYLE-TRACE chosen font-size decl={:?} resolved={:?} parent={} props100={:?} props300={:?}",
                    d.value,
                    value,
                    parent.font_size,
                    style.custom_properties.get("--brand-text-size-100"),
                    style.custom_properties.get("--brand-text-size-300")
                );
            }
            let mut ctx = self.ctx(&style, doc);
            ctx.font_size = parent.font_size;
            let root_size = ctx.root_font_size;
            let ctx_font = ctx.font_size;
            apply_declaration(&mut style, parent, &d.name, &value, ctx);
            if debug_here {
                eprintln!(
                    "STYLE-TRACE applied font-size value={:?} root={} ctx_font={} -> {}",
                    value, root_size, ctx_font, style.font_size
                );
            }
        }
        let font_size_rank = matched
            .iter()
            .rev()
            .find(|(d, ..)| d.name == "font-size")
            .map(|(d, spec, origin, order, layer)| {
                rank_key(*origin, d.important, *layer, *spec, *order)
            });
        for (d, spec, origin, order, layer) in &matched {
            // Custom properties were already collected in cascade order above.
            // Re-applying them here would make a declaration in between resolve
            // against an earlier value: Bootstrap's `.container-xxl` padding
            // (`calc(var(--bs-gutter-x) * .5)`) then read its own 1.5rem before
            // `.bd-gutter`'s 3rem, giving a 12px gutter instead of 24px.
            if d.name == "font-size" || d.name == "color-scheme" || d.name.starts_with("--") {
                continue;
            }
            let value = resolve_vars(&d.value, &style.custom_properties, 0);
            let ctx = self.ctx(&style, doc);
            // The `font` shorthand also sets the size, but only wins when it
            // outranks the winning `font-size` declaration. Primer's reset
            // (`button { font: inherit }`, specificity 0-0-1) would otherwise
            // undo `.Menu .Button { font-size: .875rem }` (0-2-0) and every
            // marketing-header button fell back to inherited 16px.
            let restore_font_size = if d.name == "font"
                && font_size_rank.is_some_and(|win| {
                    rank_key(*origin, d.important, *layer, *spec, *order) < win
                }) {
                Some(style.font_size)
            } else {
                None
            };
            apply_declaration(&mut style, parent, &d.name, &value, ctx);
            if let Some(size) = restore_font_size {
                style.font_size = size;
            }
        }
        // `ch` and `ex` are advances in the element's *final* font, but
        // declarations are applied in cascade order, so a rule that sets the
        // font may come after the rule that sizes a box in `ch` (`.hero{inline-
        // size:16ch}` then `.hero{font-family:Mona Sans}`). Reapply the length
        // declarations that use those units now that the font is known.
        if matched.iter().any(|(d, ..)| uses_font_units(&d.name, &d.value)) {
            self.font_units_used.set(true);
            for (d, ..) in &matched {
                if !uses_font_units(&d.name, &d.value) {
                    continue;
                }
                let value = resolve_vars(&d.value, &style.custom_properties, 0);
                let ctx = self.ctx(&style, doc);
                apply_declaration(&mut style, parent, &d.name, &value, ctx);
            }
        }
        style.resolve_medium_monospace();
        if debug_here {
            eprintln!(
                "STYLE-TRACE result font-size={} line-height={} (factor {:?} normal {}) opacity={}",
                style.font_size, style.line_height, style.line_height_factor, style.line_height_normal,
                style.opacity
            );
        }

        // Flex and grid items are blockified. Report `flex` instead of
        // `inline-flex` and lay the item out as a block-level box, the way a
        // real browser does; keeping the inline display made padded icon
        // anchors shrink to inline content and report inline-flex.
        if pseudo.is_none()
            && matches!(
                parent.display,
                Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
            )
        {
            style.display = style.display.blockified();
        }
        // An absolutely positioned or fixed box is blockified too (CSS Display
        // 3 §2.7), so `position:absolute; display:inline` lays out as a block.
        // Debian's download button is such an `<a>`: as an inline it broke into
        // line fragments that reached past the viewport and widened the whole
        // document by 82px.
        if style.position.is_out_of_flow() {
            style.display = style.display.blockified();
        }
        if style.display == Display::None {
            style.opacity = 1.0;
        }
        (style, matched_rules, matched.len(), candidates.len(), cacheable)
    }

    fn ctx(&self, style: &ComputedStyle, doc: &Document) -> StyleCtx {
        StyleCtx {
            font_size: style.font_size,
            root_font_size: self.root_font_size,
            viewport: self.media.viewport,
            current_color: style.color,
            base_url: doc.base_url.clone(),
            prefers_dark: self.media.prefers_dark,
            color_profiles: self.color_profiles.clone(),
        }
    }
}

/// Rule-index mask bit for a pseudo-element (`RuleIndex::entries`).
fn mask_of(pe: PseudoElement) -> u8 {
    match pe {
        PseudoElement::Before => 2,
        PseudoElement::After => 4,
        PseudoElement::Marker | PseudoElement::Placeholder => 8,
    }
}

/// Removes `node` and its DOM descendants from the stored key map.
fn drop_subtree_keys(doc: &Document, node: NodeId, keys: &mut HashMap<NodeId, u32, FxBuild>) {
    keys.remove(&node);
    for c in doc.children(node) {
        drop_subtree_keys(doc, *c, keys);
    }
}

fn drop_subtree_facts(doc: &Document, node: NodeId, facts: &mut HashMap<NodeId, (u64, u64), FxBuild>) {
    facts.remove(&node);
    for c in doc.children(node) {
        drop_subtree_facts(doc, *c, facts);
    }
}

/// 1-based position of every element child among its element siblings, plus
/// the per-tag counts `:*-of-type` needs. One pass per parent, so a list with
/// thousands of rows does not walk its siblings per row.
fn sibling_positions(doc: &Document, kids: &[NodeId]) -> Vec<SiblingPosition> {
    let mut type_counts: HashMap<&str, usize> = HashMap::new();
    for k in kids {
        *type_counts.entry(doc.tag_name(*k)).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::with_capacity(kids.len());
    for (i, k) in kids.iter().enumerate() {
        let tag = doc.tag_name(*k);
        let c = seen.entry(tag).or_default();
        *c += 1;
        out.push(SiblingPosition {
            index: i + 1,
            count: kids.len(),
            type_index: *c,
            type_count: *type_counts.get(tag).unwrap_or(&0),
        });
    }
    out
}

#[cfg(test)]
mod style_cache_tests {
    use super::*;

    fn cache_tests(css: &str) -> Option<Vec<StructuralTest>> {
        let sel = Selector::parse(css).expect("selector parses");
        veyra_dom::selector::selector_cache_tests(&sel)
    }

    fn engine_for(html: &str, css: &str) -> (Document, StyleEngine) {
        let base = veyra_common::Url::parse("https://example.com/").unwrap();
        let (doc, _) = veyra_html::parse_document(html, base);
        let mut engine = StyleEngine::new();
        engine.media.viewport = Size::new(1000.0, 800.0);
        engine.add_stylesheet(css, &doc.base_url);
        engine.compute(&doc);
        (doc, engine)
    }

    /// The memo outlives a pass, so a restyle after a DOM change must land on
    /// exactly the styles a cold pass over the same DOM produces. Every kind
    /// of change the key is supposed to absorb is made here: a class, another
    /// attribute, a new element that moves every `:nth-child` answer, and a
    /// change inside an unrelated subtree.
    #[test]
    fn warm_restyles_match_a_cold_pass() {
        let html = "<div id=box class=box><ul id=list class=list>\
                    <li id=r1 class=row>a</li><li id=r2 class=row>b</li>\
                    <li class=row>c</li><li class=row>d</li>\
                    <li class=row>e</li></ul>\
                    <p id=note class=note>n</p></div>\
                    <section id=s><span id=tag class=tag>t</span></section>";
        let css = ".box { color: #111 } .row { color: #222; margin: 1px }\
                   .hot { color: #f00; font-weight: 700 }\
                   .list > .row:nth-child(2n) { background-color: #eee }\
                   p.note { color: #333 } .box .tag { color: #444 }\
                   [data-x] { padding: 3px } .wide { letter-spacing: 2px }";
        let (mut doc, mut warm) = engine_for(html, css);
        let pass_hits = warm.stats.style_cache_hits;
        assert!(pass_hits > 0, "the first pass reuses repeated rows");
        let (wrap, list, note) = (
            doc.query_selector(doc.root, "#box").unwrap(),
            doc.query_selector(doc.root, "#list").unwrap(),
            doc.query_selector(doc.root, "#note").unwrap(),
        );
        let r1 = doc.query_selector(doc.root, "#r1").unwrap();
        let r2 = doc.query_selector(doc.root, "#r2").unwrap();
        // A class change, an attribute change, an insertion that shifts every
        // position, and a class change in a different subtree.
        doc.set_attr(r1, "class", "row hot");
        doc.set_attr(r2, "data-x", "1");
        let extra = doc.create_element("li");
        doc.set_attr(extra, "class", "row");
        doc.insert_before(list, extra, Some(r1));
        doc.set_attr(note, "class", "note wide");
        let tag = doc.query_selector(doc.root, "#tag").unwrap();
        doc.set_attr(tag, "class", "tag hot");
        doc.set_text_content(note, "changed text");
        // The same invalidations the engine performs on each mutation record.
        for n in [r1, r2, extra, note, tag] {
            warm.invalidate_keys(&doc, n);
        }
        warm.invalidate_child_keys(&doc, list);
        // Restyle the whole document through the warm memo.
        let before = warm.stats.style_cache_hits;
        warm.restyle_subtree(&doc, wrap);
        let s = doc.query_selector(doc.root, "#s").unwrap();
        warm.restyle_subtree(&doc, s);
        assert!(
            warm.stats.style_cache_hits > before,
            "the restyle hit the memo instead of recomputing everything"
        );
        // The same DOM, styled from scratch.
        let mut cold = StyleEngine::new();
        cold.media.viewport = Size::new(1000.0, 800.0);
        cold.add_stylesheet(css, &doc.base_url);
        cold.compute(&doc);
        let mut checked = 0;
        for n in doc.elements_in_document_order() {
            let a = warm.style(n);
            let b = cold.style(n);
            assert_eq!(
                a, b,
                "<{}> id={:?} differs between the warm restyle and a cold pass",
                doc.tag_name(n),
                doc.attr(n, "id")
            );
            checked += 1;
        }
        assert!(checked >= 10, "the fixture styles every element");
        // The insertion really did move the positional answers.
        assert_ne!(
            cold.style(r1).background_color,
            warm.fallback.background_color,
            "an even row is shaded"
        );
    }

    /// The stored key map must be dropped exactly when a key can change: a
    /// class change makes the element and everything under it miss, and an
    /// untouched sibling keeps its entry.
    #[test]
    fn stored_keys_are_dropped_on_a_change_and_kept_otherwise() {
        let html = "<div id=wrap><p id=a class=t>a</p><p id=b class=t>b</p></div>";
        // A structural test makes position part of the key, which is what a
        // child list change can move.
        let (doc, mut engine) = engine_for(html, ".t { color: #111 } p:nth-child(odd) { padding: 1px }");
        let a = doc.query_selector(doc.root, "#a").unwrap();
        let b = doc.query_selector(doc.root, "#b").unwrap();
        let wrap = doc.query_selector(doc.root, "#wrap").unwrap();
        assert!(engine.node_keys.contains_key(&a), "the pass stored a key");
        assert!(engine.node_keys.contains_key(&b));
        // A class change on `a` drops `a`, not its sibling.
        engine.invalidate_keys(&doc, a);
        assert!(!engine.node_keys.contains_key(&a));
        assert!(engine.node_keys.contains_key(&b));
        // A child list change on `wrap` drops both children.
        engine.invalidate_child_keys(&doc, wrap);
        assert!(!engine.node_keys.contains_key(&b));
        // A sheet change drops everything.
        engine.add_stylesheet(".t { color: #222 }", &doc.base_url);
        assert!(engine.node_keys.is_empty());
    }

    /// A viewport change makes media queries and `vw` units answer differently,
    /// so the memo must not survive it.
    #[test]
    fn viewport_change_drops_the_memo() {
        let html = "<div id=a class=box>x</div>";
        let css = ".box { color: #111 }\n@media (min-width: 700px) { .box { color: #0f0 } }";
        let (doc, mut engine) = engine_for(html, css);
        let a = doc.query_selector(doc.root, "#a").unwrap();
        assert_eq!(engine.style(a).color, Color::rgb(0, 255, 0));
        engine.set_viewport(500.0, 800.0);
        assert_eq!(engine.stats.style_cache_entries, 0, "the viewport cleared it");
        engine.compute(&doc);
        assert_eq!(engine.style(a).color, Color::rgb(17, 17, 17));
    }

    /// A new stylesheet can restyle anything, so it drops the memo too.
    #[test]
    fn adding_a_stylesheet_drops_the_memo() {
        let html = "<div id=a class=box>x</div>";
        let (doc, mut engine) = engine_for(html, ".box { color: #111 }");
        let a = doc.query_selector(doc.root, "#a").unwrap();
        assert_eq!(engine.style(a).color, Color::rgb(17, 17, 17));
        engine.add_stylesheet(".box { color: #00f }", &doc.base_url);
        assert_eq!(engine.stats.style_cache_entries, 0);
        engine.compute(&doc);
        assert_eq!(engine.style(a).color, Color::rgb(0, 0, 255));
    }

    #[test]
    fn static_selectors_are_cacheable() {
        assert!(cache_tests("div.item > span").is_some());
        assert!(cache_tests("[data-x=1] .a").is_some());
        assert!(cache_tests("li:nth-child(2n + 1)").is_some());
        assert!(cache_tests("a:not(.on)").is_some());
        assert!(cache_tests(":root .panel").is_some());
    }

    #[test]
    fn live_state_and_sibling_selectors_are_not_cacheable() {
        for sel in [
            "a:hover",
            "input:checked",
            ".a + .b",
            ".a ~ .b",
            "div:has(> img)",
            "p:empty",
            ":scope .x",
            "a:visited",
            "button:focus-visible",
            "div:nth-child(2) .item",
            "section:not(.a .b) p",
        ] {
            assert!(cache_tests(sel).is_none(), "{sel} must bypass the cache");
        }
    }

    #[test]
    fn structural_tests_are_reported_on_the_subject_only() {
        assert_eq!(cache_tests("li:nth-child(odd)"), Some(vec![StructuralTest::NthChild(2, 1)]));
        assert_eq!(cache_tests("li:first-child"), Some(vec![StructuralTest::FirstChild]));
    }
}

/// Properties an animation must write even when its current value equals the
/// underlying style: later animations replace earlier ones on the same property.
fn declaration_canonical_properties(name: &str) -> Vec<&'static str> {
    match name {
        "background" => vec!["background-color"],
        "border" => vec![
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ],
        "border-color" => vec![
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ],
        "border-width" => vec![
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ],
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let side = &name["border-".len()..];
            let (c, w) = match side {
                "top" => ("border-top-color", "border-top-width"),
                "right" => ("border-right-color", "border-right-width"),
                "bottom" => ("border-bottom-color", "border-bottom-width"),
                _ => ("border-left-color", "border-left-width"),
            };
            vec![c, w]
        }
        "margin" => vec!["margin-top", "margin-right", "margin-bottom", "margin-left"],
        "padding" => vec!["padding-top", "padding-right", "padding-bottom", "padding-left"],
        "inset" => vec!["top", "right", "bottom", "left"],
        "opacity" | "transform" | "color" | "background-color" | "border-radius"
        | "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height"
        | "top" | "right" | "bottom" | "left" | "font-size" | "letter-spacing" => {
            // Static canonical keys; match the lifetime of the input by
            // returning the same &'static str.
            match name {
                "opacity" => vec!["opacity"],
                "transform" => vec!["transform"],
                "color" => vec!["color"],
                "background-color" => vec!["background-color"],
                "border-radius" => vec!["border-radius"],
                "width" => vec!["width"],
                "height" => vec!["height"],
                "min-width" => vec!["min-width"],
                "min-height" => vec!["min-height"],
                "max-width" => vec!["max-width"],
                "max-height" => vec!["max-height"],
                "top" => vec!["top"],
                "right" => vec!["right"],
                "bottom" => vec!["bottom"],
                "left" => vec!["left"],
                "font-size" => vec!["font-size"],
                "letter-spacing" => vec!["letter-spacing"],
                _ => Vec::new(),
            }
        }
        k if k.starts_with("margin-") || k.starts_with("padding-") => {
            match k {
                "margin-top" => vec!["margin-top"],
                "margin-right" => vec!["margin-right"],
                "margin-bottom" => vec!["margin-bottom"],
                "margin-left" => vec!["margin-left"],
                "padding-top" => vec!["padding-top"],
                "padding-right" => vec!["padding-right"],
                "padding-bottom" => vec!["padding-bottom"],
                "padding-left" => vec!["padding-left"],
                _ => Vec::new(),
            }
        }
        k if k.starts_with("border-")
            && (k.ends_with("-color") || k.ends_with("-width")) =>
        {
            match k {
                "border-top-color" => vec!["border-top-color"],
                "border-right-color" => vec!["border-right-color"],
                "border-bottom-color" => vec!["border-bottom-color"],
                "border-left-color" => vec!["border-left-color"],
                "border-top-width" => vec!["border-top-width"],
                "border-right-width" => vec!["border-right-width"],
                "border-bottom-width" => vec!["border-bottom-width"],
                "border-left-width" => vec!["border-left-width"],
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

fn step_property_names(steps: &[crate::parser::KeyframeStep]) -> Vec<String> {
    let mut out = Vec::new();
    for step in steps {
        for d in &step.declarations {
            for p in declaration_canonical_properties(&d.name) {
                out.push(p.to_string());
            }
        }
    }
    out
}

fn animation_affected_properties(
    base: &ComputedStyle,
    frame: &ComputedStyle,
    anim: &ActiveAnimation,
) -> Vec<String> {
    let mut keys = crate::style::changed_transition_properties(base, frame);
    let mut push = |k: &str| keys.push(k.to_string());
    for step in &anim.steps {
        for d in &step.declarations {
            let name = d.name.as_str();
            match name {
                "background" => push("background-color"),
                "border" => {
                    for side in ["top", "right", "bottom", "left"] {
                        push(&format!("border-{side}-color"));
                        push(&format!("border-{side}-width"));
                    }
                }
                "border-color" => {
                    for side in ["top", "right", "bottom", "left"] {
                        push(&format!("border-{side}-color"));
                    }
                }
                "border-width" => {
                    for side in ["top", "right", "bottom", "left"] {
                        push(&format!("border-{side}-width"));
                    }
                }
                "border-top" | "border-right" | "border-bottom" | "border-left" => {
                    let side = &name["border-".len()..];
                    push(&format!("border-{side}-color"));
                    push(&format!("border-{side}-width"));
                }
                "margin" => {
                    for side in ["top", "right", "bottom", "left"] {
                        push(&format!("margin-{side}"));
                    }
                }
                "padding" => {
                    for side in ["top", "right", "bottom", "left"] {
                        push(&format!("padding-{side}"));
                    }
                }
                "inset" => {
                    for side in ["top", "right", "bottom", "left"] {
                        push(side);
                    }
                }
                "opacity" | "transform" | "color" | "background-color" | "border-radius"
                | "width" | "height" | "min-width" | "min-height" | "max-width"
                | "max-height" | "top" | "right" | "bottom" | "left" | "font-size"
                | "letter-spacing" => push(name),
                _ if name.starts_with("margin-") || name.starts_with("padding-") => push(name),
                _ if name.starts_with("border-")
                    && (name.ends_with("-color") || name.ends_with("-width")) =>
                {
                    push(name)
                }
                _ => {}
            }
        }
    }
    keys
}

impl Default for StyleEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Length declarations whose `ch`/`ex` units depend on the element's own font.
/// Reapplying only these is safe: every other property is already final and
/// shorthands such as `background` are not idempotent.
fn uses_font_units(name: &str, value: &str) -> bool {
    let has_unit = value.contains("ch") || value.contains("ex");
    if !has_unit {
        return false;
    }
    matches!(
        name,
        "width"
            | "height"
            | "inline-size"
            | "block-size"
            | "min-width"
            | "min-height"
            | "max-width"
            | "max-height"
            | "min-inline-size"
            | "min-block-size"
            | "max-inline-size"
            | "max-block-size"
            | "margin"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "margin-inline"
            | "margin-block"
            | "margin-inline-start"
            | "margin-inline-end"
            | "margin-block-start"
            | "margin-block-end"
            | "padding"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "padding-inline"
            | "padding-block"
            | "padding-inline-start"
            | "padding-inline-end"
            | "padding-block-start"
            | "padding-block-end"
            | "gap"
            | "row-gap"
            | "column-gap"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "inset"
            | "inset-inline"
            | "inset-block"
            | "flex-basis"
            | "border-radius"
            | "text-indent"
            | "letter-spacing"
            | "word-spacing"
    )
}

/// Size of a query container while the cascade runs, before layout has run.
/// A block-level container fills its parent's content box, which is exact for
/// the full-bleed containers sites actually query (`container-type` on a
/// section, content sized in `cqw`). A declared size wins over the estimate.
fn content_width_of(style: &ComputedStyle, cb: f32) -> f32 {
    let cb = cb.max(0.0);
    let pad = style.padding.to_edges(cb).horizontal() + style.border_edges_width().horizontal();
    let margins = style.margin.left.resolve_or(cb, 0.0) + style.margin.right.resolve_or(cb, 0.0);
    let w = if style.width.is_auto() || style.width.is_intrinsic() {
        (cb - margins - pad).max(0.0)
    } else {
        style.width.resolve(cb).unwrap_or(cb)
    };
    if style.box_sizing == BoxSizing::BorderBox {
        (w - pad).max(0.0)
    } else {
        w
    }
}

fn content_height_of(style: &ComputedStyle, content_w: f32, fallback: f32) -> f32 {
    match style.height {
        Length::Auto => match style.aspect_ratio {
            Some((rw, rh)) if rw > 0.0 => (content_w * rh / rw).max(0.0),
            _ => fallback.max(0.0),
        },
        _ => style.height.resolve(fallback).unwrap_or(fallback),
    }
}

fn rank_key(
    origin: Origin,
    important: bool,
    layer: u32,
    spec: Specificity,
    order: u32,
) -> (u8, u8, u32, u16, u16, u16, u32) {
    if important {
        let origin_rank = match origin {
            Origin::UserAgent => 3,
            Origin::User => 2,
            Origin::Author => 1,
        };
        (1, origin_rank, layer, spec.a, spec.b, spec.c, order)
    } else {
        let origin_rank = match origin {
            Origin::UserAgent => 0,
            Origin::User => 1,
            Origin::Author => 2,
        };
        (0, origin_rank, layer, spec.a, spec.b, spec.c, order)
    }
}

/// Size conditions of an `@container` query against the container's box. A
/// condition this engine cannot evaluate (aspect-ratio, style queries) keeps
/// the block rather than silently dropping its rules.
fn container_conditions_match(conditions: &[MediaCondition], w: f32, h: f32) -> bool {
    conditions.iter().all(|c| match c {
        MediaCondition::MinWidth(v) => w >= *v,
        MediaCondition::MaxWidth(v) => w <= *v,
        MediaCondition::MinHeight(v) => h >= *v,
        MediaCondition::MaxHeight(v) => h <= *v,
        _ => true,
    })
}

/// Cascade-layer ranks for every sheet (`[0]` is the UA sheet).
///
/// Layers are ordered by first appearance, and rules a layer declares directly
/// outrank its own sub-layers: `@layer a { x: 1px; @layer b { x: 2px } }` keeps
/// the 1px. A post-order walk — children first, then the layer itself — turns
/// that tree into a single number that sorts correctly, with unlayered rules
/// handled by the caller as `u32::MAX`.
fn build_layer_ranks(ua: &Stylesheet, author: &[Stylesheet]) -> Vec<Vec<u32>> {
    fn insert(children: &mut Vec<Vec<(String, usize)>>, path: &[String]) {
        let mut cur = 0usize;
        for comp in path {
            cur = match children[cur].iter().position(|(n, _)| n == comp) {
                Some(i) => children[cur][i].1,
                None => {
                    let id = children.len();
                    children.push(Vec::new());
                    children[cur].push((comp.clone(), id));
                    id
                }
            };
        }
    }
    fn walk(
        id: usize,
        prefix: &mut Vec<String>,
        children: &[Vec<(String, usize)>],
        rank_of: &mut HashMap<Vec<String>, u32>,
        next: &mut u32,
    ) {
        for (name, child) in children[id].clone() {
            prefix.push(name);
            walk(child, prefix, children, rank_of, next);
            prefix.pop();
        }
        if !prefix.is_empty() {
            rank_of.insert(prefix.clone(), *next);
            *next += 1;
        }
    }

    let sheets: Vec<&Stylesheet> = std::iter::once(ua).chain(author.iter()).collect();
    let mut children: Vec<Vec<(String, usize)>> = vec![Vec::new()];
    for sheet in &sheets {
        for path in &sheet.layers {
            insert(&mut children, path);
        }
    }
    let mut rank_of: HashMap<Vec<String>, u32> = HashMap::new();
    let mut next = 0u32;
    walk(0, &mut Vec::new(), &children, &mut rank_of, &mut next);
    sheets
        .iter()
        .map(|sheet| {
            sheet
                .layers
                .iter()
                .map(|path| rank_of.get(path).copied().unwrap_or(0))
                .collect()
        })
        .collect()
}

fn apply_declaration(style: &mut ComputedStyle, parent: &ComputedStyle, name: &str, value: &str, ctx: StyleCtx) {
    let lower = value.trim().to_ascii_lowercase();
    if lower == "inherit" {
        style.copy_property_from(parent, name);
        return;
    }
    if lower == "initial" || lower == "revert" || lower == "unset" {
        if is_inherited(name) || lower == "unset" {
            if is_inherited(name) {
                style.copy_property_from(parent, name);
                return;
            }
        }
        let initial = ComputedStyle::initial();
        style.copy_property_from(&initial, name);
        return;
    }
    style.apply(name, value, &ctx);
}

pub fn is_inherited(name: &str) -> bool {
    matches!(
        name,
        "color"
            | "font-family"
            | "font-size"
            | "font-weight"
            | "font-style"
            | "line-height"
            | "letter-spacing"
            | "word-spacing"
            | "text-align"
            | "text-transform"
            | "text-indent"
            | "white-space"
            | "word-break"
            | "overflow-wrap"
            | "direction"
            | "visibility"
            | "cursor"
            | "list-style-type"
            | "list-style-position"
            | "border-collapse"
            | "border-spacing"
            | "text-decoration"
            | "text-decoration-color"
    )
}

/// Substitutes `var(--name, fallback)` references.
pub fn resolve_vars(value: &str, props: &HashMap<String, String>, depth: usize) -> String {
    resolve_vars_checked(value, props, depth).unwrap_or_default()
}

/// `var()` substitution that reports invalidity: `None` when some `var()`
/// names a property that is undefined or guaranteed-invalid (`initial`) and
/// has no fallback. A custom property whose value is invalid this way is
/// itself guaranteed-invalid, so a `var()` reading it takes *its* fallback
/// (CSS Variables §3). The csstools light-dark polyfill depends on exactly
/// that: `--toggle: var(--scheme) #212426` must vanish in light mode so
/// `var(--toggle, #f7f7f8)` picks the light colour.
fn resolve_vars_checked(value: &str, props: &HashMap<String, String>, depth: usize) -> Option<String> {
    resolve_vars_in(value, props, depth, &mut Vec::new())
}

/// `resolving` holds the custom properties whose values are being expanded.
/// A property that depends on itself (`--fm: var(--fm, 1rem)`, which
/// Wikipedia sets on every icon) is a cycle and so guaranteed-invalid: a
/// `var()` that reads it takes its fallback. Expanding it until a depth
/// limit left the raw `var(` text in the value and dropped the declaration.
fn resolve_vars_in(
    value: &str,
    props: &HashMap<String, String>,
    depth: usize,
    resolving: &mut Vec<String>,
) -> Option<String> {
    if !value.contains("var(") {
        return Some(value.to_string());
    }
    if depth > 16 {
        return None;
    }
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if value[i..].starts_with("var(") {
            let start = i + 4;
            let mut level = 1;
            let mut j = start;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                match quote {
                    Some(q) => {
                        if b == q {
                            quote = None;
                        }
                    }
                    None => match b {
                        b'"' | b'\'' => quote = Some(b),
                        b'(' => level += 1,
                        b')' => {
                            level -= 1;
                            if level == 0 {
                                break;
                            }
                        }
                        _ => {}
                    },
                }
                j += 1;
            }
            if level != 0 {
                out.push_str(&value[i..]);
                break;
            }
            let inner = &value[start..j];
            let (name, fallback) = match inner.split_once(',') {
                Some((n, f)) => (n.trim(), Some(f.trim())),
                None => (inner.trim(), None),
            };
            // `--x: initial` is the guaranteed-invalid value, like a property
            // that was never declared; so is one whose own `var()`s fail.
            let own = if resolving.iter().any(|n| n == name) {
                None
            } else {
                props
                    .get(name)
                    .filter(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "initial" | "unset"))
                    .cloned()
                    .and_then(|v| {
                        resolving.push(name.to_string());
                        let r = resolve_vars_in(&v, props, depth + 1, resolving);
                        resolving.pop();
                        r
                    })
            };
            let replacement = match own {
                Some(v) => v,
                None => match fallback {
                    Some(f) => resolve_vars_in(f, props, depth + 1, resolving)?,
                    None => return None,
                },
            };
            out.push_str(&replacement);
            i = j + 1;
        } else {
            let ch = value[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Some(out)
}

fn resolve_content(raw: &str, doc: &Document, node: NodeId) -> String {
    let t = raw.trim();
    // `attr(x)` is resolved once, at style time; strings keep their quotes so
    // `content: "a" "b"` still serializes and shapes as one run
    // (`content_text`/`content_css` in `style.rs`). Trimming every quote here
    // turned that run into `a"` and `content: "ab"` into `ab`.
    if let Some(rest) = t.strip_prefix("attr(") {
        let name = rest.trim_end_matches(')').trim();
        return doc.attr(node, name).unwrap_or("").to_string();
    }
    t.to_string()
}

/// HTML presentational attributes, treated as low-priority author declarations.
fn presentation_hints(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let mut out = Vec::new();
    let tag = doc.tag_name(node);
    let hint = |name: &str, value: String| Declaration {
        name: name.into(),
        value,
        important: false,
    };
    if let Some(bg) = doc.attr(node, "bgcolor") {
        if Color::parse(bg).is_some() {
            out.push(hint("background-color", bg.to_string()));
        }
    }
    if let Some(color) = doc.attr(node, "color") {
        if tag == "font" && Color::parse(color).is_some() {
            out.push(hint("color", color.to_string()));
        }
    }
    if tag == "font" {
        if let Some(face) = doc.attr(node, "face") {
            out.push(hint("font-family", face.to_string()));
        }
        if let Some(size) = doc.attr(node, "size") {
            let px = match size.trim() {
                "1" => 10.0,
                "2" => 13.0,
                "3" => 16.0,
                "4" => 18.0,
                "5" => 24.0,
                "6" => 32.0,
                "7" => 48.0,
                other => other.parse::<f32>().unwrap_or(16.0) * 1.5,
            };
            out.push(hint("font-size", format!("{px}px")));
        }
    }
    if tag == "body" {
        if let Some(text) = doc.attr(node, "text") {
            if Color::parse(text).is_some() {
                out.push(hint("color", text.to_string()));
            }
        }
        if let Some(bg) = doc.attr(node, "background") {
            let url = doc.base_url.resolve(bg);
            if url.is_http() || url.scheme == "data" {
                out.push(hint("background-image", format!("url({})", url)));
            }
        }
    }
    if let Some(dir) = doc.attr(node, "dir") {
        out.push(hint("direction", dir.to_ascii_lowercase()));
    }
    if tag == "hr" {
        if doc.attr(node, "noshade").is_none() {
            if let Some(size) = doc.attr(node, "size") {
                out.push(hint("border-width", format!("{}px", size)));
            }
        }
    }
    if tag == "table" || tag == "td" || tag == "th" {
        if let Some(border) = doc.attr(node, "border") {
            if border != "0" {
                let w = border.parse::<f32>().unwrap_or(1.0).max(1.0);
                out.push(hint("border-width", format!("{w}px")));
                out.push(hint("border-style", "outset".into()));
                out.push(hint("border-color", "gray".into()));
            }
        }
    }
    // HTML's rendering rules give every cell of a `<table border>` a 1px
    // inset border (`table[border] > tr > td`); the W3C CSS 2 property
    // table drew no cell borders at all without it.
    if matches!(tag, "td" | "th") && doc.attr(node, "border").is_none() {
        let mut cur = doc.parent(node);
        while let Some(p) = cur {
            if doc.tag_name(p) == "table" {
                if doc.attr(p, "border").is_some_and(|b| b.trim() != "0") {
                    out.push(hint("border-width", "1px".into()));
                    out.push(hint("border-style", "inset".into()));
                    out.push(hint("border-color", "gray".into()));
                }
                break;
            }
            cur = doc.parent(p);
        }
    }
    if let Some(width) = doc.attr(node, "width") {
        if matches!(tag, "table" | "td" | "th" | "col" | "colgroup") {
            out.push(hint("width", parse_html_dimension(width)));
        }
    }
    if tag == "table" {
        // `cellspacing` is what `border-spacing` replaced; the default 2px of
        // the UA sheet is otherwise kept and every row drifts apart.
        if let Some(spacing) = doc.attr(node, "cellspacing") {
            if let Ok(n) = spacing.trim().parse::<f32>() {
                out.push(hint("border-spacing", format!("{}px", n.max(0.0))));
            }
        }
    }
    if matches!(tag, "td" | "th") {
        // `cellpadding` is inherited from the enclosing table and becomes the
        // cell's own padding, replacing the 1px default.
        let mut cur = doc.parent(node);
        while let Some(p) = cur {
            if doc.tag_name(p) == "table" {
                if let Some(pad) = doc.attr(p, "cellpadding") {
                    if let Ok(n) = pad.trim().parse::<f32>() {
                        out.push(hint("padding", format!("{}px", n.max(0.0))));
                    }
                }
                break;
            }
            cur = doc.parent(p);
        }
    }
    // `valign` on a row, row group or cell; cells inherit it from the row
    // (Paul Graham's `<tr valign=top>` keeps its nav image at the top).
    if matches!(tag, "td" | "th" | "tr" | "tbody" | "thead" | "tfoot") {
        if let Some(valign) = doc.attr(node, "valign") {
            if matches!(valign.to_ascii_lowercase().as_str(), "top" | "middle" | "bottom" | "baseline") {
                out.push(hint("vertical-align", valign.to_ascii_lowercase()));
            }
        }
    }
    if let Some(height) = doc.attr(node, "height") {
        if matches!(tag, "table" | "td" | "th" | "tr") {
            out.push(hint("height", parse_html_dimension(height)));
        }
    }
    // `align`, `hspace` and `vspace` as HTML's rendering section maps them.
    // On images and other embedded content `align=left/right` floats the
    // element (an essay-list bullet on Paul Graham's pages was laid out
    // inline and made every row 2px taller); on a table it floats or centres
    // the table; only block containers get `text-align` from it.
    let embedded = matches!(tag, "img" | "object" | "embed" | "iframe")
        || (tag == "input" && doc.attr(node, "type").is_some_and(|t| t.eq_ignore_ascii_case("image")));
    if let Some(align) = doc.attr(node, "align") {
        let a = align.trim().to_ascii_lowercase();
        if embedded {
            match a.as_str() {
                "left" | "right" => out.push(hint("float", a.clone())),
                "top" => out.push(hint("vertical-align", "top".into())),
                "middle" | "absmiddle" | "abscenter" => out.push(hint("vertical-align", "middle".into())),
                "bottom" | "baseline" => out.push(hint("vertical-align", "baseline".into())),
                "texttop" => out.push(hint("vertical-align", "text-top".into())),
                "absbottom" => out.push(hint("vertical-align", "bottom".into())),
                _ => {}
            }
        } else if tag == "table" {
            match a.as_str() {
                "left" | "right" => out.push(hint("float", a.clone())),
                "center" => {
                    out.push(hint("margin-left", "auto".into()));
                    out.push(hint("margin-right", "auto".into()));
                }
                _ => {}
            }
        } else if matches!(
            tag,
            "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "caption" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th"
        ) && matches!(a.as_str(), "left" | "right" | "center" | "justify")
        {
            out.push(hint("text-align", a.clone()));
        }
    }
    if embedded {
        let px = |v: &str| v.trim().trim_end_matches("px").parse::<f32>().ok().filter(|n| *n >= 0.0);
        if let Some(h) = doc.attr(node, "hspace").and_then(px) {
            out.push(hint("margin-left", format!("{h}px")));
            out.push(hint("margin-right", format!("{h}px")));
        }
        if let Some(v) = doc.attr(node, "vspace").and_then(px) {
            out.push(hint("margin-top", format!("{v}px")));
            out.push(hint("margin-bottom", format!("{v}px")));
        }
    }
    out
}

fn parse_html_dimension(value: &str) -> String {
    let v = value.trim();
    if v.ends_with('%') {
        v.to_string()
    } else if let Ok(n) = v.parse::<f32>() {
        format!("{n}px")
    } else {
        v.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use veyra_common::Url;
    use veyra_html::parse_document;

    fn styled(html: &str, css: &str) -> (Document, StyleEngine) {
        let base = Url::parse("https://example.com/").unwrap();
        let (doc, _) = parse_document(html, base);
        let mut engine = StyleEngine::new();
        engine.media.viewport = Size::new(1000.0, 800.0);
        engine.add_stylesheet(css, &doc.base_url);
        engine.compute(&doc);
        (doc, engine)
    }

    #[test]
    fn color_profiles_drive_contrast_color_and_cmyk_computed_styles() {
        let (doc, engine) = styled(
            "<div id=a class=a></div><div id=b class=b></div>\
             <div id=c class=c></div><div id=d class=d></div>",
            "@color-profile --brand { src: local(--display-p3); rendering-intent: perceptual; }\
             @color-profile --bad { src: url(https://example.com/missing.icc); }\
             @color-profile --device-cmyk { src: local(--srgb); }\
             .a { color: contrast-color(#000); background-color: color(--brand 0.5 0.4 0.3);\
                  border: 1px solid device-cmyk(0.2 0.4 0.6 0.1); }\
             .b { color: red; color: color(--bad 0.5 0.4 0.3); }\
             .c { --bg: #fff; color: contrast-color(var(--bg)); }\
             .d { --c: contrast-color(#767676); color: var(--c); }",
        );
        let by_id = |id: &str| doc.query_selector(doc.root, &format!("#{id}")).unwrap();
        let a = engine.style(by_id("a"));
        assert_eq!(a.color, Color::WHITE);
        assert_eq!(a.background_color, Color::rgb(132, 101, 73));
        assert_eq!(a.border_color[0], Color::rgb(184, 138, 92));
        assert_eq!(engine.style(by_id("b")).color, Color::rgb(255, 0, 0));
        assert_eq!(engine.style(by_id("c")).color, Color::BLACK);
        assert_eq!(engine.style(by_id("d")).color, Color::BLACK);
    }

    #[test]
    fn has_selector_matches_children() {
        let (doc, engine) = styled(
            "<div id=a><span class=child>hi</span></div><div id=b>hi</div>",
            ".child { color: blue } div:has(> .child) { color: red }",
        );
        let a = doc.query_selector(doc.root, "#a").unwrap();
        assert_eq!(engine.style(a).color, Color::rgb(255, 0, 0));
        let b = doc.query_selector(doc.root, "#b").unwrap();
        assert_ne!(engine.style(b).color, Color::rgb(255, 0, 0));
    }

    #[test]
    fn lower_ranked_font_shorthand_keeps_the_winning_font_size() {
        // Primer resets `button { font: inherit }` at 0-0-1; a component rule
        // with two classes must still control the size.
        let (doc, engine) = styled(
            "<div class=menu><button class=btn>x</button></div>",
            "button, input, select, textarea { font: inherit }\
             .menu .btn { font-size: 14px; line-height: 1.5 }",
        );
        let b = doc.query_selector(doc.root, ".btn").unwrap();
        let style = engine.style(b);
        assert_eq!(style.font_size, 14.0);
        assert_eq!(style.line_height, 21.0);
    }

    #[test]
    fn ua_and_author_cascade() {
        let (doc, engine) = styled(
            "<div id=a><p class=x>hi</p></div>",
            "p { color: red } .x { font-size: 20px } #a p { color: blue !important }",
        );
        let p = doc.query_selector(doc.root, "p").unwrap();
        let style = engine.style(p);
        assert_eq!(style.color, Color::rgb(0, 0, 255));
        assert_eq!(style.font_size, 20.0);
        assert_eq!(style.display, Display::Block);
    }

    #[test]
    fn absolutely_positioned_inline_is_blockified() {
        // CSS Display 3 §2.7: an out-of-flow box takes a block-level display.
        // Debian's `position:absolute` download link stayed inline and its
        // line fragments widened the document by 82px.
        let (doc, engine) = styled(
            "<div style='position:relative'><a id=a style='position:absolute'>x</a></div>",
            "#a{display:inline}",
        );
        let a = doc.query_selector(doc.root, "#a").unwrap();
        assert_eq!(engine.style(a).display, Display::Block);
    }

    #[test]
    fn root_custom_properties_inherit() {
        let (doc, engine) = styled(
            "<html><body><div class=RNNXgb>x</div></body></html>",
            ":root{--xhUGwc:#fff} body{background:var(--xhUGwc)} .RNNXgb{background:var(--xhUGwc)}",
        );
        let div = doc.query_selector(doc.root, ".RNNXgb").unwrap();
        assert_eq!(engine.style(div).background_color, Color::rgb(255, 255, 255));
    }

    #[test]
    fn container_queries_use_the_measured_size() {
        let base = Url::parse("https://example.com/").unwrap();
        let (doc, _) = parse_document("<div class=box><p id=x>x</p></div>", base);
        let b = doc.query_selector(doc.root, ".box").unwrap();
        // Layout measures query containers; simulate what it records.
        crate::values::record_container_size(b.0, 500.0, 300.0);
        crate::values::commit_container_sizes();
        let mut engine = StyleEngine::new();
        engine.media.viewport = Size::new(1000.0, 800.0);
        engine.add_stylesheet(
            ".box{container-type:inline-size} #x{color:red} \
             @container (min-width:400px){ #x{color:blue} } \
             @container (min-width:600px){ #x{color:green} }",
            &doc.base_url,
        );
        engine.compute(&doc);
        let x = doc.query_selector(doc.root, "#x").unwrap();
        assert_eq!(engine.style(x).color, Color::rgb(0, 0, 255));
        crate::values::record_container_size(b.0, 0.0, 0.0);
        crate::values::commit_container_sizes();
    }

    #[test]
    fn layer_order_statement_decides_priority() {
        // `@layer base, comp;` puts `comp` above `base`, so a rule written first
        // in `comp` beats a later one in `base`. Source order alone had the
        // second rule win, which is why GitHub's layered Primer sheets cascaded
        // differently in Veyra than in Chromium.
        let (doc, engine) = styled(
            "<p id=x>x</p>",
            "@layer base, comp; @layer comp{ #x{color:blue} } @layer base{ #x{color:red} }",
        );
        let x = doc.query_selector(doc.root, "#x").unwrap();
        assert_eq!(engine.style(x).color, Color::rgb(0, 0, 255));
    }

    #[test]
    fn a_layer_outranks_its_own_sub_layers() {
        let (doc, engine) = styled(
            "<p id=x>x</p>",
            "@layer a { #x{color:red} @layer b { #x{color:green} } }",
        );
        let x = doc.query_selector(doc.root, "#x").unwrap();
        assert_eq!(engine.style(x).color, Color::rgb(255, 0, 0));
    }

    #[test]
    fn unlayered_rules_beat_every_layer() {
        let (doc, engine) = styled(
            "<p id=x>x</p>",
            "@layer a { #x{color:red} } #x{color:blue}",
        );
        let x = doc.query_selector(doc.root, "#x").unwrap();
        assert_eq!(engine.style(x).color, Color::rgb(0, 0, 255));
    }

    #[test]
    fn important_reverses_the_layer_order() {
        // For `!important` the first layer wins and unlayered is the weakest.
        let (doc, engine) = styled(
            "<p id=x>x</p>",
            "@layer a{ #x{color:red !important} } @layer z{ #x{color:blue !important} } \
             #x{color:green !important}",
        );
        let x = doc.query_selector(doc.root, "#x").unwrap();
        assert_eq!(engine.style(x).color, Color::rgb(255, 0, 0));
    }

    #[test]
    fn inline_style_wins() {
        let (doc, engine) = styled("<p style=\"color: green\">x</p>", "p { color: red }");
        let p = doc.query_selector(doc.root, "p").unwrap();
        assert_eq!(engine.style(p).color, Color::rgb(0, 128, 0));
    }

    #[test]
    fn inheritance_and_initial() {
        let (doc, engine) = styled(
            "<div id=d><span id=s>x</span></div>",
            "#d { color: #123456; font-size: 30px; border: 2px solid red } #s { color: inherit }",
        );
        let s = doc.get_element_by_id("s").unwrap();
        let style = engine.style(s);
        assert_eq!(style.color, Color::rgb(0x12, 0x34, 0x56));
        assert_eq!(style.font_size, 30.0);
        assert_eq!(style.border_width.top, Length::ZERO);
        assert_eq!(style.display, Display::Inline);
    }

    #[test]
    fn custom_properties() {
        let (doc, engine) = styled(
            "<div id=d><p id=p>x</p></div>",
            "#d { --brand: #ff0000 } #p { color: var(--brand) }",
        );
        let p = doc.get_element_by_id("p").unwrap();
        assert_eq!(engine.style(p).color, Color::rgb(255, 0, 0));
    }

    #[test]
    fn later_custom_property_override_is_visible_to_every_declaration() {
        // Bootstrap `.container-xxl` + `.bd-gutter`: the padding declaration
        // sits between the two `--bs-gutter-x` declarations in cascade order.
        let (doc, engine) = styled(
            "<div id=d class=\"container gutter\"></div>",
            ".container { --bs-gutter-x: 1.5rem; padding-left: calc(var(--bs-gutter-x) * .5) }\
             .gutter { --bs-gutter-x: 3rem }",
        );
        let d = doc.get_element_by_id("d").unwrap();
        assert_eq!(engine.style(d).padding.left, Length::px(24.0));
    }

    #[test]
    fn media_queries_apply() {
        let (doc, engine) = styled(
            "<p id=p>x</p>",
            "@media (max-width: 500px) { #p { color: red } } @media (min-width: 900px) { #p { color: lime } }",
        );
        let p = doc.get_element_by_id("p").unwrap();
        assert_eq!(engine.style(p).color, Color::rgb(0, 255, 0));
    }

    #[test]
    fn later_stylesheet_overrides_earlier() {
        let base = Url::parse("https://example.com/").unwrap();
        let (doc, _) = parse_document("<span id=s class=icon>x</span>", base.clone());
        let mut engine = StyleEngine::new();
        engine.media.viewport = Size::new(1000.0, 800.0);
        engine.add_stylesheet("@media all and (min-width: 600px) { .icon { display: block } }", &base);
        engine.add_stylesheet(".icon { display: none }", &base);
        engine.compute(&doc);
        let s = doc.get_element_by_id("s").unwrap();
        assert_eq!(engine.style(s).display, Display::None);
    }

    #[test]
    fn pseudo_elements() {
        let (doc, engine) = styled("<div id=d class=x></div>", ".x::before { content: 'hello'; color: red }");
        let d = doc.get_element_by_id("d").unwrap();
        let before = engine.pseudo_style(d, PseudoElement::Before).unwrap();
        // The raw value keeps its quotes; the text it renders drops them.
        assert_eq!(before.content.as_deref(), Some("'hello'"));
        assert_eq!(
            before.content.as_deref().and_then(crate::style::content_text).as_deref(),
            Some("hello")
        );
        assert_eq!(before.color, Color::rgb(255, 0, 0));
    }

    #[test]
    fn hidden_attribute() {
        let (doc, engine) = styled("<p id=p hidden>x</p>", "");
        let p = doc.get_element_by_id("p").unwrap();
        assert_eq!(engine.style(p).display, Display::None);
    }

    #[test]
    fn vars_with_fallback() {
        let mut props = HashMap::new();
        props.insert("--a".to_string(), "var(--b, 3px)".to_string());
        assert_eq!(resolve_vars("var(--a, 1px)", &props, 0), "3px");
        assert_eq!(resolve_vars("var(--nope, 1px)", &props, 0), "1px");
    }
}

fn parse_slotted(pseudo: &str) -> Option<&str> {
    let inner = pseudo.strip_prefix("slotted(")?.strip_suffix(')')?;
    if inner.trim().is_empty() {
        None
    } else {
        Some(inner.trim())
    }
}

fn parse_part(pseudo: &str) -> Option<&str> {
    let inner = pseudo.strip_prefix("part(")?.strip_suffix(')')?;
    let name = inner.trim();
    if name.is_empty() || name.contains(|c: char| c.is_ascii_whitespace()) {
        None
    } else {
        Some(name)
    }
}

fn has_part(doc: &Document, node: NodeId, name: &str) -> bool {
    doc.attr(node, "part")
        .map(|v| v.split_ascii_whitespace().any(|p| p == name))
        .unwrap_or(false)
}

fn selector_has_host(sel: &Selector) -> bool {
    sel.compounds.iter().any(|compound| {
        compound.simples.iter().any(|simple| {
            matches!(simple, SimpleSelector::PseudoClass(p) if matches!(**p, veyra_dom::selector::PseudoClass::Host(_)))
        })
    })
}

#[cfg(test)]
mod var_tests {
    use super::*;

    #[test]
    fn empty_and_initial_custom_properties() {
        // The csstools light-dark polyfill: `--on: ;` switches a branch on,
        // `--on: initial` switches it off so `var()` takes its fallback.
        let mut props = HashMap::new();
        props.insert("--on".to_string(), String::new());
        props.insert("--off".to_string(), "initial".to_string());
        assert_eq!(resolve_vars("var(--on) #212426", &props, 0).trim(), "#212426");
        assert_eq!(resolve_vars("var(--off, red)", &props, 0), "red");
        // An invalid custom property makes the outer var() take its fallback.
        props.insert("--toggle".to_string(), "var(--off) #212426".to_string());
        assert_eq!(resolve_vars("var(--toggle, #f7f7f8)", &props, 0), "#f7f7f8");
        props.insert("--toggle-on".to_string(), "var(--on) #212426".to_string());
        assert_eq!(resolve_vars("var(--toggle-on, #f7f7f8)", &props, 0).trim(), "#212426");
        let decls = crate::parser::parse_declarations("--on: ; color: ;");
        assert_eq!(decls.len(), 1);
        assert_eq!(decls[0].name, "--on");
    }
}

/// Adds the attribute names tested by `[name…]` in a selector list.
fn collect_selector_attrs(selector: &str, out: &mut std::collections::HashSet<String>) {
    let bytes = selector.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let start = i;
            while i < bytes.len() && !matches!(bytes[i], b'=' | b']' | b'~' | b'^' | b'$' | b'*' | b'!') && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut name = selector[start..i].to_ascii_lowercase();
            // `[ns|attr]` and `[*|attr]` test the local name.
            if let Some((_, local)) = name.rsplit_once('|') {
                name = local.to_string();
            }
            if !name.is_empty() {
                out.insert(name);
            }
        } else {
            i += 1;
        }
    }
}

/// Adds the attribute names read by `attr(name …)` in a declaration value.
fn collect_attr_functions(value: &str, out: &mut std::collections::HashSet<String>) {
    let lower = value.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("attr(") {
        rest = &rest[pos + 5..];
        let name: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ':')
            .collect();
        if !name.is_empty() {
            out.insert(name);
        }
    }
}
