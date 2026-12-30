//! Veyra's layout engine: block and inline flow, text line breaking, flexbox,
//! grid, tables, floats, absolute/fixed positioning and list markers.
//!
//! Layout works in CSS pixels and produces absolute rectangles, a tree of
//! boxes for backgrounds/borders/clipping, and flat lists of text fragments
//! and image placements for painting and hit-testing.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use veyra_common::{Edges, Point, Rect, Size, Url};
use veyra_css::style::{
    FontStyle, GridAutoFlow, ListStylePosition, OverflowWrap, TableLayout, TextDecoration,
    TextTransform, VerticalAlign, WordBreak,
};
use veyra_css::values::*;
use veyra_css::{ComputedStyle, PseudoElement, StyleCtx, StyleEngine};
use veyra_dom::{Document, NodeId, NodeMap, NodeSet, NodeType};

use crate::font::{FontMetrics, FontSpec, ImageInfo, TextMeasure};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutKind {
    Block,
    Inline,
    Text,
    Replaced,
    Marker,
    Form,
    Flex,
    Grid,
    Table,
    TableRow,
    TableCell,
    TableCaption,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormControlKind {
    TextInput,
    PasswordInput,
    Button,
    Submit,
    Checkbox,
    Radio,
    Select,
    Textarea,
    Range,
    File,
    /// `<input type=date>`/`datetime-local`/`month`/`week`.
    Date,
    Time,
    Color,
    /// `<select multiple>` or `<select size>` above 1: a list box.
    Listbox,
    Other,
}

#[derive(Debug, Clone)]
pub struct FormInfo {
    pub kind: FormControlKind,
    /// `rows` of a textarea (2 when absent).
    pub rows: u32,
    pub value: String,
    pub checked: bool,
    pub placeholder: String,
    pub disabled: bool,
    pub options: Vec<String>,
    /// Which `options` are selected (list boxes).
    pub selected: Vec<bool>,
    /// Visible rows of a list box.
    pub size: u32,
}

/// Inline `<svg>` subtree carried to paint so it can be rasterised at the
/// element's real content size and in the element's `currentColor`.
/// Presentation attributes a stylesheet (or inline `style`) set on one SVG
/// element, already resolved to attribute values. The rasteriser parses the
/// SVG markup on its own, so these declarations are handed with the fragment
/// and folded into its attributes in pre-order before painting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct SvgStyleOverride {
    pub attrs: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct InlineSvg {
    pub markup: Rc<str>,
    pub view_box: Option<(f32, f32)>,
    pub styles: Vec<SvgStyleOverride>,
}

/// CSS properties the SVG rasteriser understands as presentation attributes.
/// `winning_declarations` resolves the cascade for these names even though
/// `ComputedStyle` does not store SVG paint properties.
pub const SVG_STYLE_PROPERTIES: &[&str] = &[
    "d",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "opacity",
    "display",
    "visibility",
    "overflow",
    "clip-path",
    "clip-rule",
    "mask",
    "filter",
    "marker",
    "marker-start",
    "marker-mid",
    "marker-end",
    "font-size",
    "font-family",
    "font-weight",
    "font-style",
    "letter-spacing",
    "text-anchor",
    "stop-color",
    "stop-opacity",
    "image-rendering",
    "x",
    "y",
    "width",
    "height",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "x1",
    "y1",
    "x2",
    "y2",
];

fn svg_css_length_text(length: &Length, is_svg: bool) -> Option<String> {
    match length {
        Length::Px(v) => Some(format!("{v}px")),
        Length::Percent(p) => Some(format!("{p}%")),
        Length::Calc { px, pct } if *pct == 0.0 => Some(format!("{px}px")),
        Length::Auto if is_svg => Some("100%".into()),
        _ => None,
    }
}

fn svg_css_wide_keyword(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    )
}

/// Converts a CSS `d` declaration (`none` or `path("...")`) into the raw path
/// data the SVG attribute parser reads. Simple CSS string escapes are decoded;
/// hex escapes are left unsupported so the markup attribute stays in charge.
fn svg_css_d_value(value: &str) -> Option<String> {
    let t = value.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    if !t.to_ascii_lowercase().starts_with("path(") || !t.ends_with(')') {
        return None;
    }
    let inner = t[5..t.len() - 1].trim();
    let quote = inner.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    if inner.len() < 2 || !inner.ends_with(quote) {
        return None;
    }
    let body = &inner[1..inner.len() - 1];
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\n') => {}
                Some('\r') => {
                    if chars.clone().next() == Some('\n') {
                        chars.next();
                    }
                }
                Some(n) => out.push(n),
                None => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn collect_svg_style_overrides(
    doc: &Document,
    styles: &StyleEngine,
    node: NodeId,
    root_size: Option<(f32, f32)>,
    out: &mut Vec<SvgStyleOverride>,
) {
    let tag = doc.tag_name(node);
    let outer_root = root_size.is_some();
    let mut attrs: Vec<(String, String)> = Vec::new();
    let wins = styles.winning_declarations(doc, node, SVG_STYLE_PROPERTIES);
    if !wins.is_empty() {
        let st = styles.style(node);
        for d in wins {
            let prop = d.property.to_ascii_lowercase();
            // Box painting already applies opacity and mask-image to the
            // root `<svg>` box; the rasteriser must not apply them twice.
            if outer_root && matches!(prop.as_str(), "opacity" | "mask") {
                continue;
            }
            if outer_root && matches!(prop.as_str(), "width" | "height") {
                continue;
            }
            // Chromium ignores CSS geometry properties on nested `<svg>`
            // elements (their x/y/width/height stay presentation attributes),
            // while they do apply to shapes such as `<rect>`.
            if tag == "svg"
                && matches!(
                    prop.as_str(),
                    "x" | "y" | "width" | "height" | "cx" | "cy" | "r" | "rx" | "ry"
                        | "x1" | "y1" | "x2" | "y2"
                )
            {
                continue;
            }
            if matches!(prop.as_str(), "width" | "height") {
                let length = if prop == "width" { &st.width } else { &st.height };
                if let Some(v) = svg_css_length_text(length, tag == "svg") {
                    attrs.push((prop, v));
                }
                continue;
            }
            let value = veyra_css::cascade::resolve_vars(&d.value, &st.custom_properties, 0);
            let value = value.trim().to_string();
            // Values the SVG attribute parser cannot evaluate are left out so
            // the markup presentation attribute stays in charge.
            let complex = [
                "var(",
                "calc(",
                "min(",
                "max(",
                "clamp(",
                "env(",
                "color-mix(",
                "light-dark(",
            ];
            if value.is_empty()
                || complex.iter().any(|f| value.contains(f))
                || svg_css_wide_keyword(&value)
            {
                continue;
            }
            if prop == "d" {
                if let Some(path) = svg_css_d_value(&value) {
                    attrs.push((prop, path));
                }
                continue;
            }
            attrs.push((prop, value));
        }
    }
    if let Some((w, h)) = root_size {
        attrs.retain(|(name, _)| name != "width" && name != "height");
        if w > 0.0 {
            attrs.push(("width".into(), format!("{w}px")));
        }
        if h > 0.0 {
            attrs.push(("height".into(), format!("{h}px")));
        }
    }
    out.push(SvgStyleOverride { attrs });
    for &child in doc.children(node) {
        if doc.is_element(child) {
            collect_svg_style_overrides(doc, styles, child, None, out);
        }
    }
}

/// Computed stylesheet overrides for an SVG subtree, one entry per element in
/// document pre-order. `root_size` is the root `<svg>`'s laid-out CSS box so
/// its viewport is the final box size (used as the fallback when there is no
/// `viewBox`); pass `None` for an injected `<symbol>` fragment.
pub fn svg_subtree_overrides(
    doc: &Document,
    styles: &StyleEngine,
    root: NodeId,
    root_size: Option<(f32, f32)>,
) -> Vec<SvgStyleOverride> {
    let mut out = Vec::new();
    collect_svg_style_overrides(doc, styles, root, root_size, &mut out);
    out
}

/// One used border between two collapsed table cells (or the table's outer
/// edge), already resolved by width, style and colour. Its rect is the visible
/// strip centered on the grid line, so geometry and paint share one model.
#[derive(Debug, Clone, Copy)]
pub struct CollapsedEdge {
    pub rect: Rect,
    pub width: f32,
    pub color: veyra_common::Color,
    pub style: BorderStyle,
    pub horizontal: bool,
}

/// Used track sizes of a laid-out grid container, in CSS pixels. Kept on the
/// container box so `getComputedStyle().gridTemplateColumns/Rows` can report
/// the resolved track list Chromium returns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridTracks {
    pub columns: Vec<f32>,
    pub rows: Vec<f32>,
}

/// Counters that prove mirror entries and text runs are shared instead of
/// copied. A copy is counted only when a still-shared `Rc` is mutated and has
/// to be cloned; fresh layout does not count as a mirror copy.
thread_local! {
    static MIRROR_BOX_COPIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static MIRROR_TEXT_COPIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // A fresh direct child saves its computed style in the new layout box.
    // Sharing an existing box also shares its saved style.
    static STYLE_SNAPSHOTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static STYLE_COMPARISONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // Block-patch work counters: fragments grouped per patch, path map edits,
    // text splice scans and which map finishing path ran after the swap.
    static PATCH_GROUP_FRAGMENTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_GROUP_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_GROUP_VECS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_GROUP_SKIPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_FALLBACK_RELAYOUTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_PATH_REMOVES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_PATH_INSERTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_TEXT_SCANNED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_TEXT_SPLICED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_FULL_FINISHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_INCREMENTAL_FINISHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PROFILE_FRAGMENT_GROUP_NS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // Layout-subphase ns for the current flush. Indices follow LAYOUT_SUB_NAMES.
    static PROFILE_LAYOUT_SUB_NS: std::cell::Cell<[u64; 18]> = const { std::cell::Cell::new([0; 18]) };
    /// First-load sub-phases: 0 box-tree layout, 1 box-path cache, 2 full finish.
    static PROFILE_FULL_DOC_SUB_NS: std::cell::Cell<[u64; 5]> = const { std::cell::Cell::new([0; 5]) };
    static PROFILE_FULL_DOC_SUB_ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PROFILE_IN_FULL_DOC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    // Nonzero while a caller already accounts for the nested finish_tree time.
    static PROFILE_FINISH_TREE_SUPPRESS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static PATCH_TEXT_SHIFT_SCANS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_TEXT_SHIFT_SKIPPED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATCH_TEXT_SHIFT_FRAGMENTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // Hash lookups in finish_tree that the merged text/ink pass no longer does.
    static FINISH_TREE_LOOKUPS_SAVED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // Hash lookups removed from the incremental and table-append text/ink maps.
    static FINISH_TREE_TEXT_LOOKUPS_SAVED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // finish_tree full-walk own-map entries now written straight to boxes.
    static FINISH_TREE_OWN_MAP_INSERTS_REMOVED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // Incremental finish_tree: duplicate node removals and separate precheck visits removed.
    static FINISH_TREE_REMOVE_DUP_SKIPPED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static FINISH_TREE_INC_PRECHECK_NODES_REMOVED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // Incremental finish_tree changed-mark loop passes folded into existing loops.
    static FINISH_TREE_CHANGED_MARK_PASSES_REMOVED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };

    // Incremental finish_tree reused nodes that skip remove + reinsert.
    static FINISH_TREE_REMOVE_REUSED_NODES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // finish_tree full/incremental sub-phase ns for the current flush.
    static PROFILE_FT_SUB_NS: std::cell::Cell<[u64; 14]> = const { std::cell::Cell::new([0; 14]) };
}

pub fn reset_mirror_copy_counters() {
    MIRROR_BOX_COPIES.with(|c| c.set(0));
    MIRROR_TEXT_COPIES.with(|c| c.set(0));
    STYLE_SNAPSHOTS.with(|c| c.set(0));
    STYLE_COMPARISONS.with(|c| c.set(0));
    PATCH_GROUP_FRAGMENTS.with(|c| c.set(0));
    PATCH_GROUP_CALLS.with(|c| c.set(0));
    PATCH_GROUP_VECS.with(|c| c.set(0));
    PATCH_GROUP_SKIPS.with(|c| c.set(0));
    PATCH_FALLBACK_RELAYOUTS.with(|c| c.set(0));
    PATCH_PATH_REMOVES.with(|c| c.set(0));
    PATCH_PATH_INSERTS.with(|c| c.set(0));
    PATCH_TEXT_SCANNED.with(|c| c.set(0));
    PATCH_TEXT_SPLICED.with(|c| c.set(0));
    PATCH_FULL_FINISHES.with(|c| c.set(0));
    PATCH_INCREMENTAL_FINISHES.with(|c| c.set(0));
    PATCH_TEXT_SHIFT_SCANS.with(|c| c.set(0));
    PATCH_TEXT_SHIFT_SKIPPED.with(|c| c.set(0));
    PATCH_TEXT_SHIFT_FRAGMENTS.with(|c| c.set(0));
    FINISH_TREE_LOOKUPS_SAVED.with(|c| c.set(0));
    FINISH_TREE_TEXT_LOOKUPS_SAVED.with(|c| c.set(0));
    FINISH_TREE_OWN_MAP_INSERTS_REMOVED.with(|c| c.set(0));
    FINISH_TREE_REMOVE_DUP_SKIPPED.with(|c| c.set(0));
    FINISH_TREE_INC_PRECHECK_NODES_REMOVED.with(|c| c.set(0));
    FINISH_TREE_CHANGED_MARK_PASSES_REMOVED.with(|c| c.set(0));
    FINISH_TREE_REMOVE_REUSED_NODES.with(|c| c.set(0));
}

pub fn patch_group_fragment_count() -> u64 {
    PATCH_GROUP_FRAGMENTS.with(|c| c.get())
}

pub fn patch_group_call_count() -> u64 {
    PATCH_GROUP_CALLS.with(|c| c.get())
}

pub fn patch_group_vec_count() -> u64 {
    PATCH_GROUP_VECS.with(|c| c.get())
}

pub fn patch_group_skip_count() -> u64 {
    PATCH_GROUP_SKIPS.with(|c| c.get())
}

pub fn patch_fallback_relayout_count() -> u64 {
    PATCH_FALLBACK_RELAYOUTS.with(|c| c.get())
}

pub fn patch_text_shift_scan_count() -> u64 {
    PATCH_TEXT_SHIFT_SCANS.with(|c| c.get())
}

pub fn patch_text_shift_skip_count() -> u64 {
    PATCH_TEXT_SHIFT_SKIPPED.with(|c| c.get())
}

pub fn patch_text_shift_fragment_count() -> u64 {
    PATCH_TEXT_SHIFT_FRAGMENTS.with(|c| c.get())
}

pub fn finish_tree_lookup_save_count() -> u64 {
    FINISH_TREE_LOOKUPS_SAVED.with(|c| c.get())
}

pub fn finish_tree_text_lookup_save_count() -> u64 {
    FINISH_TREE_TEXT_LOOKUPS_SAVED.with(|c| c.get())
}

pub fn finish_tree_own_map_insert_removed_count() -> u64 {
    FINISH_TREE_OWN_MAP_INSERTS_REMOVED.with(|c| c.get())
}

pub fn finish_tree_remove_dup_skipped_count() -> u64 {
    FINISH_TREE_REMOVE_DUP_SKIPPED.with(|c| c.get())
}

pub fn finish_tree_inc_precheck_nodes_removed_count() -> u64 {
    FINISH_TREE_INC_PRECHECK_NODES_REMOVED.with(|c| c.get())
}

pub fn finish_tree_changed_mark_passes_removed_count() -> u64 {
    FINISH_TREE_CHANGED_MARK_PASSES_REMOVED.with(|c| c.get())
}

pub fn finish_tree_remove_reused_nodes_count() -> u64 {
    FINISH_TREE_REMOVE_REUSED_NODES.with(|c| c.get())
}

/// Fragment grouping walk time accumulated for the current flush; only
/// updated while `VEYRA_PROFILE_FLUSH=1` is on.
pub fn reset_profile_fragment_group_ns() {
    PROFILE_FRAGMENT_GROUP_NS.with(|c| c.set(0));
    PROFILE_LAYOUT_SUB_NS.with(|c| c.set([0; 18]));
    PROFILE_FT_SUB_NS.with(|c| c.set([0; 14]));
    PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.set(0));
}

pub fn profile_fragment_group_ns() -> u64 {
    PROFILE_FRAGMENT_GROUP_NS.with(|c| c.get())
}

fn add_layout_sub(index: usize, ns: u64) {
    PROFILE_LAYOUT_SUB_NS.with(|c| {
        let mut a = c.get();
        a[index] = a[index].saturating_add(ns);
        c.set(a);
    });
}

pub fn profile_layout_subphases() -> [u64; 18] {
    PROFILE_LAYOUT_SUB_NS.with(|c| c.get())
}

pub fn profile_full_doc_subphases() -> [u64; 5] {
    PROFILE_FULL_DOC_SUB_NS.with(|c| c.get())
}

pub fn reset_full_doc_subphases() {
    PROFILE_FULL_DOC_SUB_NS.with(|c| c.set([0; 5]));
    PROFILE_FULL_DOC_SUB_ON.with(|c| c.set(true));
}

/// Times each layout_element call during the first-load pass: total box-tree
/// time and the part spent in nested layout_element calls (children).
struct FullLayoutGuard {
    start: Option<Instant>,
    depth: u32,
}

impl FullLayoutGuard {
    fn new(depth: u32) -> Self {
        let start = PROFILE_IN_FULL_DOC
            .with(|c| c.get())
            .then(Instant::now);
        Self { start, depth }
    }
}

impl Drop for FullLayoutGuard {
    fn drop(&mut self) {
        if let Some(t) = self.start {
            let ns = t.elapsed().as_nanos() as u64;
            PROFILE_FULL_DOC_SUB_NS.with(|c| {
                let mut a = c.get();
                a[0] = a[0].saturating_add(ns);
                if self.depth > 0 {
                    a[4] = a[4].saturating_add(ns);
                }
                c.set(a);
            });
        }
    }
}

fn profile_finish_sub_on() -> bool {
    profile_on() && PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.get()) == 0
}

fn add_ft_sub(index: usize, ns: u64) {
    if PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.get()) == 0 {
        PROFILE_FT_SUB_NS.with(|c| {
            let mut a = c.get();
            a[index] = a[index].saturating_add(ns);
            c.set(a);
        });
    }
}

pub fn profile_finish_tree_subphases() -> [u64; 14] {
    PROFILE_FT_SUB_NS.with(|c| c.get())
}

struct FtSubGuard {
    start: Option<Instant>,
    index: usize,
}

impl FtSubGuard {
    fn new(prof: bool, index: usize) -> Self {
        Self {
            start: prof.then(Instant::now),
            index,
        }
    }
}

impl Drop for FtSubGuard {
    fn drop(&mut self) {
        if let Some(t) = self.start.take() {
            add_ft_sub(self.index, t.elapsed().as_nanos() as u64);
        }
    }
}

/// Times one layout sub-phase. `finish` credits the completed target; an early
/// return credits the rejected-checks target instead, so declined patches are
/// not left in the residual.
struct LayoutSubGuard {
    start: Option<Instant>,
    target: usize,
    rejected: usize,
}

impl LayoutSubGuard {
    fn new(prof: bool, target: usize, rejected: usize) -> Self {
        Self {
            start: prof.then(Instant::now),
            target,
            rejected,
        }
    }

    fn finish(mut self) {
        if let Some(t) = self.start.take() {
            add_layout_sub(self.target, t.elapsed().as_nanos() as u64);
        }
    }
}

impl Drop for LayoutSubGuard {
    fn drop(&mut self) {
        if let Some(t) = self.start.take() {
            add_layout_sub(self.rejected, t.elapsed().as_nanos() as u64);
        }
    }
}

pub fn patch_path_remove_count() -> u64 {
    PATCH_PATH_REMOVES.with(|c| c.get())
}

pub fn patch_path_insert_count() -> u64 {
    PATCH_PATH_INSERTS.with(|c| c.get())
}

pub fn patch_text_scanned_count() -> u64 {
    PATCH_TEXT_SCANNED.with(|c| c.get())
}

pub fn patch_text_spliced_count() -> u64 {
    PATCH_TEXT_SPLICED.with(|c| c.get())
}

pub fn patch_full_finish_count() -> u64 {
    PATCH_FULL_FINISHES.with(|c| c.get())
}

pub fn patch_incremental_finish_count() -> u64 {
    PATCH_INCREMENTAL_FINISHES.with(|c| c.get())
}

pub fn mirror_box_copy_count() -> u64 {
    MIRROR_BOX_COPIES.with(|c| c.get())
}

pub fn mirror_text_copy_count() -> u64 {
    MIRROR_TEXT_COPIES.with(|c| c.get())
}

/// Direct child styles saved by block patches, excluding reused boxes.
pub fn style_snapshot_count() -> u64 {
    STYLE_SNAPSHOTS.with(|c| c.get())
}

/// Full computed-style comparisons made when checking child reuse.
pub fn style_comparison_count() -> u64 {
    STYLE_COMPARISONS.with(|c| c.get())
}

pub fn make_text_mut(t: &mut Rc<TextFragment>) -> &mut TextFragment {
    if Rc::strong_count(t) > 1 {
        MIRROR_TEXT_COPIES.with(|c| c.set(c.get() + 1));
    }
    Rc::make_mut(t)
}

/// Copy-on-write child box handle. A reused child is shared with the old
/// mirror by cloning the `Rc`; only a mutation of a still-shared box makes a
/// private copy. Fresh layout children are unique from the start.
pub struct ChildBox(Rc<LayoutBox>);

impl Clone for ChildBox {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl std::fmt::Debug for ChildBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&*self.0, f)
    }
}

impl ChildBox {
    pub fn new(b: LayoutBox) -> Self {
        Self(Rc::new(b))
    }
    pub fn make_owned(&mut self) -> &mut LayoutBox {
        if Rc::strong_count(&self.0) > 1 {
            MIRROR_BOX_COPIES.with(|c| c.set(c.get() + 1));
        }
        Rc::make_mut(&mut self.0)
    }
}

impl std::ops::Deref for ChildBox {
    type Target = LayoutBox;
    fn deref(&self) -> &LayoutBox {
        &self.0
    }
}

impl std::ops::DerefMut for ChildBox {
    fn deref_mut(&mut self) -> &mut LayoutBox {
        self.make_owned()
    }
}

impl From<LayoutBox> for ChildBox {
    fn from(b: LayoutBox) -> Self {
        ChildBox::new(b)
    }
}

#[derive(Debug, Clone)]
pub struct LayoutBox {
    pub node: Option<NodeId>,
    pub pseudo: Option<PseudoElement>,
    pub tag: String,
    pub style: Rc<ComputedStyle>,
    pub kind: LayoutKind,
    pub rect: Rect,
    /// Conservative page-coordinate ink reach of this box and its painted
    /// descendants. Paint uses it to drop a whole subtree that misses the
    /// clip; `finish_tree` fills it after layout.
    pub paint_bounds: Rect,
    pub content: Rect,
    pub border: Edges,
    pub padding: Edges,
    pub margin: Edges,
    pub children: Vec<ChildBox>,
    /// Collapsed table edges, painted once by the table after its cell
    /// backgrounds. Empty for every other box.
    pub collapsed_edges: Vec<CollapsedEdge>,
    /// False on cells in a collapsed table: the table paints their borders.
    pub paint_border: bool,
    pub clip: bool,
    pub form: Option<FormInfo>,
    pub image: Option<Url>,
    pub svg: Option<InlineSvg>,
    pub scroll_size: Size,
    /// Collapsed margin of in-flow children that escapes this box's top edge
    /// (CSS 2.1 8.3.1). The parent flow folds it into its own margin strut.
    pub collapsed_top: f32,
    /// Collapsed trailing margin that escapes the bottom edge of an
    /// auto-height box without bottom padding or border.
    pub collapsed_bottom: f32,
    /// For an out-of-flow box: the containing block it was positioned
    /// against. Its overflow only extends the scrollable area of that box and
    /// its ancestors, not of every box it happens to be a child of.
    pub abs_cb: Option<Rect>,
    pub grid_tracks: Option<GridTracks>,
}

impl LayoutBox {
    /// Clone every field except the child subtree. The block child patch
    /// replaces `children` with a new vector, so cloning the old children
    /// first only to drop them doubled the per-flush mirror copy.
    fn shallow_clone(&self) -> LayoutBox {
        LayoutBox {
            node: self.node,
            pseudo: self.pseudo,
            tag: self.tag.clone(),
            style: self.style.clone(),
            kind: self.kind,
            rect: self.rect,
            paint_bounds: self.paint_bounds,
            content: self.content,
            border: self.border,
            padding: self.padding,
            margin: self.margin,
            children: Vec::new(),
            collapsed_edges: self.collapsed_edges.clone(),
            paint_border: self.paint_border,
            clip: self.clip,
            form: self.form.clone(),
            image: self.image.clone(),
            svg: self.svg.clone(),
            scroll_size: self.scroll_size,
            collapsed_top: self.collapsed_top,
            collapsed_bottom: self.collapsed_bottom,
            abs_cb: self.abs_cb,
            grid_tracks: self.grid_tracks.clone(),
        }
    }
    pub fn margin_box_height(&self) -> f32 {
        self.rect.h + self.margin.top + self.margin.bottom
    }
    pub fn margin_box_width(&self) -> f32 {
        self.rect.w + self.margin.left + self.margin.right
    }
    pub fn border_box(&self) -> Rect {
        self.rect
    }
    pub fn background_rect(&self) -> Rect {
        self.rect
    }
    pub fn padding_box(&self) -> Rect {
        self.rect.inset(&self.border)
    }
}

/// Vector list marker shapes (Chromium's `disclosure-closed` / `disclosure-open`
/// counter symbols). Painted as triangles by the painter, not as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerShape {
    DisclosureClosed,
    DisclosureOpen,
}

#[derive(Debug, Clone)]
pub struct TextFragment {
    pub text: String,
    pub rect: Rect,
    pub baseline: f32,
    pub font: FontSpec,
    pub color: veyra_common::Color,
    pub decoration: TextDecoration,
    pub decoration_color: Option<veyra_common::Color>,
    pub node: Option<NodeId>,
    /// Nearest element that owns this text, used by paint for ordering.
    pub owner: Option<NodeId>,
    pub opacity: f32,
    pub is_marker: bool,
    /// Set for disclosure markers; `text` is empty and paint draws the triangle.
    pub marker_shape: Option<MarkerShape>,
    /// The run is drawn right to left, so paint starts it at the fragment's
    /// right edge instead of its left one.
    pub rtl: bool,
    /// Width of the collapsed space before this word that its text
    /// decoration also covers: an underline runs across the spaces of one
    /// text node instead of stopping at every word.
    pub deco_lead: f32,
}

#[derive(Debug, Clone)]
pub struct ImagePlacement {
    pub node: NodeId,
    pub url: Url,
    pub rect: Rect,
    pub border_radius: f32,
}

/// Geometry a script can read off an element: the union of the border boxes
/// that share its DOM node, the borders it draws (which `clientWidth` and
/// `clientHeight` exclude) and how far its content reaches past its padding
/// box (Chromium's `scrollWidth`/`scrollHeight`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ElementMetrics {
    pub border_box: Rect,
    pub border: Edges,
    pub scroll: Size,
}

/// One text/hidden splice applied by `relayout_subtree`. A paint snapshot
/// tied to this tree applies these in order instead of rescanning every
/// fragment and box, and falls back to a full rebuild when the tree identity
/// or splice validation does not match.
#[derive(Clone, Debug, Default)]
pub struct PaintTextEdit {
    pub at: usize,
    pub removed_owners: Vec<Option<NodeId>>,
    pub inserted_owners: Vec<Option<NodeId>>,
    pub hidden_removed: Vec<NodeId>,
    pub hidden_added: Vec<NodeId>,
}

static NEXT_PAINT_TREE_ID: AtomicU64 = AtomicU64::new(1);
fn next_paint_tree_id() -> u64 {
    NEXT_PAINT_TREE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Opt-in flush cost profiling (`VEYRA_PROFILE_FLUSH=1`). Disabled by
/// default; `OnceLock` keeps production checks to one branch.
pub fn profile_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VEYRA_PROFILE_FLUSH").is_some())
}

pub struct ProfGuard {
    name: &'static str,
    start: Instant,
}

impl ProfGuard {
    pub fn new(name: &'static str) -> Self {
        Self { name, start: Instant::now() }
    }
}

impl Drop for ProfGuard {
    fn drop(&mut self) {
        let out_t = Instant::now();
        eprintln!("PROF {} total_ns={}", self.name, self.start.elapsed().as_nanos());
        add_layout_sub(15, out_t.elapsed().as_nanos() as u64);
    }
}

pub fn profile_guard(name: &'static str) -> Option<ProfGuard> {
    profile_on().then(|| ProfGuard::new(name))
}

/// Cached mapping of the old text/image fragments under one patched block to
/// its direct child indices. Keyed by the DOM child epoch, the candidate node,
/// the direct child node sequence and each fragment's (node, owner) sequence;
/// a matching key proves the mapping is unchanged, so the grouping walk is
/// skipped and only the cached index chains are reused.
#[derive(Debug, Clone, Default)]
pub struct FragmentGroupPlan {
    candidate: Option<NodeId>,
    key_hash: u64,
    child_count: usize,
    /// Resolved direct-child index for each old text/image fragment. A plan
    /// hit re-checks these live against the DOM, so no global epoch is needed
    /// in the key and unrelated DOM changes do not throw the plan away.
    text_child: Rc<[u32]>,
    image_child: Rc<[u32]>,
    /// Per-child contiguous text run `[start, end)` when the whole grouping
    /// is contiguous; otherwise the chain arrays below are used.
    runs_ok: bool,
    text_start: Rc<[u32]>,
    text_end: Rc<[u32]>,
    text_head: Rc<[usize]>,
    text_next: Rc<[usize]>,
    image_head: Rc<[usize]>,
    image_next: Rc<[usize]>,
}

/// Per-node text ink (`right`, `bottom`, union rect). The incremental pass
/// builds a dense vector indexed by DOM node id; the full pass keeps the
/// hashed map it already uses.
enum TextInk {
    Dense(Vec<Option<(f32, f32, Rect)>>),
    Sparse(NodeMap<(f32, f32, Rect)>),
}

impl TextInk {
    fn get(&self, n: &NodeId) -> Option<&(f32, f32, Rect)> {
        match self {
            TextInk::Dense(v) => v.get(n.0 as usize).and_then(|x| x.as_ref()),
            TextInk::Sparse(m) => m.get(n),
        }
    }
}

fn build_text_ink_dense(texts: &[Rc<TextFragment>]) -> TextInk {
    let mut dense: Vec<Option<(f32, f32, Rect)>> = Vec::with_capacity(texts.len().max(16));
    for t in texts {
        let Some(n) = t.owner.or(t.node) else { continue };
        let idx = n.0 as usize;
        if idx >= dense.len() {
            dense.resize(idx + 1, None);
        }
        let e = dense[idx].get_or_insert((t.rect.right(), t.rect.bottom(), t.rect));
        e.0 = e.0.max(t.rect.right());
        e.1 = e.1.max(t.rect.bottom());
        e.2 = e.2.union(&t.rect);
    }
    TextInk::Dense(dense)
}

/// Text ink for only the nodes the finish will look up (candidate, path
/// prefixes, and children that still need a walk). Used when rigidly shifted
/// child subtrees keep their stored paint bounds.
fn build_text_ink_dense_needed(texts: &[Rc<TextFragment>], needed: &NodeBitset) -> TextInk {
    let mut dense: Vec<Option<(f32, f32, Rect)>> = Vec::new();
    for t in texts {
        let Some(n) = t.owner.or(t.node) else { continue };
        if !needed.contains(n) {
            continue;
        }
        let idx = n.0 as usize;
        if idx >= dense.len() {
            dense.resize(idx + 1, None);
        }
        let e = dense[idx].get_or_insert((t.rect.right(), t.rect.bottom(), t.rect));
        e.0 = e.0.max(t.rect.right());
        e.1 = e.1.max(t.rect.bottom());
        e.2 = e.2.union(&t.rect);
    }
    TextInk::Dense(dense)
}

/// True when a reused child is a plain block/text subtree that can keep its
/// stored boxes, metrics and paint bounds and only move by its shift. The
/// stored maps are complete for a reused child because the previous finish
/// walked this subtree; only plain, in-flow boxes may take the shortcut.
fn rigid_shift_child_ok(b: &LayoutBox) -> bool {
    if b.pseudo.is_some()
        || b.style.transform.is_some()
        || b.abs_cb.is_some()
        || !matches!(b.style.position, Position::Static | Position::Relative)
        || matches!(b.kind, LayoutKind::Inline)
    {
        return false;
    }
    // Descendants move with the child by the same vertical shift; reject a
    // child that has any transformed box inside it, since its paint bounds
    // are a sentinel rect rather than a shifted rect.
    fn no_transforms(b: &LayoutBox) -> bool {
        b.style.transform.is_none() && b.children.iter().all(|c| no_transforms(c))
    }
    no_transforms(b)
}

/// Move a rigidly shifted child's stored maps by dy without recomputing them.
fn shift_rigid_subtree_maps(
    b: &LayoutBox,
    dy: f32,
    boxes: &mut NodeMap<Rect>,
    metrics: &mut NodeMap<ElementMetrics>,
) {
    if dy.abs() > 1e-9 {
        if let Some(n) = b.node {
            if b.kind != LayoutKind::Text {
                if let Some(m) = metrics.get_mut(&n) {
                    m.border_box.y += dy;
                }
            }
            if let Some(r) = boxes.get_mut(&n) {
                r.y += dy;
            }
        }
    }
    for c in &b.children {
        shift_rigid_subtree_maps(c, dy, boxes, metrics);
    }
}

fn collect_ink_nodes(b: &LayoutBox, out: &mut NodeBitset, skip: Option<&[f32]>, top: bool) {
    if let Some(n) = b.node {
        out.insert(n);
    }
    for (i, c) in b.children.iter().enumerate() {
        let skipped = top && skip.is_some_and(|v| i < v.len() && v[i].is_finite());
        if !skipped {
            collect_ink_nodes(c, out, None, false);
        }
    }
}

fn build_text_ink_sparse(texts: &[Rc<TextFragment>]) -> TextInk {
    let mut map: NodeMap<(f32, f32, Rect)> = NodeMap::with_capacity_and_hasher(texts.len(), Default::default());
    for t in texts {
        let Some(n) = t.owner.or(t.node) else { continue };
        let e = map.entry(n).or_insert((0.0, 0.0, t.rect));
        e.0 = e.0.max(t.rect.right());
        e.1 = e.1.max(t.rect.bottom());
        e.2 = e.2.union(&t.rect);
    }
    TextInk::Sparse(map)
}

#[derive(Debug, Clone, Default)]
pub struct LayoutTree {
    pub root: Option<LayoutBox>,
    pub texts: Vec<Rc<TextFragment>>,
    pub images: Vec<ImagePlacement>,
    pub boxes: NodeMap<Rect>,
    /// Cached box-tree path for each laid-out DOM node. Kept in step with
    /// every box-tree mutation so a dirty node can go straight to its box.
    pub box_paths: NodeMap<Vec<usize>>,
    /// Nodes whose box or text changed in the last incremental layout; the
    /// damage diff only needs to compare these against the previous layout.
    pub last_changed_boxes: NodeSet,
    pub last_changed_texts: NodeSet,
    pub last_changed_metrics: NodeSet,
    pub last_maps_full: bool,
    /// Set when an incremental path changed rows/cells in a way it does not
    /// describe node by node; damage then compares the whole map.
    pub last_damage_full: bool,
    pub metrics: NodeMap<ElementMetrics>,
    /// Used column and row sizes of each laid-out grid container.
    pub grid_tracks: NodeMap<GridTracks>,
    pub content_size: Size,
    pub viewport: Size,
    /// Table cell intrinsic widths kept across incremental reflows: keyed by
    /// the cell's node, tag, attributes and text; each entry stores the
    /// computed styles it was measured with, so a restyled cell misses.
    pub cell_widths: HashMap<u64, CellWidthEntry>,
    /// Table rows laid out in an earlier reflow, keyed by row content,
    /// computed styles, resolved column widths and border context. Each
    /// entry stores the row's final cell boxes and text/image runs relative
    /// to the table's content origin and the row's top edge.
    pub row_layouts: HashMap<u64, RowLayoutEntry>,
    /// Column widths and border-grid facts of each table at its last layout,
    /// used to append rows without rebuilding the rows above them.
    pub table_geometry: NodeMap<TableGeometry>,
    /// Line-break plans for plain single-text-node paragraphs, kept across
    /// incremental reflows. Keyed by the paragraph text, the text style and
    /// the available width; the plan stores only token placement relative to
    /// the line start, so content origin and line height are applied freshly.
    line_cache: HashMap<LinePlanKey, LinePlan>,
    /// Layout-tree identity for the paint snapshot guard: a full layout gets
    /// a fresh id, while in-place subtree reflows append edits below.
    pub paint_tree_id: u64,
    /// Bounded log of subtree text/hidden splices since the tree was built.
    pub paint_edits: Vec<PaintTextEdit>,
    /// Boxes built by accepted incremental reflows, cumulative and largest
    /// single reflow, plus the number of accepted reflows.
    pub boxes_laid: u64,
    pub boxes_laid_max: u64,
    pub layout_frames: u64,
    /// Table row appends handled by re-measuring only changed-column cells.
    pub table_column_reflows: u64,
    /// Table row appends that fell back to a full table reflow.
    pub table_append_fallbacks: u64,
    /// Fixed per-rebuild work: finish_tree full map/tree rebuilds and their
    /// timer, plus dirty roots passed into the incremental wrapper.
    pub finish_tree_calls: u64,
    pub finish_tree_boxes: u64,
    pub finish_tree_texts: u64,
    pub finish_tree_box_passes: u64,
    pub finish_tree_text_passes: u64,
    pub finish_tree_skipped: u64,
    pub finish_tree_incremental_calls: u64,
    pub finish_tree_incremental_overflow_passes: u64,
    pub last_single_unchanged: bool,
    pub last_maps_dirty: bool,
    pub finish_tree_ns: u64,
    pub dirty_roots_collected: u64,
    pub dirty_roots_max: u64,
    /// Candidate subtree paths already rebuilt from the current document in
    /// this incremental flush. A later dirty root that resolves to the same
    /// candidate (or inside it) needs no second rebuild.
    pub laid_paths_this_flush: Vec<Vec<usize>>,
    /// Reused fragment grouping plans for recent block-child patches.
    pub fragment_group_plans: Vec<FragmentGroupPlan>,
    /// Transform-dirty nodes whose box styles were already patched before
    /// relayout; the transform-only path refreshes their derived geometry.
    pub prepatched_transforms: Vec<NodeId>,
}

#[derive(Clone, Debug)]
pub struct TableGeometry {
    col_w: Vec<f32>,
    spacing: f32,
    collapse: bool,
    v_width: Vec<f32>,
}

struct ColumnCellPlan {
    old_node: NodeId,
    replaced: Option<LayoutBox>,
    dx: f32,
    dy: f32,
    dh: f32,
    align_dy: f32,
    new_texts: Vec<TextFragment>,
    text_dx: f32,
    text_dy: f32,
}

struct ColumnRowPlan {
    node: NodeId,
    y: f32,
    h: f32,
    cells: Vec<ColumnCellPlan>,
    texts: Vec<TextFragment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LinePlanKey {
    text: String,
    font_family: String,
    font_size: u32,
    font_weight: u16,
    italic: bool,
    letter_spacing: u32,
    word_spacing: u32,
    line_height: u32,
    white_space: u8,
    text_transform: u8,
    word_break: u8,
    overflow_wrap: u8,
    direction: u8,
    max_w: u32,
}

#[derive(Debug, Clone, Copy)]
struct PlannedToken {
    token: usize,
    x: f32,
    w: f32,
    space_before: f32,
}

#[derive(Debug, Clone)]
struct LinePlan {
    lines: Vec<Vec<PlannedToken>>,
    /// Token widths in the group when the plan was built. The key carries the
    /// text and style, but a web font can arrive later and change widths
    /// without changing either, so a hit also checks these.
    widths: Vec<u32>,
}

fn white_space_tag(ws: WhiteSpace) -> u8 {
    match ws {
        WhiteSpace::Normal => 0,
        WhiteSpace::Nowrap => 1,
        WhiteSpace::Pre => 2,
        WhiteSpace::PreWrap => 3,
        WhiteSpace::PreLine => 4,
        WhiteSpace::BreakSpaces => 5,
    }
}

fn text_transform_tag(t: TextTransform) -> u8 {
    match t {
        TextTransform::None => 0,
        TextTransform::Uppercase => 1,
        TextTransform::Lowercase => 2,
        TextTransform::Capitalize => 3,
    }
}

/// One cached row: its final cell boxes, text and image runs relative to
/// (table content x, row top), plus its height and the styles under which it
/// was laid out (compared by value on a hit).
#[derive(Debug, Clone)]
pub struct RowLayoutEntry {
    node: NodeId,
    height: f32,
    cells: Vec<LayoutBox>,
    texts: Vec<TextFragment>,
    images: Vec<ImagePlacement>,
    styles: Vec<(NodeId, std::rc::Rc<veyra_css::ComputedStyle>)>,
}

/// One cached table cell intrinsic width pair, with the element styles under
/// which it was measured (compared by value when the key matches).
#[derive(Debug, Clone)]
pub struct CellWidthEntry {
    node: NodeId,
    min: f32,
    max: f32,
    styles: Vec<(NodeId, std::rc::Rc<veyra_css::ComputedStyle>)>,
}

impl LayoutTree {
    /// A synchronous geometry mirror has no paint snapshot to update. A zero
    /// identity forces a fresh snapshot if this tree is ever painted.
    pub fn discard_paint_history(&mut self) {
        self.paint_tree_id = 0;
        self.paint_edits.clear();
    }

    pub fn hit_test(&self, p: Point) -> Option<NodeId> {
        fn walk(b: &LayoutBox, p: Point, depth: u32, best: &mut Option<(u32, NodeId)>) {
            if b.clip && !b.rect.contains(p) {
                return;
            }
            let inside = b.rect.contains(p);
            for c in &b.children {
                walk(c, p, depth + 1, best);
            }
            if inside {
                if let Some(node) = b.node {
                    if best.map(|(d, _)| depth >= d).unwrap_or(true) {
                        *best = Some((depth, node));
                    }
                }
            }
        }
        let mut best = None;
        if let Some(root) = &self.root {
            walk(root, p, 0, &mut best);
        }
        best.map(|(_, n)| n)
    }

    /// All text fragments belonging to a node (or its descendants).
    pub fn text_rects(&self, node: NodeId) -> Vec<Rect> {
        self.texts.iter().filter(|t| t.node == Some(node)).map(|t| t.rect).collect()
    }

    pub fn find_text_node(&self, p: Point) -> Option<NodeId> {
        self.texts
            .iter()
            .rev()
            .find(|t| t.rect.contains(p))
            .and_then(|t| t.node)
    }

    pub fn boxes_in_order(&self) -> Vec<&LayoutBox> {
        let mut out = Vec::new();
        fn walk<'a>(b: &'a LayoutBox, out: &mut Vec<&'a LayoutBox>) {
            out.push(b);
            for c in &b.children {
                walk(c, out);
            }
        }
        if let Some(root) = &self.root {
            walk(root, &mut out);
        }
        out
    }
}

/// Content key for a table cell's intrinsic widths: the cell node, every
/// element's tag and attributes and every text node's text in its subtree.
/// The computed styles of those elements are collected separately and
/// compared by value on a hit, because a restyle makes fresh `Rc`s with the
/// same content and a pointer in the key would miss every unchanged row.
fn cell_width_key(
    doc: &Document,
    styles: &StyleEngine,
    node: NodeId,
    out_styles: &mut Vec<(NodeId, std::rc::Rc<veyra_css::ComputedStyle>)>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    fn walk(
        doc: &Document,
        styles: &StyleEngine,
        n: NodeId,
        h: &mut impl Hasher,
        out: &mut Vec<(NodeId, std::rc::Rc<veyra_css::ComputedStyle>)>,
    ) {
        if doc.is_element(n) {
            (0u8, n.0).hash(h);
            doc.tag_name(n).hash(h);
            for (k, v) in doc.attr_pairs(n) {
                k.hash(h);
                v.hash(h);
            }
            out.push((n, styles.style_rc(n)));
            if let Some(sr) = doc.shadow_root(n) {
                for c in doc.children(sr) {
                    walk(doc, styles, *c, h, out);
                }
            }
            for c in doc.children(n) {
                walk(doc, styles, *c, h, out);
            }
        } else if doc.tag_name(n) == "#text" {
            (1u8, doc.text_content(n)).hash(h);
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    0xce11_ce11_u64.hash(&mut h);
    walk(doc, styles, node, &mut h, out_styles);
    h.finish()
}

/// Content and geometry key for a table row: the row node, every element's
/// tag, attributes, text in the row, resolved column widths, spacing, collapse
/// mode and each cell's grid position, colspan and collapsed border edges.
/// Computed styles are collected separately and compared by value.
fn row_layout_key(
    doc: &Document,
    styles: &StyleEngine,
    row: NodeId,
    col_w: &[f32],
    spacing: f32,
    collapsed: bool,
    row_cells: &[&TableCellPos],
    border_ctx: &[f32],
    out_styles: &mut Vec<(NodeId, std::rc::Rc<veyra_css::ComputedStyle>)>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    fn walk(
        doc: &Document,
        styles: &StyleEngine,
        n: NodeId,
        h: &mut impl Hasher,
        out: &mut Vec<(NodeId, std::rc::Rc<veyra_css::ComputedStyle>)>,
    ) {
        if doc.is_element(n) {
            (0u8, n.0).hash(h);
            doc.tag_name(n).hash(h);
            for (k, v) in doc.attr_pairs(n) {
                k.hash(h);
                v.hash(h);
            }
            out.push((n, styles.style_rc(n)));
            if let Some(sr) = doc.shadow_root(n) {
                for c in doc.children(sr) {
                    walk(doc, styles, *c, h, out);
                }
            }
            for c in doc.children(n) {
                walk(doc, styles, *c, h, out);
            }
        } else if doc.tag_name(n) == "#text" {
            (1u8, doc.text_content(n)).hash(h);
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    0x2307_2307_u64.hash(&mut h);
    walk(doc, styles, row, &mut h, out_styles);
    for w in col_w {
        w.to_bits().hash(&mut h);
    }
    spacing.to_bits().hash(&mut h);
    collapsed.hash(&mut h);
    for c in row_cells {
        c.col.hash(&mut h);
        c.colspan.hash(&mut h);
        c.node.0.hash(&mut h);
    }
    for w in border_ctx {
        w.to_bits().hash(&mut h);
    }
    h.finish()
}

fn flip_anchor_style(st: &mut ComputedStyle, inline: bool, block: bool) {
    if inline {
        std::mem::swap(&mut st.left, &mut st.right);
        let l = Rc::make_mut(&mut st.extras).inset_anchor[3].take();
        let r = Rc::make_mut(&mut st.extras).inset_anchor[1].take();
        Rc::make_mut(&mut st.extras).inset_anchor[3] = r.map(|mut f| {
            f.side = f.side.flip_inline();
            f
        });
        Rc::make_mut(&mut st.extras).inset_anchor[1] = l.map(|mut f| {
            f.side = f.side.flip_inline();
            f
        });
        if let Some(a) = Rc::make_mut(&mut st.extras).position_area {
            Rc::make_mut(&mut st.extras).position_area = Some(a.flip_inline());
        }
    }
    if block {
        std::mem::swap(&mut st.top, &mut st.bottom);
        let t = Rc::make_mut(&mut st.extras).inset_anchor[0].take();
        let b = Rc::make_mut(&mut st.extras).inset_anchor[2].take();
        Rc::make_mut(&mut st.extras).inset_anchor[0] = b.map(|mut f| {
            f.side = f.side.flip_block();
            f
        });
        Rc::make_mut(&mut st.extras).inset_anchor[2] = t.map(|mut f| {
            f.side = f.side.flip_block();
            f
        });
        if let Some(a) = Rc::make_mut(&mut st.extras).position_area {
            Rc::make_mut(&mut st.extras).position_area = Some(a.flip_block());
        }
    }
}

fn translate_subtree(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.rect.x += dx;
    b.rect.y += dy;
    b.content.x += dx;
    b.content.y += dy;
    if b.paint_bounds.w > 0.0 || b.paint_bounds.h > 0.0 {
        b.paint_bounds.x += dx;
        b.paint_bounds.y += dy;
    }
    if let Some(cb) = b.abs_cb.as_mut() {
        cb.x += dx;
        cb.y += dy;
    }
    for c in &mut b.children {
        translate_subtree(c, dx, dy);
    }
}

/// Translate every coordinate in a box subtree, including out-of-flow
/// containing blocks.
fn translate_box_all(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.rect.x += dx;
    b.rect.y += dy;
    b.content.x += dx;
    b.content.y += dy;
    if let Some(cb) = &mut b.abs_cb {
        cb.x += dx;
        cb.y += dy;
    }
    for c in &mut b.children {
        translate_box_all(c, dx, dy);
    }
}

/// Height an auto-height root element gets from its normal-flow children,
/// clamped up to the viewport the way `layout_document` does. Returns `None`
/// when the root has an explicit height or its content cannot be measured
/// from child boxes (for example, inline content directly under `<html>`).
fn auto_root_height(root: &LayoutBox, viewport_h: f32) -> Option<f32> {
    if !root.style.height.is_auto() {
        return None;
    }
    let mut bottom = root.content.y;
    let mut saw_block = false;
    for c in &root.children {
        if matches!(c.style.position, Position::Absolute | Position::Fixed)
            || c.style.float != Float::None
        {
            continue;
        }
        if c.kind != LayoutKind::Block && c.kind != LayoutKind::Table && c.kind != LayoutKind::Flex && c.kind != LayoutKind::Grid {
            continue;
        }
        saw_block = true;
        bottom = bottom.max(c.rect.bottom() + c.margin.bottom);
    }
    if !saw_block {
        return None;
    }
    let content_h = (bottom - root.content.y).max(0.0);
    let h = content_h + root.padding.vertical() + root.border.vertical();
    Some(h.max(viewport_h))
}

/// Width of the classic scrollbar Chromium reserves on Linux.
pub const SCROLLBAR_WIDTH: f32 = 15.0;

pub fn layout_document(
    doc: &Document,
    styles: &StyleEngine,
    fonts: &dyn TextMeasure,
    images: &dyn ImageInfo,
    viewport: Size,
) -> LayoutTree {
    layout_document_at(doc, styles, fonts, images, viewport, Point::new(0.0, 0.0))
}

/// Lays out the document with a scroll offset used only by fixed-position
/// anchor lookups, so anchored boxes follow their anchor after scrolling.
pub fn layout_document_at(
    doc: &Document,
    styles: &StyleEngine,
    fonts: &dyn TextMeasure,
    images: &dyn ImageInfo,
    viewport: Size,
    scroll: Point,
) -> LayoutTree {
    let _prof = profile_guard("layout_document_at");
    let prof_sub = profile_on();
    if prof_sub {
        PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.set(c.get() + 1));
    }
    let two_pass = styles.uses_anchor_positioning();
    let mut anchors: HashMap<String, Rect> = HashMap::new();
    let mut tree = layout_document_pass(doc, styles, fonts, images, viewport, scroll, &anchors);
    if two_pass {
        for _ in 0..3 {
            let next = collect_anchor_rects(tree.root.as_ref(), scroll);
            if next == anchors || (next.is_empty() && anchors.is_empty()) {
                break;
            }
            anchors = next;
            tree = layout_document_pass(doc, styles, fonts, images, viewport, scroll, &anchors);
        }
    }
    if prof_sub {
        PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.set(c.get().saturating_sub(1)));
    }
    tree
}

/// Like the `boxes` map built by `finish_tree`, but reads transform values
/// from the current computed styles instead of the layout boxes' cached style
/// copies. Geometry reads after a transform-only restyle use this lazily
/// without replacing the layout tree.
pub fn transformed_rect_with_styles(
    styles: &veyra_css::StyleEngine,
    tree: &LayoutTree,
    node: NodeId,
) -> Option<Rect> {
    fn find<'a>(b: &'a LayoutBox, node: NodeId, path: &mut Vec<&'a LayoutBox>) -> bool {
        if b.node == Some(node) && b.pseudo.is_none() {
            path.push(b);
            return true;
        }
        path.push(b);
        for c in &b.children {
            if find(c, node, path) {
                return true;
            }
        }
        path.pop();
        false
    }
    fn tf_for(b: &LayoutBox, style: &veyra_css::ComputedStyle) -> Option<veyra_css::style::Transform2D> {
        let t = style.transform?.resolve(b.rect.w, b.rect.h);
        if t.is_identity() {
            return None;
        }
        let ox = b.rect.x + style.transform_origin.0.resolve(b.rect.w).unwrap_or(b.rect.w / 2.0);
        let oy = b.rect.y + style.transform_origin.1.resolve(b.rect.h).unwrap_or(b.rect.h / 2.0);
        Some(veyra_css::style::Transform2D::translate(ox, oy).multiply(&t).multiply(&veyra_css::style::Transform2D::translate(-ox, -oy)))
    }
    let root = tree.root.as_ref()?;
    let mut path = Vec::new();
    if !find(root, node, &mut path) {
        return None;
    }
    let mut xf: Option<veyra_css::style::Transform2D> = None;
    for b in &path {
        let style = b
            .node
            .filter(|_| b.pseudo.is_none())
            .and_then(|n| styles.styles.get(&n))
            .map(|s| s.as_ref())
            .unwrap_or(&b.style);
        let local = tf_for(b, style);
        xf = match (xf, local) {
            (Some(p), Some(l)) => Some(p.multiply(&l)),
            (p, l) => l.or(p),
        };
    }
    let target = path.last()?;
    Some(match &xf {
        Some(t) => transform_rect(target.rect, t),
        None => target.rect,
    })
}

/// Refresh the cached style copies on layout boxes for nodes whose computed
/// style changed only in transform/transform-origin. The layout boxes
/// themselves stay exact; the next `finish_tree` refreshes derived maps.
pub fn patch_box_transform_styles(
    tree: &mut LayoutTree,
    styles: &veyra_css::StyleEngine,
    nodes: &[NodeId],
) {
    tree.prepatched_transforms.clear();
    tree.prepatched_transforms.extend_from_slice(nodes);
    if nodes.is_empty() {
        return;
    }
    fn patch(b: &mut LayoutBox, styles: &veyra_css::StyleEngine, nodes: &[NodeId]) {
        if b.pseudo.is_none() {
            if let Some(n) = b.node {
                if nodes.contains(&n) {
                    if let Some(ns) = styles.styles.get(&n) {
                        b.style = ns.clone();
                    }
                }
            }
        }
        for c in &mut b.children {
            patch(c, styles, nodes);
        }
    }
    if let Some(root) = tree.root.as_mut() {
        patch(root, styles, nodes);
    }
}

/// Number of layout boxes in a laid-out tree.
pub fn layout_box_count(tree: &LayoutTree) -> u64 {
    fn count(b: &LayoutBox) -> u64 {
        1 + b.children.iter().map(|c| count(c)).sum::<u64>()
    }
    tree.root.as_ref().map(count).unwrap_or(0)
}

fn collect_anchor_rects(
    root: Option<&LayoutBox>,
    scroll: Point,
) -> HashMap<String, Rect> {
    fn walk(b: &LayoutBox, scroll: Point, out: &mut HashMap<String, Rect>) {
        if !b.style.anchor_names.is_empty() {
            let mut r = b.rect;
            if b.style.position == Position::Fixed {
                r.x += scroll.x;
                r.y += scroll.y;
            }
            for name in &b.style.anchor_names {
                out.insert(name.clone(), r);
            }
        }
        for c in &b.children {
            walk(c, scroll, out);
        }
    }
    let mut out = HashMap::new();
    if let Some(root) = root {
        walk(root, scroll, &mut out);
    }
    out
}

fn layout_document_pass(
    doc: &Document,
    styles: &StyleEngine,
    fonts: &dyn TextMeasure,
    images: &dyn ImageInfo,
    viewport: Size,
    scroll: Point,
    anchors: &HashMap<String, Rect>,
) -> LayoutTree {
    let mut cell_widths: HashMap<u64, CellWidthEntry> = HashMap::new();
    let mut row_layouts: HashMap<u64, RowLayoutEntry> = HashMap::new();
    let mut table_geometry: NodeMap<TableGeometry> = NodeMap::default();
    let mut line_cache: HashMap<LinePlanKey, LinePlan> = HashMap::new();
    let mut engine = Engine {
        doc,
        styles,
        fonts,
        images,
        viewport,
        texts: Vec::new(),
        text_index: Default::default(),
        images_out: Vec::new(),
        cb_stack: Vec::new(),
        measuring: 0,
        depth: 0,
        active_floats: Vec::new(),
        bfc_float_bottoms: Vec::new(),
        pending_indent: 0.0,
        suppress_auto_margins: false,
        fitting_buttons: Vec::new(),
        cell_border: None,
        atomic_cache: HashMap::new(),
        flex_baselines: HashMap::new(),
        base_url_cache: std::cell::OnceCell::new(),
        img_size_cache: std::cell::RefCell::new(HashMap::new()),
        inline_cb_w: None,
        max_content_cache: HashMap::new(),
        min_content_cache: HashMap::new(),
        cell_widths: &mut cell_widths,
        cell_hits: 0,
        cell_misses: 0,
        row_layouts: &mut row_layouts,
        table_geometry: &mut table_geometry,
        row_hits: 0,
        row_misses: 0,
        line_cache: &mut line_cache,
        line_cache_on: std::env::var_os("VEYRA_NO_LINE_CACHE").is_none(),
        table_rows_cache: std::cell::RefCell::new(HashMap::new()),
        table_cache_epoch: std::cell::Cell::new(u64::MAX),
        marker_index_cache: std::cell::RefCell::new(HashMap::new()),
        marker_cache_epoch: std::cell::Cell::new(u64::MAX),
        icb_w: viewport.w,
        debug_grid: std::env::var_os("VEYRA_DEBUG_GRID").is_some(),
        pending_subgrid: None,
        grid_tracks_out: NodeMap::default(),
        subgrid_row_results: HashMap::new(),
        scroll,
        anchors: anchors.clone(),
        style_override: None,
    };
    let prof_full = PROFILE_FULL_DOC_SUB_ON.with(|c| c.get());
    PROFILE_FULL_DOC_SUB_ON.with(|c| c.set(false));
    PROFILE_IN_FULL_DOC.with(|c| c.set(prof_full));
    let mut tree = LayoutTree {
        viewport,
        content_size: viewport,
        ..Default::default()
    };
    let Some(html) = doc.document_element() else {
        return tree;
    };
    let style = styles.style_rc(html);
    // `scrollbar-gutter: stable` reserves the classic scrollbar strip on the
    // root, so the initial containing block is narrower than the viewport.
    let root_w = if style.scrollbar_gutter_stable {
        (viewport.w - SCROLLBAR_WIDTH).max(1.0)
    } else {
        viewport.w.max(1.0)
    };
    engine.icb_w = root_w;
    let t_boxes = prof_full.then(Instant::now);
    let mut root = engine.layout_element(
        html,
        None,
        0.0,
        0.0,
        root_w,
        Some(viewport.h),
        None,
        None,
        kind_for(&style, doc.tag_name(html)),
        0,
    );
    if root.rect.h < viewport.h {
        root.rect.h = viewport.h;
        root.content.h = (viewport.h - root.padding.vertical() - root.border.vertical()).max(0.0);
    }
    tree.texts = engine.texts;
    tree.images = engine.images_out;
    tree.root = Some(root);
    if let Some(t) = t_boxes {
        PROFILE_FULL_DOC_SUB_NS.with(|c| {
            let mut a = c.get();
            a[0] = a[0].saturating_add(t.elapsed().as_nanos() as u64);
            c.set(a);
        });
    }
    let t_paths = prof_full.then(Instant::now);
    rebuild_box_path_cache(&mut tree);
    if let Some(t) = t_paths {
        PROFILE_FULL_DOC_SUB_NS.with(|c| {
            let mut a = c.get();
            a[1] = a[1].saturating_add(t.elapsed().as_nanos() as u64);
            c.set(a);
        });
    }
    tree.paint_tree_id = next_paint_tree_id();
    tree.paint_edits.clear();
    let t_fin = prof_full.then(Instant::now);
    finish_tree(&mut tree, doc);
    if let Some(t) = t_fin {
        PROFILE_FULL_DOC_SUB_NS.with(|c| {
            let mut a = c.get();
            a[2] = a[2].saturating_add(t.elapsed().as_nanos() as u64);
            c.set(a);
        });
        PROFILE_IN_FULL_DOC.with(|c| c.set(false));
    }
    tree.cell_widths = cell_widths;
    tree.row_layouts = row_layouts;
    tree.table_geometry = table_geometry;
    tree.line_cache = line_cache;
    debug_print_line_cache();
    tree
}

/// Recomputes the scrollable size, per-node boxes and script-visible metrics
/// after a root or a subtree changed. Layout itself only produces the box tree
/// and text; these maps are what `getBoundingClientRect` and damage diffing
/// read, so every path that replaces boxes has to refresh them.
fn edges_close(a: Edges, b: Edges) -> bool {
    (a.top - b.top).abs() < 1e-3
        && (a.right - b.right).abs() < 1e-3
        && (a.bottom - b.bottom).abs() < 1e-3
        && (a.left - b.left).abs() < 1e-3
}

fn rect_close(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() < 1e-3
        && (a.y - b.y).abs() < 1e-3
        && (a.w - b.w).abs() < 1e-3
        && (a.h - b.h).abs() < 1e-3
}

/// True when two box subtrees describe exactly the same geometry and every
/// style field that `finish_tree` reads. `finish_tree` can then keep its
/// boxes, metrics, paint bounds and content size unchanged.
fn finish_root_geometry_eq(a: &LayoutBox, b: &LayoutBox) -> bool {
    a.node == b.node
        && a.pseudo == b.pseudo
        && a.kind == b.kind
        && a.tag == b.tag
        && a.clip == b.clip
        && rect_close(a.rect, b.rect)
        && rect_close(a.content, b.content)
        && edges_close(a.border, b.border)
        && edges_close(a.padding, b.padding)
        && edges_close(a.margin, b.margin)
        && a.style.position == b.style.position
        && a.style.transform.is_none()
        && b.style.transform.is_none()
        && a.style.box_shadows == b.style.box_shadows
        && a.style.clips_children() == b.style.clips_children()
        && match (a.abs_cb, b.abs_cb) {
            (Some(x), Some(y)) => rect_close(x, y),
            (None, None) => true,
            _ => false,
        }
}

fn finish_geometry_eq(a: &LayoutBox, b: &LayoutBox) -> bool {
    finish_root_geometry_eq(a, b)
        && a.children.len() == b.children.len()
        && a.children.iter().zip(&b.children).all(|(x, y)| {
            Rc::ptr_eq(&x.0, &y.0) || finish_geometry_eq(x, y)
        })
}

fn copy_paint_bounds(old: &LayoutBox, new: &mut LayoutBox) {
    if new.paint_bounds != old.paint_bounds {
        new.paint_bounds = old.paint_bounds;
    }
    for i in 0..old.children.len().min(new.children.len()) {
        // A reused child is the very same shared box: its paint bounds are
        // already the old ones and touching it would copy the mirror entry.
        if Rc::ptr_eq(&old.children[i].0, &new.children[i].0) {
            continue;
        }
        let oc = &old.children[i];
        copy_paint_bounds(oc, &mut new.children[i]);
    }
}

fn finish_text_sig(t: &TextFragment) -> (Option<u32>, f32, f32, f32, f32) {
    (
        t.owner.or(t.node).map(|n| n.0),
        t.rect.x,
        t.rect.y,
        t.rect.w,
        t.rect.h,
    )
}

/// True when replacing the old subtree's text runs with the new ones leaves
/// the text extents `finish_tree` derives unchanged.
fn finish_texts_eq(
    tree: &LayoutTree,
    old_nodes: &NodeBitset,
    new_texts: &[Rc<TextFragment>],
) -> bool {
    // When the replacement list is the same shared fragments in the same
    // order, or each pair already has an equal finish signature, the text
    // extents are equal without building or sorting key arrays.
    let mut old_iter = tree.texts.iter().filter(|t| {
        t.node.is_some_and(|n| old_nodes.contains(n))
            || t.owner.is_some_and(|n| old_nodes.contains(n))
    });
    let mut new_iter = new_texts.iter();
    let mut same_order = true;
    loop {
        match (old_iter.next(), new_iter.next()) {
            (None, None) => break,
            (Some(a), Some(b)) => {
                if Rc::ptr_eq(a, b) {
                    continue;
                }
                let sa = finish_text_sig(a);
                let sb = finish_text_sig(b);
                if !(sa.0 == sb.0
                    && (sa.1 - sb.1).abs() < 1e-3
                    && (sa.2 - sb.2).abs() < 1e-3
                    && (sa.3 - sb.3).abs() < 1e-3
                    && (sa.4 - sb.4).abs() < 1e-3)
                {
                    same_order = false;
                    break;
                }
            }
            _ => {
                same_order = false;
                break;
            }
        }
    }
    if same_order {
        return true;
    }
    let mut old: Vec<_> = tree
        .texts
        .iter()
        .filter(|t| {
            t.node.is_some_and(|n| old_nodes.contains(n))
                || t.owner.is_some_and(|n| old_nodes.contains(n))
        })
        .map(|t| finish_text_sig(t))
        .collect();
    let mut new: Vec<_> = new_texts.iter().map(|t| finish_text_sig(t)).collect();
    if old.len() != new.len() {
        return false;
    }
    let cmp = |a: &(Option<u32>, f32, f32, f32, f32), b: &(Option<u32>, f32, f32, f32, f32)| {
        a.0.cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.total_cmp(&b.2))
            .then(a.3.total_cmp(&b.3))
            .then(a.4.total_cmp(&b.4))
    };
    old.sort_by(cmp);
    new.sort_by(cmp);
    old.iter().zip(&new).all(|(a, b)| {
        a.0 == b.0
            && (a.1 - b.1).abs() < 1e-3
            && (a.2 - b.2).abs() < 1e-3
            && (a.3 - b.3).abs() < 1e-3
            && (a.4 - b.4).abs() < 1e-3
    })
}

fn metrics_return_extent(b: &LayoutBox, m: &ElementMetrics) -> (f32, f32) {
    let pad = b.padding_box();
    let right = if m.scroll.w > pad.w + 1e-5 {
        (pad.x + m.scroll.w).max(b.rect.right())
    } else {
        b.rect.right()
    };
    let bottom = if m.scroll.h > pad.h + 1e-5 {
        (pad.y + m.scroll.h).max(b.rect.bottom())
    } else {
        b.rect.bottom()
    };
    (right + b.margin.right, bottom + b.margin.bottom)
}

fn box_metrics_recompute(
    b: &LayoutBox,
    text_ink: &TextInk,
    metrics: &NodeMap<ElementMetrics>,
) -> Option<ElementMetrics> {
    if b.pseudo.is_some() || b.kind == LayoutKind::Text {
        return None;
    }
    let pad = b.padding_box();
    let mut right = pad.right();
    let mut bottom = pad.bottom();
    if let Some((tr, tbk, _)) = b.node.and_then(|n| text_ink.get(&n)) {
        right = right.max(*tr);
        bottom = bottom.max(*tbk);
    }
    let mut detached: Vec<(Rect, f32, f32)> = Vec::new();
    for c in &b.children {
        let Some(n) = c.node else { return None };
        if c.pseudo.is_some() || c.kind == LayoutKind::Text {
            return None;
        }
        let Some(m) = metrics.get(&n) else { return None };
        let (cr, cb) = metrics_return_extent(c, m);
        match c.abs_cb {
            Some(cb_rect) => {
                let same_cb = (cb_rect.x - pad.x).abs() < 0.5
                    && (cb_rect.y - pad.y).abs() < 0.5
                    && (cb_rect.w - pad.w).abs() < 0.5
                    && (cb_rect.h - pad.h).abs() < 0.5;
                if same_cb {
                    detached.push((cb_rect, cr, cb));
                } else {
                    return None;
                }
            }
            None => {
                right = right.max(cr);
                bottom = bottom.max(cb);
            }
        }
    }
    let mut i = 0;
    while i < detached.len() {
        let (cb, r, bo) = detached[i];
        let same_cb = (cb.x - pad.x).abs() < 0.5
            && (cb.y - pad.y).abs() < 0.5
            && (cb.w - pad.w).abs() < 0.5
            && (cb.h - pad.h).abs() < 0.5;
        if same_cb {
            right = right.max(r);
            bottom = bottom.max(bo);
            detached.remove(i);
        } else {
            i += 1;
        }
    }
    let (end_r, end_b) = if b.style.clips_children() {
        (
            if right > pad.right() + 0.5 { b.padding.right } else { 0.0 },
            if bottom > pad.bottom() + 0.5 { b.padding.bottom } else { 0.0 },
        )
    } else {
        (0.0, 0.0)
    };
    let scroll = Size::new(
        (right - pad.x + end_r).max(pad.w).max(0.0),
        (bottom - pad.y + end_b).max(pad.h).max(0.0),
    );
    Some(ElementMetrics { border_box: b.rect, border: b.border, scroll })
}

fn overflow_walk(
    b: &LayoutBox,
    right: &mut f32,
    bottom: &mut f32,
    xf: Option<veyra_css::style::Transform2D>,
) {
    if b.style.position == Position::Fixed {
        return;
    }
    let xf = match (xf, box_transform(b)) {
        (Some(p), Some(l)) => Some(p.multiply(&l)),
        (p, l) => l.or(p),
    };
    let rect = match &xf {
        Some(t) => transform_rect(b.rect, t),
        None => b.rect,
    };
    *right = right.max(rect.right() + b.margin.right);
    *bottom = bottom.max(rect.bottom() + b.margin.bottom);
    if b.clip && b.tag != "html" && b.tag != "body" {
        return;
    }
    for c in &b.children {
        overflow_walk(c, right, bottom, xf);
    }
}

fn new_row_box_ok(b: &LayoutBox) -> bool {
    if b.style.transform.is_some()
        || matches!(b.style.position, Position::Absolute | Position::Fixed)
    {
        return false;
    }
    b.children.iter().all(|c| new_row_box_ok(c))
}

fn box_has_out_of_flow(b: &LayoutBox) -> bool {
    b.style.position != Position::Static || b.children.iter().any(|c| box_has_out_of_flow(c))
}

fn collect_subtree_nodes(b: &LayoutBox, out: &mut HashSet<NodeId>) {
    if let Some(n) = b.node {
        out.insert(n);
    }
    for c in &b.children {
        collect_subtree_nodes(c, out);
    }
}

/// Dense membership bitset over DOM node ids. Used where a hot loop probes
/// the same node sets once per text fragment; node ids are small integers.
struct NodeBitset {
    words: Vec<u64>,
    count: usize,
}

struct NodeBitsetIter<'a> {
    words: &'a [u64],
    word: usize,
    bits: u64,
}

impl Iterator for NodeBitsetIter<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        loop {
            if self.bits != 0 {
                let bit = self.bits.trailing_zeros() as usize;
                self.bits &= self.bits - 1;
                return Some(NodeId(((self.word - 1) * 64 + bit) as u32));
            }
            if self.word >= self.words.len() {
                return None;
            }
            self.bits = self.words[self.word];
            self.word += 1;
        }
    }
}

impl NodeBitset {
    fn new() -> Self {
        Self { words: Vec::new(), count: 0 }
    }

    fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn from_set(set: &HashSet<NodeId>) -> Self {
        let max = set.iter().map(|n| n.0 as usize).max().map_or(0, |m| m + 1);
        let mut bits = Self { words: vec![0u64; (max + 63) / 64], count: 0 };
        for n in set {
            bits.insert(*n);
        }
        bits
    }

    /// Zeroed bitset sized for the ids in `set`, ready to collect new members.
    fn empty_for(set: &HashSet<NodeId>) -> Self {
        let max = set.iter().map(|n| n.0 as usize).max().map_or(0, |m| m + 1);
        Self { words: vec![0u64; (max + 63) / 64], count: 0 }
    }

    /// Zeroed bitset with the same word capacity as `other`.
    fn empty_like(other: &NodeBitset) -> Self {
        Self { words: vec![0u64; other.words.len()], count: 0 }
    }

    /// Sets the bit and returns true when it was not set before.
    fn insert(&mut self, n: NodeId) -> bool {
        let i = n.0 as usize;
        let w = i >> 6;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        let mask = 1u64 << (i & 63);
        let was = (self.words[w] & mask) != 0;
        if !was {
            self.words[w] |= mask;
            self.count += 1;
        }
        !was
    }

    fn contains(&self, n: NodeId) -> bool {
        let i = n.0 as usize;
        self.words.get(i >> 6).is_some_and(|w| (*w & (1u64 << (i & 63))) != 0)
    }

    fn len(&self) -> usize {
        self.count
    }

    fn iter(&self) -> NodeBitsetIter<'_> {
        NodeBitsetIter { words: &self.words, word: 0, bits: 0 }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_new_row(
    b: &mut LayoutBox,
    text_ink: &TextInk,
    boxes: &mut NodeMap<Rect>,
    metrics: &mut NodeMap<ElementMetrics>,
    generated: &mut NodeMap<Rect>,
    inline_nodes: &mut NodeSet,
    detached: &mut Vec<(Rect, f32, f32)>,
    check_shape: bool,
    mut changed: Option<&mut NodeSet>,
    mut walked: Option<&mut NodeBitset>,
    rigid: Option<&[f32]>,
) -> Option<(f32, f32, Rect)> {
    if check_shape {
        if b.style.transform.is_some()
            || matches!(b.style.position, Position::Absolute | Position::Fixed)
        {
            return None;
        }
        FINISH_TREE_INC_PRECHECK_NODES_REMOVED.with(|c| c.set(c.get() + 1));
    }
    let mut overwrite_node = false;
    let mut first_visit = false;
    if let Some(node) = b.node {
        if let Some(changed) = changed.as_deref_mut() {
            changed.insert(node);
        }
        if b.kind != LayoutKind::Text {
            if b.pseudo.is_some() {
                if let Some(w) = walked.as_deref_mut() {
                    if w.insert(node) {
                        boxes.remove(&node);
                        metrics.remove(&node);
                    }
                }
                generated
                    .entry(node)
                    .and_modify(|r| *r = r.union(&b.rect))
                    .or_insert(b.rect);
            } else {
                if b.kind == LayoutKind::Inline {
                    inline_nodes.insert(node);
                }
                match walked.as_deref_mut() {
                    Some(w) => {
                        overwrite_node = true;
                        first_visit = w.insert(node);
                        if first_visit {
                            boxes.insert(node, b.rect);
                        } else {
                            boxes
                                .entry(node)
                                .and_modify(|r| *r = r.union(&b.rect))
                                .or_insert(b.rect);
                        }
                    }
                    None => {
                        boxes
                            .entry(node)
                            .and_modify(|r| *r = r.union(&b.rect))
                            .or_insert(b.rect);
                    }
                }
            }
        } else if let Some(w) = walked.as_deref_mut() {
            if w.insert(node) {
                boxes.remove(&node);
                metrics.remove(&node);
            }
        }
    }
    let pad = b.padding_box();
    let mut right = pad.right();
    let mut bottom = pad.bottom();
    let mut paint_r = b.rect;
    if let Some(n) = b.node {
        FINISH_TREE_TEXT_LOOKUPS_SAVED.with(|c| c.set(c.get() + 1));
        if let Some((tr, tbk, t)) = text_ink.get(&n) {
            right = right.max(*tr);
            bottom = bottom.max(*tbk);
            paint_r = paint_r.union(t);
        }
    }
    if b.style.transform.is_some() {
        paint_r = Rect::new(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
    }
    for sh in &b.style.box_shadows {
        if sh.inset {
            continue;
        }
        let reach = sh.x.abs().max(sh.y.abs()) + sh.spread + sh.blur * 1.5;
        paint_r = Rect::new(
            paint_r.x - reach,
            paint_r.y - reach,
            paint_r.w + reach * 2.0,
            paint_r.h + reach * 2.0,
        );
    }
    for (ci, c) in b.children.iter_mut().enumerate() {
        let rigid_dy = rigid.and_then(|v| v.get(ci).copied()).filter(|d| d.is_finite());
        if let Some(dy) = rigid_dy {
            shift_rigid_subtree_maps(c, dy, boxes, metrics);
            let m = c.node.and_then(|n| metrics.get(&n)).copied()?;
            let (cr, cb) = metrics_return_extent(c, &m);
            let cpb = c.paint_bounds;
            match c.abs_cb {
                Some(cb_rect) => detached.push((cb_rect, cr, cb)),
                None => {
                    right = right.max(cr);
                    bottom = bottom.max(cb);
                }
            }
            paint_r = paint_r.union(&cpb);
            continue;
        }
        let (cr, cb, cpb) = walk_new_row(
            c,
            text_ink,
            boxes,
            metrics,
            generated,
            inline_nodes,
            detached,
            check_shape,
            changed.as_deref_mut(),
            walked.as_deref_mut(),
            None,
        )?;
        match c.abs_cb {
            Some(cb_rect) => detached.push((cb_rect, cr, cb)),
            None => {
                right = right.max(cr);
                bottom = bottom.max(cb);
            }
        }
        paint_r = paint_r.union(&cpb);
    }
    let mut i = 0;
    while i < detached.len() {
        let (cb, r, bo) = detached[i];
        let same_cb = (cb.x - pad.x).abs() < 0.5
            && (cb.y - pad.y).abs() < 0.5
            && (cb.w - pad.w).abs() < 0.5
            && (cb.h - pad.h).abs() < 0.5;
        if same_cb {
            right = right.max(r);
            bottom = bottom.max(bo);
            detached.remove(i);
        } else {
            i += 1;
        }
    }
    let (end_r, end_b) = if b.style.clips_children() {
        (
            if right > pad.right() + 0.5 { b.padding.right } else { 0.0 },
            if bottom > pad.bottom() + 0.5 { b.padding.bottom } else { 0.0 },
        )
    } else {
        (0.0, 0.0)
    };
    if b.pseudo.is_none() && b.kind != LayoutKind::Text {
        if let Some(node) = b.node {
            let scroll = Size::new(
                (right - pad.x + end_r).max(pad.w).max(0.0),
                (bottom - pad.y + end_b).max(pad.h).max(0.0),
            );
            if overwrite_node && first_visit {
                metrics.insert(
                    node,
                    ElementMetrics { border_box: b.rect, border: b.border, scroll },
                );
            } else {
                metrics
                    .entry(node)
                    .and_modify(|m| {
                        m.border_box = m.border_box.union(&b.rect);
                        m.scroll.w = m.scroll.w.max(scroll.w);
                        m.scroll.h = m.scroll.h.max(scroll.h);
                    })
                    .or_insert(ElementMetrics { border_box: b.rect, border: b.border, scroll });
            }
        }
    }
    b.paint_bounds = paint_r;
    Some((
        (right + end_r).max(b.rect.right()) + b.margin.right,
        (bottom + end_b).max(b.rect.bottom()) + b.margin.bottom,
        paint_r,
    ))
}

fn recompute_paint_tree(b: &mut LayoutBox, text_ink: &TextInk) -> Rect {
    for c in &mut b.children {
        recompute_paint_tree(c, text_ink);
    }
    recompute_paint_box(b, text_ink)
}

fn recompute_paint_box(b: &mut LayoutBox, text_ink: &TextInk) -> Rect {
    let mut r = b.rect;
    if let Some(n) = b.node {
        if let Some((_, _, t)) = text_ink.get(&n) {
            r = r.union(t);
        }
    }
    if b.style.transform.is_some() {
        r = Rect::new(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
    }
    for sh in &b.style.box_shadows {
        if sh.inset {
            continue;
        }
        let reach = sh.x.abs().max(sh.y.abs()) + sh.spread + sh.blur * 1.5;
        r = Rect::new(r.x - reach, r.y - reach, r.w + reach * 2.0, r.h + reach * 2.0);
    }
    for c in &b.children {
        r = r.union(&c.paint_bounds);
    }
    b.paint_bounds = r;
    r
}

fn parent_transform_for_path(
    root: &LayoutBox,
    path: &[usize],
) -> Option<veyra_css::style::Transform2D> {
    let mut xf: Option<veyra_css::style::Transform2D> = None;
    let mut cur = root;
    for &i in &path[..path.len().saturating_sub(1)] {
        let Some(c) = cur.children.get(i) else { break };
        cur = c;
        xf = match (xf, box_transform(cur)) {
            (Some(p), Some(l)) => Some(p.multiply(&l)),
            (p, l) => l.or(p),
        };
    }
    xf
}

fn refresh_transformed_subtree_boxes(
    b: &LayoutBox,
    parent_xf: Option<veyra_css::style::Transform2D>,
    boxes: &mut NodeMap<Rect>,
) {
    let xf = match (parent_xf, box_transform(b)) {
        (Some(p), Some(l)) => Some(p.multiply(&l)),
        (p, l) => l.or(p),
    };
    let rect = match &xf {
        Some(t) => transform_rect(b.rect, t),
        None => b.rect,
    };
    if let Some(n) = b.node {
        if b.kind != LayoutKind::Text && b.pseudo.is_none() {
            boxes.insert(n, rect);
        }
    }
    for c in &b.children {
        refresh_transformed_subtree_boxes(c, xf, boxes);
    }
}

fn finish_tree_text_incremental(
    tree: &mut LayoutTree,
    candidate_path: &[usize],
    old_nodes: &NodeBitset,
    new_nodes: &NodeBitset,
    shift: Option<(&NodeBitset, f32)>,
    rigid_children: Option<&[f32]>,
) -> bool {
    let ft_prof = profile_finish_sub_on();
    let g_prelude = FtSubGuard::new(ft_prof, 12);
    if tree.root.is_none() || tree.last_maps_dirty {
        return false;
    }
    let mut root = tree.root.take().unwrap();
    drop(g_prelude);
    let ok = (|| -> bool {
        let g_path = FtSubGuard::new(ft_prof, 3);
        let mut prefixes = Vec::with_capacity(candidate_path.len() + 1);
        prefixes.push(candidate_path.to_vec());
        let mut p = candidate_path.to_vec();
        while !p.is_empty() {
            p.pop();
            prefixes.push(p.clone());
        }
        let mut path_nodes = HashSet::with_capacity(prefixes.len());
        for pref in &prefixes {
            let Some(b) = box_at(&root, pref) else { return false };
            if b.pseudo.is_some()
                || b.kind == LayoutKind::Text
                || b.style.transform.is_some()
                || b.node.is_none()
            {
                return false;
            }
            path_nodes.insert(b.node.unwrap());
        }
        drop(g_path);
        let g_text = FtSubGuard::new(ft_prof, 4);
        let text_ink = if tree.prepatched_transforms.is_empty() {
            if let Some(rigid) = rigid_children {
                let mut needed = NodeBitset::new();
                if let Some(cand) = box_at(&root, candidate_path) {
                    collect_ink_nodes(cand, &mut needed, Some(rigid), true);
                }
                for n in &path_nodes {
                    needed.insert(*n);
                }
                build_text_ink_dense_needed(&tree.texts, &needed)
            } else {
                build_text_ink_dense(&tree.texts)
            }
        } else {
            build_text_ink_dense(&tree.texts)
        };
        FINISH_TREE_TEXT_LOOKUPS_SAVED.with(|c| c.set(c.get() + tree.texts.len() as u64));
        drop(g_text);
        let g_remove = FtSubGuard::new(ft_prof, 5);
        let mut dup_skipped = 0u64;
        let mut reused_nodes = 0u64;
        for n in old_nodes.iter() {
            tree.last_changed_metrics.insert(n);
            if new_nodes.contains(n) {
                reused_nodes += 1;
                continue;
            }
            tree.boxes.remove(&n);
            tree.metrics.remove(&n);
        }
        for n in new_nodes.iter() {
            if old_nodes.contains(n) {
                dup_skipped += 1;
                continue;
            }
            tree.boxes.remove(&n);
            tree.metrics.remove(&n);
        }
        FINISH_TREE_REMOVE_DUP_SKIPPED.with(|c| c.set(c.get() + dup_skipped));
        FINISH_TREE_REMOVE_REUSED_NODES.with(|c| c.set(c.get() + reused_nodes));
        if let Some((shift_nodes, delta)) = shift {
            for n in shift_nodes.iter() {
                if let Some(r) = tree.boxes.get_mut(&n) {
                    r.y += delta;
                }
                if let Some(m) = tree.metrics.get_mut(&n) {
                    m.border_box.y += delta;
                }
                tree.last_changed_metrics.insert(n);
            }
        }
        let mut prepatched_refreshed = false;
        // A pending transform must be refreshed on every incremental finish,
        // not only when rows shift: otherwise the stale derived rect stays in
        // tree.boxes after prepatched_transforms is cleared.
        if !tree.prepatched_transforms.is_empty() {
            let nodes = tree.prepatched_transforms.clone();
            let mut paths = Vec::with_capacity(nodes.len());
            for n in &nodes {
                let Some(path) = tree.box_paths.get(n).cloned() else { return false };
                let Some(b) = box_at(&root, &path) else { return false };
                fn simple(b: &LayoutBox) -> bool {
                    if b.pseudo.is_some() || matches!(b.kind, LayoutKind::Inline | LayoutKind::Text) {
                        return false;
                    }
                    b.children.iter().all(|c| simple(c))
                }
                if !simple(b) {
                    return false;
                }
                paths.push(path);
            }
            for (n, path) in nodes.iter().zip(paths.iter()) {
                let _ = n;
                let pxf = parent_transform_for_path(&root, path);
                let Some(b) = box_at(&root, path) else { return false };
                refresh_transformed_subtree_boxes(b, pxf, &mut tree.boxes);
                for end in (0..=path.len()).rev() {
                    if let Some(ab) = box_at_mut(&mut root, &path[..end]) {
                        recompute_paint_box(ab, &text_ink);
                    }
                }
            }
            prepatched_refreshed = true;
        }
        let Some(candidate) = box_at_mut(&mut root, candidate_path) else {
            return false;
        };
        let mut generated: NodeMap<Rect> = NodeMap::default();
        let mut inline_nodes: NodeSet = NodeSet::default();
        let mut detached: Vec<(Rect, f32, f32)> = Vec::new();
        drop(g_remove);
        let g_walk = FtSubGuard::new(ft_prof, 6);
        let mut walked_nodes = NodeBitset::empty_like(new_nodes);
        // The shape check is folded into this walk, so the candidate subtree
        // is traversed once instead of once for the precheck and once to walk.
        if walk_new_row(
            candidate,
            &text_ink,
            &mut tree.boxes,
            &mut tree.metrics,
            &mut generated,
            &mut inline_nodes,
            &mut detached,
            true,
            Some(&mut tree.last_changed_metrics),
            Some(&mut walked_nodes),
            rigid_children,
        )
        .is_none()
        {
            return false;
        }
        drop(g_walk);
        let g_gen = FtSubGuard::new(ft_prof, 7);
        for (node, g) in generated {
            if inline_nodes.contains(&node) {
                if let Some(r) = tree.boxes.get_mut(&node) {
                    *r = r.union(&g);
                } else {
                    tree.boxes.insert(node, g);
                }
            } else {
                tree.boxes.entry(node).or_insert(g);
            }
        }
        drop(g_gen);
        let g_metrics = FtSubGuard::new(ft_prof, 8);
        for pref in prefixes.iter().skip(1) {
            let m = {
                let Some(b) = box_at(&root, pref) else { return false };
                match box_metrics_recompute(b, &text_ink, &tree.metrics) {
                    Some(m) => m,
                    None => return false,
                }
            };
            let b = box_at(&root, pref).unwrap();
            let Some(n) = b.node else { return false };
            tree.metrics.insert(n, m);
            tree.boxes.insert(n, b.rect);
            tree.last_changed_metrics.insert(n);
        }
        drop(g_metrics);
        let g_paint = FtSubGuard::new(ft_prof, 9);
        for pref in &prefixes {
            if let Some(b) = box_at_mut(&mut root, pref) {
                recompute_paint_box(b, &text_ink);
            }
        }
        drop(g_paint);
        FINISH_TREE_CHANGED_MARK_PASSES_REMOVED.with(|c| c.set(c.get() + 1));
        let g_overflow = FtSubGuard::new(ft_prof, 11);
        // A clipping candidate whose own box did not change and holds no
        // out-of-flow box cannot extend the document's scroll bounds; keep
        // the previous content size instead of a full root overflow walk.
        let skip_overflow = !prepatched_refreshed
            && box_at(&root, candidate_path)
                .is_some_and(|b| b.style.clips_children() && !box_has_out_of_flow(b));
        if !skip_overflow {
            let mut content_w = root.rect.right();
            let mut content_h = root.rect.bottom();
            overflow_walk(&root, &mut content_w, &mut content_h, None);
            tree.content_size =
                Size::new(content_w.max(tree.viewport.w), content_h.max(tree.viewport.h));
            tree.finish_tree_incremental_overflow_passes += 1;
        }
        drop(g_overflow);
        true
    })();
    let g_tail = FtSubGuard::new(ft_prof, 13);
    tree.root = Some(root);
    if !ok {
        return false;
    }
    tree.finish_tree_incremental_calls += 1;
    if ok {
        tree.prepatched_transforms.clear();
    }
    drop(g_tail);
    true
}

fn finish_tree_table_append(
    tree: &mut LayoutTree,
    doc: &Document,
    info: TableAppendFast,
) -> bool {
    if tree.root.is_none() {
        return false;
    }
    let mut root = tree.root.take().unwrap();
    let ok = (|| -> bool {
        let table_box = match box_at(&root, &info.table_path) {
            Some(b) => b,
            None => return false,
        };
        if table_box.clip
            || table_box.style.clips_children()
            || table_box.style.transform.is_some()
        {
            return false;
        }
        let rows_start = info.rows_start;
        let total_rows = table_box.children.len();
        if rows_start >= total_rows {
            return false;
        }
        let mut new_nodes = HashSet::new();
        let mut row_parents = HashSet::new();
        for i in rows_start..total_rows {
            let b = &table_box.children[i];
            if !new_row_box_ok(b) {
                return false;
            }
            collect_subtree_nodes(b, &mut new_nodes);
            if let Some(n) = b.node {
                if let Some(p) = doc.parent(n) {
                    let tag = doc.tag_name(p);
                    if matches!(tag, "tbody" | "thead" | "tfoot") {
                        row_parents.insert(p);
                    }
                }
            }
        }
        let mut prefixes = Vec::new();
        let mut p = info.table_path.clone();
        prefixes.push(p.clone());
        while !p.is_empty() {
            p.pop();
            prefixes.push(p.clone());
        }
        let mut path_nodes = HashSet::new();
        for pref in &prefixes {
            let b = match box_at(&root, pref) {
                Some(b) => b,
                None => return false,
            };
            if b.pseudo.is_some()
                || b.kind == LayoutKind::Text
                || b.style.transform.is_some()
                || b.node.is_none()
            {
                return false;
            }
            if let Some(n) = b.node {
                path_nodes.insert(n);
            }
        }
        let text_ink = build_text_ink_sparse(&tree.texts);
        FINISH_TREE_TEXT_LOOKUPS_SAVED.with(|c| c.set(c.get() + tree.texts.len() as u64));
        let mut fresh = new_nodes.clone();
        fresh.extend(info.old_removed_nodes.iter().copied());
        for n in &fresh {
            tree.boxes.remove(n);
            tree.metrics.remove(n);
        }
        let mut generated: NodeMap<Rect> = NodeMap::default();
        let mut inline_nodes: NodeSet = NodeSet::default();
        let mut detached: Vec<(Rect, f32, f32)> = Vec::new();
        for i in rows_start..total_rows {
            let mut rp = info.table_path.clone();
            rp.push(i);
            let b = match box_at_mut(&mut root, &rp) {
                Some(b) => b,
                None => return false,
            };
            let _ = walk_new_row(
                b,
                &text_ink,
                &mut tree.boxes,
                &mut tree.metrics,
                &mut generated,
                &mut inline_nodes,
                &mut detached,
                false,
                None,
                None,
                None,
            );
        }
        for (node, g) in generated {
            if inline_nodes.contains(&node) {
                if let Some(r) = tree.boxes.get_mut(&node) {
                    *r = r.union(&g);
                } else {
                    tree.boxes.insert(node, g);
                }
            } else {
                tree.boxes.entry(node).or_insert(g);
            }
        }
        for parent in row_parents {
            let mut union: Option<Rect> = None;
            for c in doc.children(parent) {
                if let Some(r) = tree.boxes.get(c) {
                    union = Some(match union {
                        Some(u) => u.union(r),
                        None => *r,
                    });
                }
            }
            if let Some(r) = union {
                tree.boxes.insert(parent, r);
            }
        }
        for path in &info.shifted {
            if let Some(b) = box_at_mut(&mut root, path) {
                recompute_paint_tree(b, &text_ink);
            }
        }
        for n in &info.shift_nodes {
            if info.stay_nodes.contains(n) {
                continue;
            }
            if let Some(r) = tree.boxes.get_mut(n) {
                r.y += info.delta;
            }
            if let Some(m) = tree.metrics.get_mut(n) {
                m.border_box.y += info.delta;
            }
        }
        for pref in &prefixes {
            let m = {
                let b = match box_at(&root, pref) {
                    Some(b) => b,
                    None => return false,
                };
                match box_metrics_recompute(b, &text_ink, &tree.metrics) {
                    Some(m) => m,
                    None => return false,
                }
            };
            let b = box_at(&root, pref).unwrap();
            let n = match b.node {
                Some(n) => n,
                None => return false,
            };
            tree.metrics.insert(n, m);
            tree.boxes.insert(n, b.rect);
        }
        for pref in &prefixes {
            if let Some(b) = box_at_mut(&mut root, pref) {
                recompute_paint_box(b, &text_ink);
            }
        }
        for n in &fresh {
            tree.last_changed_metrics.insert(*n);
        }
        for n in &info.shift_nodes {
            if !info.stay_nodes.contains(n) {
                tree.last_changed_metrics.insert(*n);
            }
        }
        for pref in &prefixes {
            if let Some(b) = box_at(&root, pref) {
                if let Some(n) = b.node {
                    tree.last_changed_metrics.insert(n);
                }
            }
        }
        let mut content_w = root.rect.right();
        let mut content_h = root.rect.bottom();
        overflow_walk(&root, &mut content_w, &mut content_h, None);
        tree.content_size =
            Size::new(content_w.max(tree.viewport.w), content_h.max(tree.viewport.h));
        true
    })();
    tree.root = Some(root);
    if !ok {
        return false;
    }
    tree.finish_tree_incremental_calls += 1;
    tree.finish_tree_incremental_overflow_passes += 1;
    true
}

fn finish_tree(tree: &mut LayoutTree, doc: &Document) {
    let _prof = profile_guard("finish_tree");
    let finish_started = Instant::now();
    let ft_prof = profile_finish_sub_on();
    // One post-order walk does the four full-tree jobs together: scrollable
    // overflow bounds, transformed per-node boxes, script-visible metrics,
    // and per-subtree paint bounds. Each used to get its own full walk.
    #[allow(clippy::too_many_arguments)]
    fn walk(
        b: &mut LayoutBox,
        text_ink: &TextInk,
        boxes: &mut NodeMap<Rect>,
        generated: &mut NodeMap<Rect>,
        own_inline: &mut NodeSet,
        out: &mut NodeMap<ElementMetrics>,
        detached: &mut Vec<(Rect, f32, f32)>,
        boxes_xf: Option<veyra_css::style::Transform2D>,
        boxes_active: bool,
        ovf_xf: Option<veyra_css::style::Transform2D>,
        ovf_active: bool,
        content_w: &mut f32,
        content_h: &mut f32,
        grid_tracks: &mut NodeMap<GridTracks>,
        counters: &mut (u64, u64),
    ) -> (f32, f32, Rect) {
        let local_tf = box_transform(b);
        if b.pseudo.is_none() {
            if let (Some(node), Some(gt)) = (b.node, b.grid_tracks.as_ref()) {
                grid_tracks.insert(node, gt.clone());
            }
        }
        let next_boxes_xf = match (boxes_xf, local_tf) {
            (Some(p), Some(l)) => Some(p.multiply(&l)),
            (p, l) => l.or(p),
        };
        let mut next_ovf_xf = ovf_xf;
        let mut ovf_children = false;
        if ovf_active && b.style.position != Position::Fixed {
            next_ovf_xf = match (ovf_xf, local_tf) {
                (Some(p), Some(l)) => Some(p.multiply(&l)),
                (p, l) => l.or(p),
            };
            let rect = match &next_ovf_xf {
                Some(t) => transform_rect(b.rect, t),
                None => b.rect,
            };
            *content_w = content_w.max(rect.right() + b.margin.right);
            *content_h = content_h.max(rect.bottom() + b.margin.bottom);
            ovf_children = !(b.clip && b.tag != "html" && b.tag != "body");
        }
        let boxes_child_active = boxes_active
            && !(b.pseudo.is_some() && b.style.position.is_out_of_flow());
        if boxes_child_active {
            let rect = match &next_boxes_xf {
                Some(t) => transform_rect(b.rect, t),
                None => b.rect,
            };
            if let Some(node) = b.node {
                if b.kind != LayoutKind::Text {
                    if b.pseudo.is_some() {
                        generated
                            .entry(node)
                            .and_modify(|r| *r = r.union(&rect))
                            .or_insert(rect);
                    } else {
                        if b.kind == LayoutKind::Inline {
                            own_inline.insert(node);
                        }
                        counters.1 += 1;
                        boxes
                            .entry(node)
                            .and_modify(|r| *r = r.union(&rect))
                            .or_insert(rect);
                    }
                }
            }
        }
        let pad = b.padding_box();
        let mut right = pad.right();
        let mut bottom = pad.bottom();
        let mut paint_r = b.rect;
        if let Some(n) = b.node {
            counters.0 += 1;
            if let Some((tr, tb, t)) = text_ink.get(&n) {
                right = right.max(*tr);
                bottom = bottom.max(*tb);
                paint_r = paint_r.union(t);
            }
        }
        if b.style.transform.is_some() {
            paint_r = Rect::new(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
        }
        for sh in &b.style.box_shadows {
            if sh.inset {
                continue;
            }
            let reach = sh.x.abs().max(sh.y.abs()) + sh.spread + sh.blur * 1.5;
            paint_r = Rect::new(
                paint_r.x - reach,
                paint_r.y - reach,
                paint_r.w + reach * 2.0,
                paint_r.h + reach * 2.0,
            );
        }
        for c in &mut b.children {
            let (cr, cb, cpb) = walk(
                c,
                text_ink,
                boxes,
                generated,
                own_inline,
                out,
                detached,
                next_boxes_xf,
                boxes_child_active,
                next_ovf_xf,
                ovf_children,
                content_w,
                content_h,
                grid_tracks,
                counters,
            );
            match c.abs_cb {
                Some(cb_rect) => detached.push((cb_rect, cr, cb)),
                None => {
                    right = right.max(cr);
                    bottom = bottom.max(cb);
                }
            }
            paint_r = paint_r.union(&cpb);
        }
        let mut i = 0;
        while i < detached.len() {
            let (cb, r, bo) = detached[i];
            let same_cb = (cb.x - pad.x).abs() < 0.5
                && (cb.y - pad.y).abs() < 0.5
                && (cb.w - pad.w).abs() < 0.5
                && (cb.h - pad.h).abs() < 0.5;
            if same_cb {
                right = right.max(r);
                bottom = bottom.max(bo);
                detached.remove(i);
            } else {
                i += 1;
            }
        }
        let (end_r, end_b) = if b.style.clips_children() {
            (
                if right > pad.right() + 0.5 { b.padding.right } else { 0.0 },
                if bottom > pad.bottom() + 0.5 { b.padding.bottom } else { 0.0 },
            )
        } else {
            (0.0, 0.0)
        };
        if b.pseudo.is_none() && b.kind != LayoutKind::Text {
            if let Some(node) = b.node {
                let scroll = Size::new(
                    (right - pad.x + end_r).max(pad.w).max(0.0),
                    (bottom - pad.y + end_b).max(pad.h).max(0.0),
                );
                out.entry(node)
                    .and_modify(|m| {
                        m.border_box = m.border_box.union(&b.rect);
                        m.scroll.w = m.scroll.w.max(scroll.w);
                        m.scroll.h = m.scroll.h.max(scroll.h);
                    })
                    .or_insert(ElementMetrics { border_box: b.rect, border: b.border, scroll });
            }
        }
        b.paint_bounds = paint_r;
        (
            (right + end_r).max(b.rect.right()) + b.margin.right,
            (bottom + end_b).max(b.rect.bottom()) + b.margin.bottom,
            paint_r,
        )
    }
    if tree.root.is_none() {
        return;
    }
    let mut boxes: NodeMap<Rect> = std::mem::take(&mut tree.boxes);
    boxes.clear();
    let mut generated: NodeMap<Rect> = NodeMap::default();
    let mut own_inline: NodeSet = NodeSet::default();
    let mut metrics: NodeMap<ElementMetrics> = std::mem::take(&mut tree.metrics);
    metrics.clear();
    let mut detached: Vec<(Rect, f32, f32)> = Vec::new();
    let mut grid_tracks: NodeMap<GridTracks> = std::mem::take(&mut tree.grid_tracks);
    grid_tracks.clear();
    let Some(root) = tree.root.as_mut() else { return };
    let g_text = FtSubGuard::new(ft_prof, 0);
    let text_ink = build_text_ink_dense(&tree.texts);
    FINISH_TREE_LOOKUPS_SAVED.with(|c| c.set(c.get() + tree.texts.len() as u64));
    drop(g_text);
    let mut content_w = root.rect.right();
    let mut content_h = root.rect.bottom();
    let mut counters = (0u64, 0u64);
    let g_walk = FtSubGuard::new(ft_prof, 1);
    walk(
        root,
        &text_ink,
        &mut boxes,
        &mut generated,
        &mut own_inline,
        &mut metrics,
        &mut detached,
        None,
        true,
        None,
        true,
        &mut content_w,
        &mut content_h,
        &mut grid_tracks,
        &mut counters,
    );
    FINISH_TREE_LOOKUPS_SAVED.with(|c| c.set(c.get() + counters.0));
    FINISH_TREE_OWN_MAP_INSERTS_REMOVED.with(|c| c.set(c.get() + counters.1));
    drop(g_walk);
    let g_boxes = FtSubGuard::new(ft_prof, 2);
    tree.grid_tracks = grid_tracks;
    tree.content_size = Size::new(content_w.max(tree.viewport.w), content_h.max(tree.viewport.h));
    // A host's generated boxes are part of its geometry only when it has
    // no box of its own or when it is an inline, whose fragments contain them.
    let mut generated_only: HashSet<NodeId> = HashSet::new();
    for (node, g) in generated {
        if own_inline.contains(&node) {
            if let Some(r) = boxes.get_mut(&node) {
                *r = r.union(&g);
            } else {
                boxes.insert(node, g);
            }
        } else if !boxes.contains_key(&node) {
            boxes.insert(node, g);
            generated_only.insert(node);
        }
    }
    let mut groups: NodeMap<Rect> = NodeMap::default();
    for (node, rect) in &boxes {
        let Some(parent) = doc.parent(*node) else { continue };
        if matches!(doc.tag_name(parent), "tbody" | "thead" | "tfoot")
            && (!boxes.contains_key(&parent) || generated_only.contains(&parent))
        {
            groups.entry(parent).and_modify(|r| *r = r.union(rect)).or_insert(*rect);
        }
    }
    for (node, r) in groups {
        boxes.insert(node, r);
    }
    drop(g_boxes);
    let finish_boxes = boxes.len() as u64;
    let finish_texts = tree.texts.len() as u64;
    tree.boxes = boxes;
    tree.metrics = metrics;
    tree.finish_tree_calls += 1;
    tree.finish_tree_boxes += finish_boxes;
    tree.finish_tree_texts += finish_texts;
    tree.finish_tree_box_passes += 1;
    tree.finish_tree_text_passes += 1;
    let finish_elapsed = finish_started.elapsed();
    tree.finish_tree_ns += finish_elapsed.as_nanos() as u64;
    if PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.get()) == 0 {
        add_layout_sub(6, finish_elapsed.as_nanos() as u64);
    }
}

fn fill_paint_bounds(b: &mut LayoutBox, ink: &NodeMap<Rect>) -> Rect {
    let mut r = b.rect;
    if let Some(n) = b.node {
        if let Some(t) = ink.get(&n) {
            r = r.union(t);
        }
    }
    // A transform can put the box anywhere; keep its whole branch unculled.
    if b.style.transform.is_some() {
        r = Rect::new(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
    }
    for sh in &b.style.box_shadows {
        if sh.inset {
            continue;
        }
        // A blurred shadow fades over three sigma, and sigma is half the blur,
        // so its ink reaches 1.5 blur outside the (spread-grown) box.
        let reach = sh.x.abs().max(sh.y.abs()) + sh.spread + sh.blur * 1.5;
        r = Rect::new(r.x - reach, r.y - reach, r.w + reach * 2.0, r.h + reach * 2.0);
    }
    for c in &mut b.children {
        r = r.union(&fill_paint_bounds(c, ink));
    }
    b.paint_bounds = r;
    r
}

thread_local! {
    /// (box_path calls, box nodes visited) for the current incremental pass.
    static BOX_PATH_STATS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

pub fn reset_box_path_stats() {
    BOX_PATH_STATS.with(|c| c.set((0, 0)));
}

pub fn take_box_path_stats() -> (u64, u64) {
    BOX_PATH_STATS.with(|c| c.replace((0, 0)))
}

fn insert_box_paths(
    b: &LayoutBox,
    path: &mut Vec<usize>,
    cache: &mut NodeMap<Vec<usize>>,
) {
    if let Some(n) = b.node {
        cache.entry(n).or_insert_with(|| path.clone());
    }
    for (i, c) in b.children.iter().enumerate() {
        path.push(i);
        insert_box_paths(c, path, cache);
        path.pop();
    }
}

fn mark_box_path_nodes(
    b: &LayoutBox,
    seen: &mut NodeBitset,
    new_nodes: &mut NodeBitset,
    collect_new: bool,
) {
    if let Some(n) = b.node {
        seen.insert(n);
        if collect_new {
            new_nodes.insert(n);
        }
    }
    for c in b.children.iter() {
        mark_box_path_nodes(c, seen, new_nodes, collect_new);
    }
}

/// Updates cached box paths only where the path changed or the node is new,
/// and returns how many entries were written. A reused child that stayed at
/// the same index keeps its old path without a new Vec allocation.
fn update_box_paths(
    b: &LayoutBox,
    path: &mut Vec<usize>,
    cache: &mut NodeMap<Vec<usize>>,
    seen: &mut NodeBitset,
    new_nodes: &mut NodeBitset,
    collect_new: bool,
    old_box: Option<&LayoutBox>,
) -> u64 {
    let mut updated = 0u64;
    if let Some(n) = b.node {
        seen.insert(n);
        if collect_new {
            new_nodes.insert(n);
        }
        // One hash probe per node: most nodes in a patched subtree are new,
        // so a get-then-insert pair hashed every new node twice.
        match cache.entry(n) {
            std::collections::hash_map::Entry::Occupied(mut o) => {
                if o.get().as_slice() != path.as_slice() {
                    let old = o.get_mut();
                    if old.len() == path.len() {
                        old.copy_from_slice(path);
                    } else {
                        *old = path.clone();
                    }
                    updated += 1;
                }
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(path.clone());
                updated += 1;
            }
        }
    }
    for (i, c) in b.children.iter().enumerate() {
        let old_child = old_box.and_then(|o| o.children.get(i));
        if let Some(oc) = old_child {
            if Rc::ptr_eq(&oc.0, &c.0) {
                // Same shared child box at the same index: every cached path
                // below it is already correct, so only record the nodes.
                mark_box_path_nodes(c, seen, new_nodes, collect_new);
                continue;
            }
        }
        path.push(i);
        updated += update_box_paths(
            c,
            path,
            cache,
            seen,
            new_nodes,
            collect_new,
            old_child.map(|oc| &**oc),
        );
        path.pop();
    }
    updated
}

fn rebuild_box_path_cache(tree: &mut LayoutTree) {
    let mut cache = std::mem::take(&mut tree.box_paths);
    cache.clear();
    if let Some(root) = tree.root.as_ref() {
        let mut path = Vec::new();
        insert_box_paths(root, &mut path, &mut cache);
    }
    tree.box_paths = cache;
}

fn box_path(
    _root: &LayoutBox,
    cache: &NodeMap<Vec<usize>>,
    node: NodeId,
) -> Option<Vec<usize>> {
    BOX_PATH_STATS.with(|c| {
        let (calls, visits) = c.get();
        c.set((calls + 1, visits));
    });
    cache.get(&node).cloned()
}

fn box_at<'a>(root: &'a LayoutBox, path: &[usize]) -> Option<&'a LayoutBox> {
    let mut b = root;
    for i in path {
        b = b.children.get(*i)?;
    }
    Some(b)
}

fn box_at_mut<'a>(root: &'a mut LayoutBox, path: &[usize]) -> Option<&'a mut LayoutBox> {
    let mut b = root;
    for i in path {
        b = b.children.get_mut(*i)?;
    }
    Some(b)
}

/// Whether moving this box down by `dy` is exact. A float inside the subtree
/// is fine: it moves with the box, and its containing block keeps its width,
/// so what it pushes around inside the subtree does not change. Relative and
/// sticky boxes are in normal flow, so their offset rides along. An
/// out-of-flow box anchored to a containing block outside the moving subtree
/// stays put, and so does everything inside it: the move must not touch it.
/// What the shift does to an out-of-flow box.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AbsFate {
    /// Its containing block moves, or its bottom edge moves with it: the box
    /// moves down by the delta too.
    Moves,
    /// It stays where it is, and so does everything inside it.
    Stays,
    /// It cannot be proven either way.
    Refuse,
}

fn cb_inside(cb: Rect, root: Rect) -> bool {
    cb.x >= root.x - 0.5
        && cb.y >= root.y - 0.5
        && cb.x + cb.w <= root.x + root.w + 0.5
        && cb.y + cb.h <= root.y + root.h + 0.5
}

/// Boxes the shift moves down by the delta: every following sibling at every
/// level, and the candidate itself. A containing block inside one of them rides
/// down with the shift.
fn cb_in_movers(cb: Rect, movers: &[Rect]) -> bool {
    movers.iter().any(|m| cb_inside(cb, *m))
}

/// A containing block one of the shifted boxes grows: same top-left and width,
/// and its bottom edge moves down by the delta with the box.
fn cb_grown(cb: Rect, grown: &[Rect]) -> bool {
    grown
        .iter()
        .any(|g| (cb.x - g.x).abs() < 0.5 && (cb.y - g.y).abs() < 0.5 && (cb.w - g.w).abs() < 0.5)
}

/// What a shift does to an out-of-flow box, from where its containing block
/// sits: inside a box that moves (so the box moves), on a box whose bottom edge
/// moves with the growth (so a `bottom`-anchored box moves), or on a box that
/// stays exactly as it is (so the box stays, whatever offsets it uses).
fn abs_fate(b: &LayoutBox, movers: &[Rect], grown: &[Rect]) -> AbsFate {
    let Some(cb) = b.abs_cb else { return AbsFate::Refuse };
    if cb_in_movers(cb, movers) {
        return AbsFate::Moves;
    }
    if cb_grown(cb, grown) {
        // Only the bottom edge of that box moved, so a box pinned to it moves
        // and one hung from its top does not.
        if !matches!(b.style.bottom, veyra_css::Length::Auto) {
            return AbsFate::Moves;
        }
        // A percentage size resolves against the containing block height.
        let percent = |l: &veyra_css::Length| matches!(l, veyra_css::Length::Percent(_));
        if percent(&b.style.height) || percent(&b.style.width) {
            return AbsFate::Refuse;
        }
    }
    AbsFate::Stays
}

fn rigid_shift_ok(b: &LayoutBox, movers: &[Rect], grown: &[Rect]) -> bool {
    if b.style.position == Position::Fixed {
        return false;
    }
    if b.style.position == Position::Absolute {
        return match abs_fate(b, movers, grown) {
            // Its containing block moves with the shift, so the box and what is
            // inside it move together.
            AbsFate::Moves => b.children.iter().all(|c| rigid_shift_ok_inner(c)),
            AbsFate::Stays => true,
            // No recorded containing block: nothing to reason from.
            AbsFate::Refuse => {
                if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                    eprintln!("[incremental] not shiftable: <{}> abs with no containing block", b.tag);
                }
                false
            }
        };
    }
    b.children.iter().all(|c| rigid_shift_ok(c, movers, grown))
}

/// Inside an absolutely positioned box that moves: everything laid out inside
/// it moves with it, including a nested out-of-flow box (the moving box is its
/// containing block). A fixed box anchors to the viewport, so it would not
/// move, and it is refused.
fn rigid_shift_ok_inner(b: &LayoutBox) -> bool {
    if b.style.position == Position::Fixed {
        return false;
    }
    b.children.iter().all(|c| rigid_shift_ok_inner(c))
}

/// True when a subtree has no out-of-flow box at all, so shifting it rigidly
/// cannot depend on which containing blocks move. This is the common case and
/// avoids building the mover/grown rectangle lists and checking every box
/// against them.
fn rigid_shift_plain(b: &LayoutBox) -> bool {
    if matches!(b.style.position, Position::Absolute | Position::Fixed) {
        return false;
    }
    b.children.iter().all(|c| rigid_shift_plain(c))
}

fn shift_box_down(b: &mut LayoutBox, dy: f32, movers: &[Rect], grown: &[Rect]) {
    b.rect.y += dy;
    b.content.y += dy;
    if b.paint_bounds.w > 0.0 || b.paint_bounds.h > 0.0 {
        b.paint_bounds.y += dy;
    }
    for c in &mut b.children {
        if c.style.position == Position::Absolute {
            match abs_fate(c, movers, grown) {
                AbsFate::Moves => {}
                // Anchored to a box that stays: it keeps its position, and so
                // does everything inside it.
                AbsFate::Stays | AbsFate::Refuse => continue,
            }
        }
        if c.style.position == Position::Fixed {
            continue;
        }
        shift_box_down(c, dy, movers, grown);
    }
}

/// DOM subtrees of the out-of-flow boxes that stay put inside a moving
/// sibling, so their text does not move with it.
fn collect_unmoved(
    doc: &Document,
    b: &LayoutBox,
    movers: &[Rect],
    grown: &[Rect],
    out: &mut HashSet<NodeId>,
) {
    let stays = match b.style.position {
        Position::Fixed => true,
        Position::Absolute => abs_fate(b, movers, grown) != AbsFate::Moves,
        _ => false,
    };
    if stays {
        if let Some(n) = b.node {
            collect_dom_subtree(doc, n, out);
        }
        return;
    }
    for c in &b.children {
        collect_unmoved(doc, c, movers, grown, out);
    }
}

fn collect_unmoved_bits(
    doc: &Document,
    b: &LayoutBox,
    movers: &[Rect],
    grown: &[Rect],
    out: &mut NodeBitset,
) {
    let stays = match b.style.position {
        Position::Fixed => true,
        Position::Absolute => abs_fate(b, movers, grown) != AbsFate::Moves,
        _ => false,
    };
    if stays {
        if let Some(n) = b.node {
            collect_dom_subtree_bits(doc, n, out);
        }
        return;
    }
    for c in &b.children {
        collect_unmoved_bits(doc, c, movers, grown, out);
    }
}

/// Whether `n` sits inside the document tree (a removed subtree does not).
fn dom_connected(doc: &Document, n: NodeId) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if c == doc.root {
            return true;
        }
        cur = doc.parent(c);
    }
    false
}

fn collect_dom_subtree(doc: &Document, n: NodeId, out: &mut HashSet<NodeId>) {
    out.insert(n);
    for c in doc.children(n) {
        collect_dom_subtree(doc, *c, out);
    }
}

fn collect_dom_subtree_bits(doc: &Document, n: NodeId, out: &mut NodeBitset) {
    out.insert(n);
    for c in doc.children(n) {
        collect_dom_subtree_bits(doc, *c, out);
    }
}

fn collect_hidden_box_nodes(b: &LayoutBox, inherited: bool, out: &mut Vec<NodeId>) {
    let hidden = inherited || b.style.clip_hidden;
    if hidden {
        if let Some(n) = b.node {
            out.push(n);
        }
    }
    for c in &b.children {
        collect_hidden_box_nodes(c, hidden, out);
    }
}

fn subtree_nodes(b: &LayoutBox, out: &mut HashSet<NodeId>) {
    if let Some(n) = b.node {
        out.insert(n);
    }
    for c in &b.children {
        subtree_nodes(c, out);
    }
}

fn subtree_nodes_bits(b: &LayoutBox, out: &mut NodeBitset) {
    if let Some(n) = b.node {
        out.insert(n);
    }
    for c in &b.children {
        subtree_nodes_bits(c, out);
    }
}

/// Reflows one subtree instead of the whole document.
///
/// The dirty box is usually inline, so the smallest box whose height the change
/// can move is the nearest in-flow block container above it; that block is laid
/// out again at its old position and width. If its height changed, every
/// following sibling is shifted down by the delta and each auto-height block
/// ancestor grows, which is exact only when nothing in the shifted boxes is
/// anchored to a containing block that stays put. The caller falls back to
/// `layout_document` for every case this does not prove safe.
/// Number of layout boxes in a box subtree. Counts boxes that came from a
/// cached row/cell layout too: they are still installed in the new subtree.
fn count_layout_boxes(b: &LayoutBox) -> u64 {
    1 + b.children.iter().map(|c| count_layout_boxes(c)).sum::<u64>()
}

/// Reflows the dirty boxes' smallest independent containers in one pass.
/// Each group gets its own block (or table) candidate, so an update inside a
/// stat block or a table does not reflow its siblings or the whole section.
/// Groups are applied in tree order, so a height change in an earlier group
/// moves later candidates before they are laid out.
pub fn relayout_subtree(
    doc: &Document,
    styles: &StyleEngine,
    fonts: &dyn TextMeasure,
    images: &dyn ImageInfo,
    viewport: Size,
    tree: &mut LayoutTree,
    dirty: &[NodeId],
) -> bool {
    let _prof = profile_guard("relayout_subtree");
    let prof_sub = profile_on();
    tree.dirty_roots_collected += dirty.len() as u64;
    tree.dirty_roots_max = tree.dirty_roots_max.max(dirty.len() as u64);
    tree.last_changed_boxes.clear();
    tree.last_changed_texts.clear();
    tree.last_changed_metrics.clear();
    tree.last_damage_full = false;
    tree.last_maps_dirty = false;
    tree.last_maps_full = false;
    tree.laid_paths_this_flush.clear();
    if try_relayout_transform_only(doc, styles, tree, dirty) {
        return true;
    }
    if tree.root.is_none() {
        return relayout_subtree_single(doc, styles, fonts, images, viewport, tree, dirty, true);
    }
    if dirty.is_empty() || tree.viewport != viewport {
        return relayout_subtree_single(doc, styles, fonts, images, viewport, tree, dirty, true);
    }
    let mut any = false;
    let mut work: Vec<NodeId> = dirty.to_vec();
    let mut append_handled = false;
    let mut table_fast: Option<TableAppendFast> = None;
    let table_t = prof_sub.then(Instant::now);
    let mut table_res = try_relayout_table_append(doc, styles, fonts, images, viewport, tree, &work);
    if table_res.is_none() {
        table_res = try_relayout_table_columns_append(doc, styles, fonts, images, viewport, tree, &work);
    }
    if let Some(t) = table_t {
        add_layout_sub(4, t.elapsed().as_nanos() as u64);
    }
    if let Some((handled, boxes_built, fast)) = table_res {
        work.retain(|n| !handled.contains(n));
        tree.boxes_laid += boxes_built;
        tree.boxes_laid_max = tree.boxes_laid_max.max(boxes_built);
        tree.layout_frames += 1;
        append_handled = true;
        table_fast = fast;
        any = true;
    }
    let mut append_incremental_done = false;
    if append_handled {
        let info = table_fast.take();
        if let Some(info) = info {
            if finish_tree_table_append(tree, doc, info) {
                append_incremental_done = true;
            } else {
                tree.last_maps_dirty = true;
            }
        } else {
            tree.last_maps_dirty = true;
        }
    }
    if !append_handled
        && dirty_has_new_table_row(doc, tree.root.as_ref(), &tree.box_paths, dirty)
    {
        tree.table_append_fallbacks += 1;
    }
    if work.is_empty() {
        if any {
            let done = append_incremental_done && !tree.last_maps_dirty;
            if !done {
                tree.last_maps_full = true;
                finish_tree(tree, doc);
                tree.cell_widths.retain(|_, e| tree.boxes.contains_key(&e.node));
                tree.row_layouts.retain(|_, e| tree.boxes.contains_key(&e.node));
                tree.table_geometry.retain(|n, _| tree.boxes.contains_key(n));
            }
        }
        return any;
    }
    let dirty = &work;
    let Some(root) = tree.root.as_ref() else {
        return relayout_subtree_single(doc, styles, fonts, images, viewport, tree, dirty, true);
    };
    let dispatch_guard = LayoutSubGuard::new(prof_sub, 16, 16);
    let mut groups: Vec<(Vec<usize>, Vec<NodeId>)> = Vec::new();
    for n in dirty {
        // A detached node has no box. Check that before searching the box tree,
        // so a detached dirty root never walks every box in the tree.
        if !dom_connected(doc, *n) {
            if doc.is_in_shadow(*n) && !doc.is_shadow_root(*n) {
                return relayout_subtree_single(doc, styles, fonts, images, viewport, tree, dirty, true);
            }
            if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!("[incremental] skip detached <{}> id={:?}", doc.tag_name(*n), doc.attr(*n, "id"));
            }
            continue;
        }
        let mut cur = Some(*n);
        let mut found = None;
        while let Some(c) = cur {
            if let Some(p) = box_path(root, &tree.box_paths, c) {
                found = Some(p);
                break;
            }
            cur = doc.parent(c);
        }
        let Some(path) = found else {
            return relayout_subtree_single(doc, styles, fonts, images, viewport, tree, dirty, true);
        };
        let mut cp = path.clone();
        let candidate_path = loop {
            let b = box_at(root, &cp).unwrap();
            let is_block = (b.kind == LayoutKind::Block && b.style.display == Display::Block)
                || (matches!(b.kind, LayoutKind::Flex | LayoutKind::Grid)
                    && matches!(b.style.display, Display::Flex | Display::Grid));
            let is_table = b.kind == LayoutKind::Table && b.style.display == Display::Table;
            if is_block || is_table {
                if let Some(node) = b.node {
                    if let Some(cur_style) = styles.styles.get(&node) {
                        let geometry_differs = b.style.width != cur_style.width
                            || b.style.height != cur_style.height
                            || b.style.display != cur_style.display
                            || b.style.position != cur_style.position
                            || b.style.float != cur_style.float;
                        if geometry_differs && !cp.is_empty() {
                            let keep_small_width = (b.style.width != cur_style.width
                                || b.style.height != cur_style.height
                                || b.style.display != cur_style.display
                                || b.style.position != cur_style.position
                                || b.style.float != cur_style.float)
                                && small_width_candidate_ok(b, cur_style)
                                && {
                                    let parent_path = &cp[..cp.len() - 1];
                                    box_at(root, parent_path).is_some_and(|p| {
                                        p.kind == LayoutKind::Block
                                            && p.style.display == Display::Block
                                            && p.style.text_align.resolve(p.style.direction == Direction::Rtl)
                                                != TextAlign::WebkitCenter
                                    })
                                };
                            if !keep_small_width {
                                cp.pop();
                                continue;
                            }
                        }
                    }
                }
                break cp.clone();
            }
            if cp.is_empty() {
                return relayout_subtree_single(doc, styles, fonts, images, viewport, tree, dirty, true);
            }
            cp.pop();
        };
        if let Some((_, nodes)) = groups.iter_mut().find(|(p, _)| *p == candidate_path) {
            nodes.push(*n);
        } else {
            groups.push((candidate_path, vec![*n]));
        }
    }
    if groups.is_empty() && !append_handled {
        // Every dirty root was detached from the document, so no layout box can
        // change. Keep the cached tree instead of falling back to a full pass.
        tree.last_single_unchanged = true;
        return true;
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    let mut merged: Vec<(Vec<usize>, Vec<NodeId>)> = Vec::new();
    for (cp, nodes) in groups {
        if let Some((_, out)) = merged.iter_mut().find(|(p, _)| cp.starts_with(p)) {
            out.extend(nodes);
        } else {
            merged.push((cp, nodes));
        }
    }
    dispatch_guard.finish();
    // Two or more candidates that are direct children of the same
    // auto-height flex/grid container share that container as one candidate,
    // so they lay out once. A single candidate keeps its inner target.
    let mut flex_counts: Vec<(Vec<usize>, usize)> = Vec::new();
    for (cp, _) in &merged {
        if cp.is_empty() { continue; }
        let pp = &cp[..cp.len() - 1];
        if box_at(root, pp).is_some_and(|p| {
            matches!(p.kind, LayoutKind::Flex | LayoutKind::Grid)
                && matches!(p.style.display, Display::Flex | Display::Grid)
                && p.style.height.is_auto()
        }) {
            if let Some((_, c)) = flex_counts.iter_mut().find(|(q, _)| q == pp) {
                *c += 1;
            } else {
                flex_counts.push((pp.to_vec(), 1));
            }
        }
    }
    let mut work: Vec<(Vec<usize>, Vec<NodeId>)> = Vec::new();
    let mut flex_pos: Vec<(Vec<usize>, usize)> = Vec::new();
    for (cp, nodes) in merged {
        if !cp.is_empty() {
            let pp = cp[..cp.len() - 1].to_vec();
            if flex_counts.iter().any(|(q, c)| *q == pp && *c >= 2) {
                if let Some((_, idx)) = flex_pos.iter().find(|(q, _)| *q == pp) {
                    work[*idx].1.extend(nodes);
                } else {
                    flex_pos.push((pp.clone(), work.len()));
                    work.push((pp, nodes));
                }
                continue;
            }
        }
        work.push((cp, nodes));
    }
    let mut groups_unchanged = true;
    for (_, nodes) in work {
        // Prefer the inner candidate when it can be proven exact in place
        // (same box, or a delta absorbed by a definite-height ancestor). Only
        // promote to a flex ancestor when the inner layout cannot be accepted;
        // this keeps zero-height-change updates from reflowing a large flex
        // container such as YouTube's `ytd-page-manager`.
        let accepted = if relayout_subtree_single(doc, styles, fonts, images, viewport, tree, &nodes, false) {
            true
        } else {
            relayout_subtree_single(doc, styles, fonts, images, viewport, tree, &nodes, true)
        };
        if !accepted {
            return false;
        }
        groups_unchanged &= tree.last_single_unchanged;
        any = true;
    }
    if any {
        let mut done = false;
        if append_handled {
            done = append_incremental_done && groups_unchanged && !tree.last_maps_dirty;
        } else if groups_unchanged {
            tree.finish_tree_skipped += 1;
            done = true;
        }
        if !done {
            tree.last_maps_full = true;
            finish_tree(tree, doc);
            tree.cell_widths.retain(|_, e| tree.boxes.contains_key(&e.node));
            tree.row_layouts.retain(|_, e| tree.boxes.contains_key(&e.node));
            tree.table_geometry.retain(|n, _| tree.boxes.contains_key(n));
        }
    }
    any
}

fn dirty_has_new_table_row(
    doc: &Document,
    root: Option<&LayoutBox>,
    cache: &NodeMap<Vec<usize>>,
    dirty: &[NodeId],
) -> bool {
    let Some(root) = root else { return false };
    for n in dirty {
        let mut cur = Some(*n);
        let mut tr = None;
        while let Some(c) = cur {
            if doc.is_element(c) && doc.tag_name(c).eq_ignore_ascii_case("tr") {
                tr = Some(c);
                break;
            }
            cur = doc.parent(c);
        }
        let Some(tr) = tr else { continue };
        if box_path(root, cache, tr).is_some() {
            continue;
        }
        let mut t = doc.parent(tr);
        while let Some(p) = t {
            if doc.is_element(p) && doc.tag_name(p).eq_ignore_ascii_case("table") {
                if box_path(root, cache, p).is_some() {
                    return true;
                }
                return false;
            }
            t = doc.parent(p);
        }
    }
    false
}

fn dom_within(doc: &Document, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(p) = doc.parent(node) else {
            return false;
        };
        node = p;
    }
}

struct TableAppendFast {
    table_path: Vec<usize>,
    table_node: NodeId,
    delta: f32,
    old_removed_nodes: HashSet<NodeId>,
    rows_start: usize,
    heights: Vec<Vec<usize>>,
    shifted: Vec<Vec<usize>>,
    shift_nodes: HashSet<NodeId>,
    stay_nodes: HashSet<NodeId>,
}

fn try_relayout_table_append(
    doc: &Document,
    styles: &StyleEngine,
    fonts: &dyn TextMeasure,
    images: &dyn ImageInfo,
    viewport: Size,
    tree: &mut LayoutTree,
    dirty: &[NodeId],
) -> Option<(Vec<NodeId>, u64, Option<TableAppendFast>)> {
    if dirty.is_empty() || tree.viewport != viewport {
        return None;
    }
    let root = tree.root.as_ref()?;
    let mut table_node: Option<NodeId> = None;
    let mut new_rows: Vec<NodeId> = Vec::new();
    let mut handled: Vec<NodeId> = Vec::new();
    for n in dirty {
        let mut cur = Some(*n);
        let mut tr = None;
        while let Some(c) = cur {
            if doc.is_element(c) && doc.tag_name(c).eq_ignore_ascii_case("tr") {
                tr = Some(c);
                break;
            }
            cur = doc.parent(c);
        }
        let Some(tr) = tr else { continue };
        if box_path(root, &tree.box_paths, tr).is_some() {
            continue;
        }
        let mut t = doc.parent(tr);
        let mut tbl = None;
        while let Some(p) = t {
            if doc.is_element(p) && doc.tag_name(p).eq_ignore_ascii_case("table") {
                tbl = Some(p);
                break;
            }
            t = doc.parent(p);
        }
        let tbl = tbl?;
        if let Some(old) = table_node {
            if old != tbl {
                return None;
            }
        } else {
            table_node = Some(tbl);
        }
        if !new_rows.contains(&tr) {
            new_rows.push(tr);
        }
        handled.push(*n);
    }
    let table_node = table_node?;
    if new_rows.is_empty() {
        return None;
    }
    for n in dirty {
        if !handled.contains(n) && dom_within(doc, *n, table_node) {
            return None;
        }
    }
    let table_path = box_path(root, &tree.box_paths, table_node)?;
    let table_box = box_at(root, &table_path)?;
    if table_box.kind != LayoutKind::Table || !Rc::ptr_eq(&table_box.style, &styles.style_rc(table_node)) {
        return None;
    }
    let old_rows: Vec<NodeId> = table_box
        .children
        .iter()
        .map(|c| if c.kind == LayoutKind::TableRow { c.node } else { None })
        .collect::<Option<Vec<_>>>()?;
    if old_rows.is_empty() {
        return None;
    }
    let table_style = table_box.style.clone();
    if !table_style.height.is_auto()
        || table_style.position != Position::Static
        || table_style.float != Float::None
        || table_style.transform.is_some()
        || table_style.opacity < 0.999
    {
        return None;
    }
    if table_box.clip {
        return None;
    }
    let old_h = table_box.rect.h;
    let old_content_h = table_box.content.h;
    let content = table_box.content;
    let old_row_rects: Vec<Rect> = table_box.children.iter().map(|c| c.rect).collect();
    let mut inherited_clip = false;
    {
        let mut cur = root;
        for &i in &table_path {
            inherited_clip |= cur.style.clip_hidden;
            cur = &cur.children[i];
        }
        inherited_clip |= cur.style.clip_hidden;
    }
    let rows_start = if table_style.border_collapse {
        old_rows.len() - 1
    } else {
        old_rows.len()
    };
    let mut hidden_removed = Vec::new();
    if rows_start < old_rows.len() {
        collect_hidden_box_nodes(&table_box.children[rows_start], inherited_clip, &mut hidden_removed);
    }
    let mut old_removed_nodes = HashSet::new();
    if rows_start < old_rows.len() {
        collect_dom_subtree(doc, old_rows[rows_start], &mut old_removed_nodes);
    }

    let mut cell_widths = std::mem::take(&mut tree.cell_widths);
    let mut row_layouts = std::mem::take(&mut tree.row_layouts);
    let mut line_cache = std::mem::take(&mut tree.line_cache);
    let mut table_geometry = std::mem::take(&mut tree.table_geometry);
    let result = (|| -> Option<(Vec<NodeId>, u64, Option<TableAppendFast>)> {
        let mut engine = Engine {
            doc,
            styles,
            fonts,
            images,
            viewport,
            texts: Vec::new(),
            text_index: Default::default(),
            images_out: Vec::new(),
            cb_stack: Vec::new(),
            measuring: 0,
            depth: 0,
            active_floats: Vec::new(),
            bfc_float_bottoms: Vec::new(),
            pending_indent: 0.0,
            suppress_auto_margins: false,
            fitting_buttons: Vec::new(),
            cell_border: None,
            atomic_cache: HashMap::new(),
            flex_baselines: HashMap::new(),
            base_url_cache: std::cell::OnceCell::new(),
            img_size_cache: std::cell::RefCell::new(HashMap::new()),
            inline_cb_w: None,
            max_content_cache: HashMap::new(),
            min_content_cache: HashMap::new(),
            cell_widths: &mut cell_widths,
            cell_hits: 0,
            cell_misses: 0,
            row_layouts: &mut row_layouts,
            table_geometry: &mut table_geometry,
            row_hits: 0,
            row_misses: 0,
            line_cache: &mut line_cache,
            line_cache_on: std::env::var_os("VEYRA_NO_LINE_CACHE").is_none(),
            table_rows_cache: std::cell::RefCell::new(HashMap::new()),
            table_cache_epoch: std::cell::Cell::new(u64::MAX),
            marker_index_cache: std::cell::RefCell::new(HashMap::new()),
            marker_cache_epoch: std::cell::Cell::new(u64::MAX),
            icb_w: viewport.w,
            debug_grid: false,
            pending_subgrid: None,
        grid_tracks_out: NodeMap::default(),
            subgrid_row_results: HashMap::new(),
            scroll: Point::new(0.0, 0.0),
            anchors: HashMap::new(),
            style_override: None,
        };
        let cached = engine.table_rows(table_node);
        if !cached.captions.is_empty() {
            return None;
        }
        let rows = &cached.rows;
        if rows.len() <= old_rows.len() {
            return None;
        }
        for i in 0..old_rows.len() {
            if rows[i].0 != Some(old_rows[i]) {
                return None;
            }
        }
        let appended: Vec<NodeId> = rows[old_rows.len()..]
            .iter()
            .map(|(r, _)| *r)
            .collect::<Option<Vec<_>>>()?;
        for r in &appended {
            if !new_rows.contains(r) {
                return None;
            }
        }
        if new_rows.iter().any(|r| !appended.contains(r)) {
            return None;
        }
        for (_, cells) in rows {
            for c in cells {
                if let Some(v) = doc.attr(*c, "rowspan") {
                    if v.trim() != "1" {
                        return None;
                    }
                }
            }
        }
        let ncols = rows
            .iter()
            .map(|(_, cells)| cells.iter().map(|c| engine.colspan(*c)).sum::<usize>())
            .max()
            .unwrap_or(1)
            .max(1);
        let spacing = if table_style.border_collapse { 0.0 } else { table_style.border_spacing };
        let border = table_style.border_edges_width();
        let padding = table_style.padding.to_edges(content.w);
        let table_border_x = content.x - padding.left - border.left;
        let table_border_y = content.y - padding.top - border.top;
        let table_border_box_w = content.w + padding.horizontal() + border.horizontal();
        let collapse = if table_style.border_collapse {
            Some(engine.collapse_model(&table_style, rows, ncols))
        } else {
            None
        };
        let outer_half = collapse
            .as_ref()
            .map(|m| (m.v_width[0] + m.v_width[ncols]) / 2.0)
            .unwrap_or(0.0);
        let avail = if collapse.is_some() {
            (table_border_box_w - outer_half).max(0.0)
        } else {
            (content.w - spacing * (ncols + 1) as f32).max(0.0)
        };
        let geom = engine.table_geometry.get(&table_node)?.clone();
        if geom.collapse != table_style.border_collapse
            || (geom.spacing - spacing).abs() > 0.01
            || geom.col_w.len() != ncols
        {
            return None;
        }
        let cell_rows = engine.table_cell_grid(rows, ncols);
        let cells: Vec<TableCellPos> = cell_rows.iter().flatten().copied().collect();
        let new_col_w = engine.table_col_widths_for_append(
            table_node,
            &table_style,
            rows,
            &cells,
            ncols,
            avail,
            collapse.as_ref(),
        );
        if new_col_w.len() != geom.col_w.len()
            || new_col_w.iter().zip(&geom.col_w).any(|(a, b)| (a - b).abs() > 0.05)
        {
            return None;
        }
        let new_vw = collapse
            .as_ref()
            .map(|m| m.v_width.clone())
            .unwrap_or_default();
        if new_vw.len() != geom.v_width.len()
            || new_vw.iter().zip(&geom.v_width).any(|(a, b)| (a - b).abs() > 0.01)
        {
            return None;
        }
        let depth = table_path.len() as u32 + 1;
        let mut row_y = if rows_start < old_rows.len() {
            old_row_rects[rows_start].y
        } else {
            let last = old_row_rects.last().unwrap();
            last.y + last.h + spacing
        };
        let mut new_boxes: Vec<(usize, LayoutBox)> = Vec::new();
        let mut hidden_added = Vec::new();
        let mut boxes_built = 0u64;
        for ri in rows_start..rows.len() {
            let rn = rows[ri].0?;
            let b = engine.layout_row_for_append(
                rn,
                ri,
                &cells,
                &new_col_w,
                spacing,
                collapse.as_ref(),
                content,
                table_border_x,
                row_y,
                depth,
            );
            boxes_built += count_layout_boxes(&b);
            collect_hidden_box_nodes(&b, inherited_clip, &mut hidden_added);
            row_y += b.rect.h + spacing;
            new_boxes.push((ri, b));
        }
        let total_rows = rows.len();
        let mut row_tops: Vec<f32> = old_row_rects[..rows_start].iter().map(|r| r.y).collect();
        let mut row_heights: Vec<f32> = old_row_rects[..rows_start].iter().map(|r| r.h).collect();
        for (ri, b) in &new_boxes {
            if *ri != row_tops.len() {
                return None;
            }
            row_tops.push(b.rect.y);
            row_heights.push(b.rect.h);
        }
        let new_content_h;
        let new_edges;
        if let Some(model) = collapse.as_ref() {
            let last_bottom = *row_tops.last()? + *row_heights.last()?;
            let table_box_h = last_bottom + model.h_line[total_rows].width / 2.0 - table_border_y;
            new_content_h = (table_box_h - border.vertical() - padding.vertical()).max(0.0);
            let mut x_lines = Vec::with_capacity(ncols + 1);
            x_lines.push(table_border_x + model.v_width[0] / 2.0);
            for j in 0..ncols {
                let prev = *x_lines.last().unwrap();
                x_lines.push(prev + new_col_w[j] + if j + 1 < ncols { spacing } else { 0.0 });
            }
            let mut edges = Vec::new();
            for ri in 0..total_rows {
                for (j, spec) in model.row_v[ri].iter().enumerate() {
                    if spec.width <= 0.0 || !spec.style.visible() {
                        continue;
                    }
                    edges.push(CollapsedEdge {
                        rect: Rect::new(
                            x_lines[j] - spec.width / 2.0,
                            row_tops[ri],
                            spec.width,
                            row_heights[ri],
                        ),
                        width: spec.width,
                        color: spec.color,
                        style: spec.style,
                        horizontal: false,
                    });
                }
            }
            for r in 0..=total_rows {
                let spec = model.h_line[r];
                if spec.width <= 0.0 || !spec.style.visible() {
                    continue;
                }
                let left = x_lines[0] - model.v_width[0] / 2.0;
                let right = x_lines[ncols] + model.v_width[ncols] / 2.0;
                let cy = if r == 0 {
                    row_tops[0]
                } else if r == total_rows {
                    row_tops[total_rows - 1] + row_heights[total_rows - 1]
                } else {
                    row_tops[r]
                };
                edges.push(CollapsedEdge {
                    rect: Rect::new(left, cy - spec.width / 2.0, right - left, spec.width),
                    width: spec.width,
                    color: spec.color,
                    style: spec.style,
                    horizontal: true,
                });
            }
            new_edges = edges;
        } else {
            let table_bottom =
                *row_tops.last()? + *row_heights.last()? + spacing;
            new_content_h = (table_bottom - content.y).max(0.0);
            new_edges = Vec::new();
        }
        let new_h = old_h + (new_content_h - old_content_h);
        let delta = new_h - old_h;
        let same_box = delta.abs() < 0.5;
        let mut heights: Vec<Vec<usize>> = Vec::new();
        let mut levels: Vec<(Vec<usize>, usize)> = Vec::new();
        let mut grown: Vec<Rect> = Vec::new();
        let mut shifted: Vec<Vec<usize>> = Vec::new();
        let mut movers: Vec<Rect> = Vec::new();
        let mut shift_nodes: HashSet<NodeId> = HashSet::new();
        let mut stay_nodes: HashSet<NodeId> = HashSet::new();
        {
            let root = tree.root.as_ref().unwrap();
            if !same_box {
                let mut cur = table_path.clone();
                loop {
                    if cur.is_empty() {
                        break;
                    }
                    let parent_path = cur[..cur.len() - 1].to_vec();
                    let parent = box_at(root, &parent_path).unwrap();
                    if matches!(parent.style.position, Position::Absolute | Position::Fixed) {
                        break;
                    }
                    if parent.kind != LayoutKind::Block || parent.style.display != Display::Block {
                        return None;
                    }
                    if parent.style.float != Float::None {
                        return None;
                    }
                    let child_index = *cur.last().unwrap();
                    levels.push((parent_path.clone(), child_index));
                    let auto = parent.style.height.is_auto() && !parent_path.is_empty();
                    if auto {
                        heights.push(parent_path.clone());
                    } else {
                        break;
                    }
                    cur = parent_path;
                }
            }
            if let Some(b) = box_at(root, &table_path) {
                grown.push(b.rect);
                movers.push(b.rect);
            }
            for p in &heights {
                if let Some(b) = box_at(root, p) {
                    grown.push(b.rect);
                }
            }
            for (parent_path, child_index) in &levels {
                let parent = box_at(root, parent_path).unwrap();
                for s in parent.children.iter().skip(child_index + 1) {
                    movers.push(s.rect);
                }
            }
            for (parent_path, child_index) in &levels {
                let parent = box_at(root, parent_path).unwrap();
                for (i, s) in parent.children.iter().enumerate().skip(child_index + 1) {
                    if !rigid_shift_ok(s, &movers, &grown) {
                        return None;
                    }
                    if s.style.clear != Clear::None {
                        return None;
                    }
                    let mut p = parent_path.clone();
                    p.push(i);
                    shifted.push(p);
                }
            }
            for p in &shifted {
                if let Some(b) = box_at(root, p) {
                    if let Some(n) = b.node {
                        collect_dom_subtree(doc, n, &mut shift_nodes);
                    }
                    collect_unmoved(doc, b, &movers, &grown, &mut stay_nodes);
                }
            }
        }
        let root_mut = tree.root.as_mut().unwrap();
        let table_box_mut = box_at_mut(root_mut, &table_path).unwrap();
        table_box_mut.children.truncate(rows_start);
        for (_, b) in new_boxes {
            table_box_mut.children.push(ChildBox::new(b));
        }
        table_box_mut.rect.h = new_h;
        table_box_mut.content.h = new_content_h;
        table_box_mut.collapsed_edges = new_edges;
        for p in &heights {
            if let Some(b) = box_at_mut(root_mut, p) {
                b.rect.h = (b.rect.h + delta).max(0.0);
                b.content.h = (b.content.h + delta).max(0.0);
            }
        }
        for p in &shifted {
            if let Some(b) = box_at_mut(root_mut, p) {
                shift_box_down(b, delta, &movers, &grown);
            }
        }
        if let Some(root_box) = tree.root.as_mut() {
            if let Some(h) = auto_root_height(root_box, viewport.h) {
                let ch = (h - root_box.padding.vertical() - root_box.border.vertical()).max(0.0);
                if (root_box.rect.h - h).abs() > 0.005 {
                    root_box.rect.h = h;
                    root_box.content.h = ch;
                }
            }
        }
        let mut first_text = tree.texts.len();
        let mut removed_owners = Vec::new();
        let mut kept = Vec::with_capacity(tree.texts.len());
        for t in tree.texts.drain(..) {
            let inside = t.node.is_some_and(|n| old_removed_nodes.contains(&n))
                || t.owner.is_some_and(|n| old_removed_nodes.contains(&n));
            if inside {
                first_text = first_text.min(kept.len());
                removed_owners.push(t.owner);
            } else {
                kept.push(t);
            }
        }
        if old_removed_nodes.is_empty() {
            let mut at = kept.len();
            for (i, t) in kept.iter().enumerate() {
                let belongs = t.node.is_some_and(|n| dom_within(doc, n, table_node))
                    || t.owner.is_some_and(|n| dom_within(doc, n, table_node));
                if belongs {
                    at = i + 1;
                }
            }
            first_text = at;
        }
        let inserted_owners: Vec<Option<NodeId>> = engine.texts.iter().map(|t| t.owner).collect();
        kept.splice(first_text..first_text, engine.texts);
        for t in kept.iter_mut() {
            let moves = t.node.is_some_and(|n| shift_nodes.contains(&n))
                || t.owner.is_some_and(|n| shift_nodes.contains(&n));
            let stays = t.node.is_some_and(|n| stay_nodes.contains(&n))
                || t.owner.is_some_and(|n| stay_nodes.contains(&n));
            if moves && !stays {
                let t = make_text_mut(t);
                t.rect.y += delta;
                t.baseline += delta;
            }
        }
        tree.texts = kept;
        if tree.paint_tree_id == 0 {
            tree.paint_tree_id = next_paint_tree_id();
        }
        if tree.paint_edits.len() >= 512 {
            tree.paint_edits.clear();
            tree.paint_tree_id = next_paint_tree_id();
        }
        tree.paint_edits.push(PaintTextEdit {
            at: first_text,
            removed_owners,
            inserted_owners,
            hidden_removed,
            hidden_added,
        });
        let mut first_image = tree.images.len();
        let mut kept = Vec::with_capacity(tree.images.len());
        for im in tree.images.drain(..) {
            if old_removed_nodes.contains(&im.node) {
                first_image = first_image.min(kept.len());
            } else {
                kept.push(im);
            }
        }
        if old_removed_nodes.is_empty() {
            let mut at = kept.len();
            for (i, im) in kept.iter().enumerate() {
                if dom_within(doc, im.node, table_node) {
                    at = i + 1;
                }
            }
            first_image = at;
        }
        for im in kept.iter_mut() {
            if shift_nodes.contains(&im.node) && !stay_nodes.contains(&im.node) {
                im.rect.y += delta;
            }
        }
        kept.splice(first_image..first_image, engine.images_out);
        tree.images = kept;
        if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
            eprintln!(
                "[incremental] table append: rows {}->{} reflowed={} boxes={} h {:.1}->{:.1}",
                old_rows.len(),
                total_rows,
                total_rows - rows_start,
                boxes_built,
                old_h,
                new_h
            );
        }
        {
            for n in &old_removed_nodes {
                tree.last_changed_boxes.insert(*n);
                tree.last_changed_texts.insert(*n);
            }
            for n in &shift_nodes {
                if stay_nodes.contains(n) {
                    continue;
                }
                tree.last_changed_boxes.insert(*n);
                tree.last_changed_texts.insert(*n);
            }
            tree.last_changed_boxes.insert(table_node);
            if let Some(root_box) = tree.root.as_ref() {
                if let Some(table_box) = box_at(root_box, &table_path) {
                    for i in rows_start..table_box.children.len() {
                        if let Some(row) = table_box.children.get(i) {
                            let mut nodes = HashSet::new();
                            collect_subtree_nodes(row, &mut nodes);
                            for n in &nodes {
                                tree.last_changed_boxes.insert(*n);
                                tree.last_changed_texts.insert(*n);
                            }
                            if let Some(n) = row.node {
                                if let Some(p) = doc.parent(n) {
                                    let tag = doc.tag_name(p);
                                    if matches!(tag, "tbody" | "thead" | "tfoot") {
                                        tree.last_changed_boxes.insert(p);
                                    }
                                }
                            }
                        }
                    }
                }
                for p in &heights {
                    if let Some(b) = box_at(root_box, p) {
                        if let Some(n) = b.node {
                            tree.last_changed_boxes.insert(n);
                        }
                    }
                }
                if let Some(n) = root_box.node {
                    tree.last_changed_boxes.insert(n);
                }
            }
        }
        Some((
            handled,
            boxes_built,
            Some(TableAppendFast {
                table_path: table_path.clone(),
                table_node,
                delta,
                old_removed_nodes: old_removed_nodes.clone(),
                rows_start,
                heights: heights.clone(),
                shifted: shifted.clone(),
                shift_nodes: shift_nodes.clone(),
                stay_nodes: stay_nodes.clone(),
            }),
        ))
    })();
    tree.cell_widths = cell_widths;
    tree.row_layouts = row_layouts;
    tree.table_geometry = table_geometry;
    tree.line_cache = line_cache;
    if result.is_some() {
        let mut cache = std::mem::take(&mut tree.box_paths);
        for n in &old_removed_nodes {
            cache.remove(n);
        }
        if let Some(root) = tree.root.as_ref() {
            if let Some(table_box) = box_at(root, &table_path) {
                for i in rows_start..table_box.children.len() {
                    if let Some(row) = table_box.children.get(i) {
                        let mut path = table_path.clone();
                        path.push(i);
                        insert_box_paths(row, &mut path, &mut cache);
                    }
                }
            }
        }
        tree.box_paths = cache;
    }
    result
}

/// Row-append path for the case where the new row changes one or more
/// column widths. Existing rows keep their boxes and unchanged cells; only
/// cells whose columns changed are measured again.
fn try_relayout_table_columns_append(
    doc: &Document,
    styles: &StyleEngine,
    fonts: &dyn TextMeasure,
    images: &dyn ImageInfo,
    viewport: Size,
    tree: &mut LayoutTree,
    dirty: &[NodeId],
) -> Option<(Vec<NodeId>, u64, Option<TableAppendFast>)> {
    if dirty.is_empty() || tree.viewport != viewport {
        return None;
    }
    let root = tree.root.as_ref()?;
    let mut table_node: Option<NodeId> = None;
    let mut new_rows: Vec<NodeId> = Vec::new();
    let mut handled: Vec<NodeId> = Vec::new();
    for n in dirty {
        let mut cur = Some(*n);
        let mut tr = None;
        while let Some(c) = cur {
            if doc.is_element(c) && doc.tag_name(c).eq_ignore_ascii_case("tr") {
                tr = Some(c);
                break;
            }
            cur = doc.parent(c);
        }
        let Some(tr) = tr else { continue };
        if box_path(root, &tree.box_paths, tr).is_some() {
            continue;
        }
        let mut t = doc.parent(tr);
        let mut tbl = None;
        while let Some(p) = t {
            if doc.is_element(p) && doc.tag_name(p).eq_ignore_ascii_case("table") {
                tbl = Some(p);
                break;
            }
            t = doc.parent(p);
        }
        let tbl = tbl?;
        if let Some(old) = table_node {
            if old != tbl {
                return None;
            }
        } else {
            table_node = Some(tbl);
        }
        if !new_rows.contains(&tr) {
            new_rows.push(tr);
        }
        handled.push(*n);
    }
    let table_node = table_node?;
    if new_rows.is_empty() {
        return None;
    }
    for n in dirty {
        if !handled.contains(n) && dom_within(doc, *n, table_node) {
            return None;
        }
    }
    let table_path = box_path(root, &tree.box_paths, table_node)?;
    let table_box = box_at(root, &table_path)?;
    if table_box.kind != LayoutKind::Table || !Rc::ptr_eq(&table_box.style, &styles.style_rc(table_node)) {
        return None;
    }
    let old_rows: Vec<NodeId> = table_box
        .children
        .iter()
        .map(|c| if c.kind == LayoutKind::TableRow { c.node } else { None })
        .collect::<Option<Vec<_>>>()?;
    if old_rows.is_empty() {
        return None;
    }
    let table_style = table_box.style.clone();
    if !table_style.height.is_auto()
        || table_style.position != Position::Static
        || table_style.float != Float::None
        || table_style.transform.is_some()
        || table_style.opacity < 0.999
        || !table_style.border_collapse
    {
        return None;
    }
    if table_box.clip {
        return None;
    }
    if !table_box.collapsed_edges.is_empty() && !table_style.border_collapse {
        return None;
    }
    let old_h = table_box.rect.h;
    let old_content_h = table_box.content.h;
    let content = table_box.content;
    let old_row_rects: Vec<Rect> = table_box.children.iter().map(|c| c.rect).collect();
    let mut inherited_clip = false;
    {
        let mut cur = root;
        for &i in &table_path {
            inherited_clip |= cur.style.clip_hidden;
            cur = &cur.children[i];
        }
        inherited_clip |= cur.style.clip_hidden;
    }
    // Existing table images make the splice ambiguous; the caller keeps the
    // full table path for them. This path handles the plain text cells.
    if tree
        .images
        .iter()
        .any(|im| dom_within(doc, im.node, table_node))
    {
        return None;
    }
    let mut node_to_cell: HashMap<NodeId, NodeId> = HashMap::new();
    for row_box in &table_box.children {
        for cell_box in &row_box.children {
            if let Some(cn) = cell_box.node {
                let mut stack = vec![cn];
                while let Some(n) = stack.pop() {
                    node_to_cell.insert(n, cn);
                    for c in doc.children(n) {
                        stack.push(*c);
                    }
                }
            }
        }
    }
    let mut cell_old_texts: HashMap<NodeId, Vec<TextFragment>> = HashMap::new();
    let mut old_table_texts: Vec<TextFragment> = Vec::new();
    let mut first_table_text: Option<usize> = None;
    let mut last_table_text: Option<usize> = None;
    for (i, t) in tree.texts.iter().enumerate() {
        let inside = t.node.is_some_and(|n| dom_within(doc, n, table_node))
            || t.owner.is_some_and(|n| dom_within(doc, n, table_node));
        if !inside {
            continue;
        }
        if first_table_text.is_none() {
            first_table_text = Some(i);
        }
        last_table_text = Some(i);
        let cell = t
            .owner
            .and_then(|n| node_to_cell.get(&n).copied())
            .or_else(|| t.node.and_then(|n| node_to_cell.get(&n).copied()))?;
        cell_old_texts.entry(cell).or_default().push((**t).clone());
        old_table_texts.push((**t).clone());
    }
    let first_text_index = first_table_text?;
    if old_table_texts.len() != last_table_text? - first_text_index + 1 {
        return None;
    }
    let mut hidden_removed_all = Vec::new();
    collect_hidden_box_nodes(table_box, inherited_clip, &mut hidden_removed_all);
    let mut old_table_nodes: HashSet<NodeId> = HashSet::new();
    subtree_nodes(table_box, &mut old_table_nodes);

    let mut cell_widths = std::mem::take(&mut tree.cell_widths);
    let mut row_layouts = std::mem::take(&mut tree.row_layouts);
    let mut line_cache = std::mem::take(&mut tree.line_cache);
    let mut table_geometry = std::mem::take(&mut tree.table_geometry);
    let result = (|| -> Option<(Vec<NodeId>, u64, Option<TableAppendFast>)> {
        let mut engine = Engine {
            doc,
            styles,
            fonts,
            images,
            viewport,
            texts: Vec::new(),
            text_index: Default::default(),
            images_out: Vec::new(),
            cb_stack: Vec::new(),
            measuring: 0,
            depth: 0,
            active_floats: Vec::new(),
            bfc_float_bottoms: Vec::new(),
            pending_indent: 0.0,
            suppress_auto_margins: false,
            fitting_buttons: Vec::new(),
            cell_border: None,
            atomic_cache: HashMap::new(),
            flex_baselines: HashMap::new(),
            base_url_cache: std::cell::OnceCell::new(),
            img_size_cache: std::cell::RefCell::new(HashMap::new()),
            inline_cb_w: None,
            max_content_cache: HashMap::new(),
            min_content_cache: HashMap::new(),
            cell_widths: &mut cell_widths,
            cell_hits: 0,
            cell_misses: 0,
            row_layouts: &mut row_layouts,
            table_geometry: &mut table_geometry,
            row_hits: 0,
            row_misses: 0,
            line_cache: &mut line_cache,
            line_cache_on: std::env::var_os("VEYRA_NO_LINE_CACHE").is_none(),
            table_rows_cache: std::cell::RefCell::new(HashMap::new()),
            table_cache_epoch: std::cell::Cell::new(u64::MAX),
            marker_index_cache: std::cell::RefCell::new(HashMap::new()),
            marker_cache_epoch: std::cell::Cell::new(u64::MAX),
            icb_w: viewport.w,
            debug_grid: false,
            pending_subgrid: None,
        grid_tracks_out: NodeMap::default(),
            subgrid_row_results: HashMap::new(),
            scroll: Point::new(0.0, 0.0),
            anchors: HashMap::new(),
            style_override: None,
        };
        let cached = engine.table_rows(table_node);
        if !cached.captions.is_empty() {
            return None;
        }
        let rows = &cached.rows;
        if rows.len() <= old_rows.len() {
            return None;
        }
        for i in 0..old_rows.len() {
            if rows[i].0 != Some(old_rows[i]) {
                return None;
            }
        }
        let appended: Vec<NodeId> = rows[old_rows.len()..]
            .iter()
            .map(|(r, _)| *r)
            .collect::<Option<Vec<_>>>()?;
        for r in &appended {
            if !new_rows.contains(r) {
                return None;
            }
        }
        if new_rows.iter().any(|r| !appended.contains(r)) {
            return None;
        }
        for (_, cells) in rows {
            for c in cells {
                if let Some(v) = doc.attr(*c, "rowspan") {
                    if v.trim() != "1" {
                        return None;
                    }
                }
            }
        }
        let ncols = rows
            .iter()
            .map(|(_, cells)| cells.iter().map(|c| engine.colspan(*c)).sum::<usize>())
            .max()
            .unwrap_or(1)
            .max(1);
        let spacing = 0.0f32;
        let border = table_style.border_edges_width();
        let padding = table_style.padding.to_edges(content.w);
        let table_border_x = content.x - padding.left - border.left;
        let table_border_y = content.y - padding.top - border.top;
        let table_border_box_w = content.w + padding.horizontal() + border.horizontal();
        let collapse = Some(engine.collapse_model(&table_style, rows, ncols));
        let outer_half = collapse
            .as_ref()
            .map(|m| (m.v_width[0] + m.v_width[ncols]) / 2.0)
            .unwrap_or(0.0);
        let avail = (table_border_box_w - outer_half).max(0.0);
        let geom = engine.table_geometry.get(&table_node)?.clone();
        if !geom.collapse || (geom.spacing - spacing).abs() > 0.01 || geom.col_w.len() != ncols {
            return None;
        }
        let cell_rows = engine.table_cell_grid(rows, ncols);
        let cells: Vec<TableCellPos> = cell_rows.iter().flatten().copied().collect();
        let new_col_w = engine.table_col_widths_for_append(
            table_node,
            &table_style,
            rows,
            &cells,
            ncols,
            avail,
            collapse.as_ref(),
        );
        if new_col_w.len() != geom.col_w.len() {
            return None;
        }
        let cols_changed: Vec<bool> = new_col_w
            .iter()
            .zip(&geom.col_w)
            .map(|(a, b)| (a - b).abs() > 0.05)
            .collect();
        if !cols_changed.iter().any(|c| *c) {
            return None;
        }
        let new_vw = collapse.as_ref().map(|m| m.v_width.clone()).unwrap_or_default();
        if new_vw.len() != geom.v_width.len()
            || new_vw.iter().zip(&geom.v_width).any(|(a, b)| (a - b).abs() > 0.01)
        {
            return None;
        }
        let depth = table_path.len() as u32 + 1;
        let mut row_plans: Vec<ColumnRowPlan> = Vec::new();
        let mut row_tops: Vec<f32> = Vec::new();
        let mut row_heights: Vec<f32> = Vec::new();
        let mut new_row_boxes: Vec<LayoutBox> = Vec::new();
        let mut new_row_texts: Vec<Vec<TextFragment>> = Vec::new();
        let mut hidden_added = Vec::new();
        let mut boxes_built = 0u64;
        let mut cumulative_delta = 0.0f32;
        {
            let root_plan = tree.root.as_ref()?;
            let old_table_box = box_at(root_plan, &table_path)?;
            for ri in 0..old_rows.len() {
                let old_row = &old_table_box.children[ri];
                let row_cells: Vec<TableCellPos> = cells.iter().filter(|p| p.row == ri).copied().collect();
                if row_cells.len() != old_row.children.len() {
                    return None;
                }
                let old_rect = old_row.rect;
                let row_y = old_rect.y + cumulative_delta;
                let row_shift = row_y - old_rect.y;
                struct RawCell {
                    pos: TableCellPos,
                    x: f32,
                    dx: f32,
                    replaced: Option<LayoutBox>,
                    ts: usize,
                    ti: usize,
                    text_end: usize,
                    natural_h: f32,
                }
                let mut raw: Vec<RawCell> = Vec::with_capacity(row_cells.len());
                for (ci, pos) in row_cells.iter().enumerate() {
                    let old_cell = &old_row.children[ci];
                    if old_cell.node != Some(pos.node) {
                        return None;
                    }
                    let (x, width) = engine.cell_x_and_width(
                        pos,
                        &new_col_w,
                        spacing,
                        collapse.as_ref(),
                        content,
                        table_border_x,
                    );
                    let dx = x - old_cell.rect.x;
                    let touched = (pos.col..(pos.col + pos.colspan).min(ncols))
                        .any(|j| cols_changed[j]);
                    if touched {
                        if let Some(m) = collapse.as_ref() {
                            engine.cell_border = Some(Edges::new(
                                m.h_line[ri].width / 2.0,
                                m.row_v[ri][(pos.col + pos.colspan).min(m.v_width.len() - 1)]
                                    .width
                                    / 2.0,
                                m.h_line[ri + 1].width / 2.0,
                                m.row_v[ri][pos.col].width / 2.0,
                            ));
                        }
                        let ts = engine.texts.len();
                        let ti = engine.images_out.len();
                        let mut b = engine.layout_element(
                            pos.node,
                            None,
                            x,
                            row_y,
                            width,
                            None,
                            Some(width),
                            None,
                            LayoutKind::TableCell,
                            depth + 1,
                        );
                        if collapse.is_some() {
                            b.paint_border = false;
                        }
                        if engine.images_out.len() > ti {
                            return None;
                        }
                        boxes_built += count_layout_boxes(&b);
                        let natural_h = b.rect.h + b.margin.vertical();
                        raw.push(RawCell {
                            pos: *pos,
                            x,
                            dx,
                            replaced: Some(b),
                            ts,
                            ti,
                            text_end: engine.texts.len(),
                            natural_h,
                        });
                    } else {
                        raw.push(RawCell {
                            pos: *pos,
                            x,
                            dx,
                            replaced: None,
                            ts: 0,
                            ti: 0,
                            text_end: 0,
                            natural_h: old_cell.rect.h + old_cell.margin.vertical(),
                        });
                    }
                }
                let rs = engine.style_of(old_rows[ri]);
                let mut row_h = 0.0f32;
                for r in &raw {
                    row_h = row_h.max(r.natural_h);
                }
                if let Length::Px(h) = rs.height {
                    row_h = row_h.max(h);
                }
                let dh = row_h - old_rect.h;
                let mut cell_plans = Vec::with_capacity(raw.len());
                let mut row_texts: Vec<TextFragment> = Vec::new();
                for r in raw {
                    if let Some(mut b) = r.replaced {
                        let extra = (row_h - (b.rect.h + b.margin.vertical())).max(0.0);
                        if extra > 0.01 {
                            let align = match b.style.vertical_align {
                                VerticalAlign::Middle => extra / 2.0,
                                VerticalAlign::Bottom => extra,
                                _ => 0.0,
                            };
                            if align > 0.0 {
                                let (rect, content_rect) = (b.rect, b.content);
                                engine.shift_owned(&mut b, r.ts, r.ti, 0.0, align);
                                b.rect = rect;
                                b.content = content_rect;
                            }
                            b.rect.h += extra;
                            b.content.h += extra;
                        }
                        let new_texts: Vec<TextFragment> = engine.texts[r.ts..r.text_end].iter().map(|t| (**t).clone()).collect();
                        row_texts.extend(new_texts.iter().cloned());
                        cell_plans.push(ColumnCellPlan {
                            old_node: r.pos.node,
                            replaced: Some(b),
                            dx: 0.0,
                            dy: 0.0,
                            dh: 0.0,
                            align_dy: 0.0,
                            new_texts,
                            text_dx: 0.0,
                            text_dy: 0.0,
                        });
                    } else {
                        let old_cell = &old_row.children[cell_plans.len()];
                        let factor = match old_cell.style.vertical_align {
                            VerticalAlign::Middle => 0.5f32,
                            VerticalAlign::Bottom => 1.0f32,
                            _ => 0.0f32,
                        };
                        let align_dy = if dh > 0.0 { dh * factor } else { 0.0 };
                        let old_texts = cell_old_texts.get(&r.pos.node).cloned().unwrap_or_default();
                        let text_dy = row_shift + align_dy;
                        for t in &old_texts {
                            let mut t = t.clone();
                            t.rect.x += r.dx;
                            t.rect.y += text_dy;
                            t.baseline += text_dy;
                            row_texts.push(t);
                        }
                        cell_plans.push(ColumnCellPlan {
                            old_node: r.pos.node,
                            replaced: None,
                            dx: r.dx,
                            dy: row_shift,
                            dh,
                            align_dy,
                            new_texts: Vec::new(),
                            text_dx: r.dx,
                            text_dy,
                        });
                    }
                }
                cumulative_delta += dh;
                row_tops.push(row_y);
                row_heights.push(row_h);
                row_plans.push(ColumnRowPlan {
                    node: old_rows[ri],
                    y: row_y,
                    h: row_h,
                    cells: cell_plans,
                    texts: row_texts,
                });
            }
            let mut row_y = {
                let last = old_row_rects.last().unwrap();
                last.y + last.h + spacing + cumulative_delta
            };
            for ri in old_rows.len()..rows.len() {
                let rn = rows[ri].0?;
                let ts = engine.texts.len();
                let ti = engine.images_out.len();
                let b = engine.layout_row_for_append(
                    rn,
                    ri,
                    &cells,
                    &new_col_w,
                    spacing,
                    collapse.as_ref(),
                    content,
                    table_border_x,
                    row_y,
                    depth,
                );
                if engine.images_out.len() > ti {
                    return None;
                }
                boxes_built += count_layout_boxes(&b);
                collect_hidden_box_nodes(&b, inherited_clip, &mut hidden_added);
                let texts: Vec<TextFragment> = engine.texts[ts..].iter().map(|t| (**t).clone()).collect();
                row_tops.push(row_y);
                row_heights.push(b.rect.h);
                row_y += b.rect.h + spacing;
                new_row_boxes.push(b);
                new_row_texts.push(texts);
            }
        }
        let total_rows = rows.len();
        let model = collapse.as_ref()?;
        let last_bottom = *row_tops.last()? + *row_heights.last()?;
        let table_box_h = last_bottom + model.h_line[total_rows].width / 2.0 - table_border_y;
        let new_content_h = (table_box_h - border.vertical() - padding.vertical()).max(0.0);
        let mut x_lines = Vec::with_capacity(ncols + 1);
        x_lines.push(table_border_x + model.v_width[0] / 2.0);
        for j in 0..ncols {
            let prev = *x_lines.last().unwrap();
            x_lines.push(prev + new_col_w[j] + if j + 1 < ncols { spacing } else { 0.0 });
        }
        let mut new_edges = Vec::new();
        for ri in 0..total_rows {
            for (j, spec) in model.row_v[ri].iter().enumerate() {
                if spec.width <= 0.0 || !spec.style.visible() {
                    continue;
                }
                new_edges.push(CollapsedEdge {
                    rect: Rect::new(
                        x_lines[j] - spec.width / 2.0,
                        row_tops[ri],
                        spec.width,
                        row_heights[ri],
                    ),
                    width: spec.width,
                    color: spec.color,
                    style: spec.style,
                    horizontal: false,
                });
            }
        }
        for r in 0..=total_rows {
            let spec = model.h_line[r];
            if spec.width <= 0.0 || !spec.style.visible() {
                continue;
            }
            let left = x_lines[0] - model.v_width[0] / 2.0;
            let right = x_lines[ncols] + model.v_width[ncols] / 2.0;
            let cy = if r == 0 {
                row_tops[0]
            } else if r == total_rows {
                row_tops[total_rows - 1] + row_heights[total_rows - 1]
            } else {
                row_tops[r]
            };
            new_edges.push(CollapsedEdge {
                rect: Rect::new(left, cy - spec.width / 2.0, right - left, spec.width),
                width: spec.width,
                color: spec.color,
                style: spec.style,
                horizontal: true,
            });
        }
        let new_h = old_h + (new_content_h - old_content_h);
        let delta = new_h - old_h;
        let same_box = delta.abs() < 0.5;
        let mut heights: Vec<Vec<usize>> = Vec::new();
        let mut levels: Vec<(Vec<usize>, usize)> = Vec::new();
        let mut grown: Vec<Rect> = Vec::new();
        let mut shifted: Vec<Vec<usize>> = Vec::new();
        let mut movers: Vec<Rect> = Vec::new();
        let mut shift_nodes: HashSet<NodeId> = HashSet::new();
        let mut stay_nodes: HashSet<NodeId> = HashSet::new();
        {
            let root = tree.root.as_ref().unwrap();
            if !same_box {
                let mut cur = table_path.clone();
                loop {
                    if cur.is_empty() {
                        break;
                    }
                    let parent_path = cur[..cur.len() - 1].to_vec();
                    let parent = box_at(root, &parent_path).unwrap();
                    if matches!(parent.style.position, Position::Absolute | Position::Fixed) {
                        break;
                    }
                    if parent.kind != LayoutKind::Block || parent.style.display != Display::Block {
                        return None;
                    }
                    if parent.style.float != Float::None {
                        return None;
                    }
                    let child_index = *cur.last().unwrap();
                    levels.push((parent_path.clone(), child_index));
                    let auto = parent.style.height.is_auto() && !parent_path.is_empty();
                    if auto {
                        heights.push(parent_path.clone());
                    } else {
                        break;
                    }
                    cur = parent_path;
                }
            }
            if let Some(b) = box_at(root, &table_path) {
                grown.push(b.rect);
                movers.push(b.rect);
            }
            for p in &heights {
                if let Some(b) = box_at(root, p) {
                    grown.push(b.rect);
                }
            }
            for (parent_path, child_index) in &levels {
                let parent = box_at(root, parent_path).unwrap();
                for s in parent.children.iter().skip(child_index + 1) {
                    movers.push(s.rect);
                }
            }
            for (parent_path, child_index) in &levels {
                let parent = box_at(root, parent_path).unwrap();
                for (i, s) in parent.children.iter().enumerate().skip(child_index + 1) {
                    if !rigid_shift_ok(s, &movers, &grown) {
                        return None;
                    }
                    if s.style.clear != Clear::None {
                        return None;
                    }
                    let mut p = parent_path.clone();
                    p.push(i);
                    shifted.push(p);
                }
            }
            for p in &shifted {
                if let Some(b) = box_at(root, p) {
                    if let Some(n) = b.node {
                        collect_dom_subtree(doc, n, &mut shift_nodes);
                    }
                    collect_unmoved(doc, b, &movers, &grown, &mut stay_nodes);
                }
            }
        }
        let mut new_table_texts: Vec<TextFragment> = Vec::new();
        for plan in &row_plans {
            new_table_texts.extend(plan.texts.iter().cloned());
        }
        for texts in &new_row_texts {
            new_table_texts.extend(texts.iter().cloned());
        }
        let mut hidden_added_all = hidden_added.clone();
        {
            let root_mut = tree.root.as_mut().unwrap();
            let table_box_mut = box_at_mut(root_mut, &table_path).unwrap();
            for (ri, plan) in row_plans.iter_mut().enumerate() {
                let row_box = &mut table_box_mut.children[ri];
                row_box.rect.y = plan.y;
                row_box.content.y = plan.y;
                row_box.rect.h = plan.h;
                row_box.content.h = plan.h;
                for (ci, cp) in plan.cells.iter_mut().enumerate() {
                    if let Some(new_cell) = cp.replaced.take() {
                        row_box.children[ci] = ChildBox::new(new_cell);
                    } else {
                        let cell = &mut row_box.children[ci];
                        translate_subtree(cell, cp.dx, cp.dy);
                        if cp.align_dy != 0.0 {
                            for ch in &mut cell.children {
                                translate_subtree(ch, 0.0, cp.align_dy);
                            }
                        }
                        cell.rect.h += cp.dh;
                        cell.content.h += cp.dh;
                    }
                    let _ = (&cp.old_node, cp.text_dx, cp.text_dy, &cp.new_texts);
                }
            }
            for b in new_row_boxes {
                table_box_mut.children.push(ChildBox::new(b));
            }
            table_box_mut.rect.h = new_h;
            table_box_mut.content.h = new_content_h;
            table_box_mut.collapsed_edges = new_edges;
            collect_hidden_box_nodes(table_box_mut, inherited_clip, &mut hidden_added_all);
            for p in &heights {
                if let Some(b) = box_at_mut(root_mut, p) {
                    b.rect.h = (b.rect.h + delta).max(0.0);
                    b.content.h = (b.content.h + delta).max(0.0);
                }
            }
            for p in &shifted {
                if let Some(b) = box_at_mut(root_mut, p) {
                    shift_box_down(b, delta, &movers, &grown);
                }
            }
        }
        if let Some(root_box) = tree.root.as_mut() {
            if let Some(h) = auto_root_height(root_box, viewport.h) {
                let ch = (h - root_box.padding.vertical() - root_box.border.vertical()).max(0.0);
                if (root_box.rect.h - h).abs() > 0.005 {
                    root_box.rect.h = h;
                    root_box.content.h = ch;
                }
            }
        }
        let old_owners: Vec<Option<NodeId>> = old_table_texts.iter().map(|t| t.owner).collect();
        let inserted_owners: Vec<Option<NodeId>> = new_table_texts.iter().map(|t| t.owner).collect();
        tree.texts.splice(
            first_text_index..first_text_index + old_table_texts.len(),
            new_table_texts.into_iter().map(Rc::new),
        );
        for t in tree.texts.iter_mut() {
            let moves = t.node.is_some_and(|n| shift_nodes.contains(&n))
                || t.owner.is_some_and(|n| shift_nodes.contains(&n));
            let stays = t.node.is_some_and(|n| stay_nodes.contains(&n))
                || t.owner.is_some_and(|n| stay_nodes.contains(&n));
            if moves && !stays {
                let t = make_text_mut(t);
                t.rect.y += delta;
                t.baseline += delta;
            }
        }
        if tree.paint_tree_id == 0 {
            tree.paint_tree_id = next_paint_tree_id();
        }
        if tree.paint_edits.len() >= 512 {
            tree.paint_edits.clear();
            tree.paint_tree_id = next_paint_tree_id();
        }
        tree.paint_edits.push(PaintTextEdit {
            at: first_text_index,
            removed_owners: old_owners,
            inserted_owners,
            hidden_removed: hidden_removed_all,
            hidden_added: hidden_added_all,
        });
        for im in tree.images.iter_mut() {
            if shift_nodes.contains(&im.node) && !stay_nodes.contains(&im.node) {
                im.rect.y += delta;
            }
        }
        engine.table_geometry.insert(
            table_node,
            TableGeometry {
                col_w: new_col_w.clone(),
                spacing,
                collapse: true,
                v_width: new_vw.clone(),
            },
        );
        tree.table_column_reflows += 1;
        let mut column_new_nodes = HashSet::new();
        if let Some(r) = tree.root.as_ref() {
            if let Some(tb) = box_at(r, &table_path) {
                collect_subtree_nodes(tb, &mut column_new_nodes);
            }
        }
        for n in old_table_nodes.iter().chain(column_new_nodes.iter()) {
            tree.last_changed_boxes.insert(*n);
            tree.last_changed_texts.insert(*n);
        }
        for n in &shift_nodes {
            if !stay_nodes.contains(n) {
                tree.last_changed_boxes.insert(*n);
                tree.last_changed_texts.insert(*n);
            }
        }
        for p in &heights {
            if let Some(b) = box_at(tree.root.as_ref().unwrap(), p) {
                if let Some(n) = b.node {
                    tree.last_changed_boxes.insert(n);
                }
            }
        }
        if let Some(n) = tree.root.as_ref().and_then(|r| r.node) {
            tree.last_changed_boxes.insert(n);
        }
        let mut column_groups = HashSet::new();
        {
            let r = tree.root.as_ref().unwrap();
            for row_i in 0..total_rows {
                let mut p = table_path.clone();
                p.push(row_i);
                if let Some(rn) = box_at(r, &p).and_then(|b| b.node) {
                    if let Some(pn) = doc.parent(rn) {
                        if matches!(doc.tag_name(pn), "tbody" | "thead" | "tfoot") {
                            column_groups.insert(pn);
                        }
                    }
                }
            }
        }
        tree.last_changed_boxes.extend(column_groups);
        if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
            eprintln!(
                "[incremental] table columns: rows {}->{} changed={:?} boxes={} h {:.1}->{:.1}",
                old_rows.len(),
                total_rows,
                cols_changed,
                boxes_built,
                old_h,
                new_h
            );
        }
        Some((
            handled,
            boxes_built,
            Some(TableAppendFast {
                table_path: table_path.clone(),
                table_node,
                delta,
                old_removed_nodes: old_table_nodes,
                rows_start: 0,
                heights,
                shifted,
                shift_nodes,
                stay_nodes,
            }),
        ))
    })();
    tree.cell_widths = cell_widths;
    tree.row_layouts = row_layouts;
    tree.table_geometry = table_geometry;
    tree.line_cache = line_cache;
    result
}


// Flex ancestors can absorb a dirty subtree only when the whole ancestor
// reflows and keeps its position and width; an auto-height flex ancestor may
// change height and propagate that delta like a block. The outermost flex
// ancestor is promoted so any flex parent above is reflowed too. These helpers
// keep that proof explicit: flex inputs must not change, the child count must
// not change, and no box in the reflowed subtree may gain or lose a scrollbar.
fn flex_ancestor_path(root: &LayoutBox, path: &[usize]) -> Option<Vec<usize>> {
    let mut p = path.to_vec();
    let mut found = None;
    while !p.is_empty() {
        p.pop();
        let b = box_at(root, &p)?;
        if b.kind == LayoutKind::Flex
            && matches!(b.style.display, Display::Flex | Display::InlineFlex)
        {
            found = Some(p.clone());
        }
    }
    found
}

fn flex_inputs_equal(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.flex_basis == b.flex_basis
        && a.flex_grow == b.flex_grow
        && a.flex_shrink == b.flex_shrink
        && a.flex_direction == b.flex_direction
        && a.flex_wrap == b.flex_wrap
        && a.align_items == b.align_items
        && a.align_self == b.align_self
        && a.align_content == b.align_content
        && a.justify_content == b.justify_content
        && a.justify_items == b.justify_items
        && a.justify_self == b.justify_self
        && a.order == b.order
        && a.row_gap == b.row_gap
        && a.column_gap == b.column_gap
}

fn box_scrollbars(b: &LayoutBox) -> (bool, bool) {
    let y = match b.style.overflow_y {
        Overflow::Scroll => true,
        Overflow::Auto => b.scroll_size.h > b.content.h,
        _ => false,
    };
    let x = match b.style.overflow_x {
        Overflow::Scroll => true,
        Overflow::Auto => b.scroll_size.w > b.content.w,
        _ => false,
    };
    (x, y)
}

fn flex_subtree_ok(old: &LayoutBox, new: &LayoutBox) -> bool {
    // The whole candidate subtree is laid out fresh, so children may be added
    // or removed inside it and surviving boxes may change geometry. Every
    // surviving box must keep its flex inputs and scrollbar state, and the
    // candidate root itself must keep its inputs and scrollbars. Added and
    // removed children are replaced with the rest of the subtree below.
    let root_ok = flex_inputs_equal(&old.style, &new.style)
        && box_scrollbars(old) == box_scrollbars(new);
    let kids_ok = old.children.iter().all(|a| {
        let found = new.children.iter().find(|b| {
            a.node.is_some() && a.node == b.node && a.pseudo == b.pseudo
        });
        found.map_or(true, |b| {
            flex_inputs_equal(&a.style, &b.style) && box_scrollbars(a) == box_scrollbars(b)
        })
    });
    let ok = root_ok && kids_ok;
    if !ok && std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
        let any = old.node.or(new.node);
        eprintln!(
            "[incremental] flex-subtree-mismatch <{}> id={:?} inputs={} children {}->{} scroll={:?}->{:?} kids={}",
            any.map(|n| String::new()).unwrap_or_default(),
            None::<String>,
            flex_inputs_equal(&old.style, &new.style),
            old.children.len(),
            new.children.len(),
            box_scrollbars(old),
            box_scrollbars(new),
            kids_ok
        );
    }
    ok
}

/// Transform-only changes need no document reflow: in this layout engine a
/// transform changes only the derived box bounds, hit-test rectangles, scroll
/// overflow and paint bounds, all of which `finish_tree` recomputes from the
/// unchanged layout boxes. Accept only when every dirty node is an element
/// whose computed style changed in nothing except `transform` and
/// `transform-origin`; any mixed style change falls back to normal layout.
fn try_relayout_transform_only(
    doc: &Document,
    styles: &StyleEngine,
    tree: &mut LayoutTree,
    dirty: &[NodeId],
) -> bool {
    let _prof = profile_guard("try_relayout_transform_only");
    let prof_sub = profile_on();
    let sub_t = prof_sub.then(Instant::now);
    if dirty.is_empty() {
        return false;
    }
    let Some(root) = tree.root.as_ref() else { return false };
    fn find_box<'a>(b: &'a LayoutBox, node: NodeId) -> Option<&'a LayoutBox> {
        if b.node == Some(node) && b.pseudo.is_none() {
            return Some(b);
        }
        for c in &b.children {
            if let Some(found) = find_box(c, node) {
                return Some(found);
            }
        }
        None
    }
    let mut changed: HashMap<NodeId, Rc<ComputedStyle>> = HashMap::new();
    for &n in dirty {
        if !dom_connected(doc, n) || !doc.is_element(n) {
            return false;
        }
        let Some(ns) = styles.styles.get(&n) else { return false };
        let Some(old_box) = find_box(root, n) else { return false };
        let old = &old_box.style;
        let prepatched = tree.prepatched_transforms.contains(&n);
        if old.transform == ns.transform && old.transform_origin == ns.transform_origin {
            if prepatched && **old == **ns {
                // The transform style was already patched onto the box before
                // relayout; refresh the derived geometry in place.
                changed.insert(n, ns.clone());
                continue;
            }
            return false;
        }
        let mut normalized = (**old).clone();
        normalized.transform = ns.transform;
        Rc::make_mut(&mut normalized.extras).transform_functions = ns.transform_functions.clone();
        normalized.transform_origin = ns.transform_origin;
        if normalized != **ns {
            return false;
        }
        changed.insert(n, ns.clone());
    }
    if changed.is_empty() {
        return false;
    }
    fn simple_transform_subtree(b: &LayoutBox) -> bool {
        if b.pseudo.is_some() || matches!(b.kind, LayoutKind::Inline | LayoutKind::Text) {
            return false;
        }
        b.children.iter().all(|c| simple_transform_subtree(c))
    }
    // Find the box path of every changed node and keep the fast path only for
    // simple block subtrees: no pseudo, no inline fragments, one box per node.
    let mut fast_paths: Vec<Vec<usize>> = Vec::with_capacity(changed.len());
    let mut fast_ok = true;
    {
        let root = tree.root.as_ref().unwrap();
        for n in changed.keys() {
            let Some(path) = tree.box_paths.get(n).cloned() else {
                fast_ok = false;
                break;
            };
            let Some(b) = box_at(root, &path) else {
                fast_ok = false;
                break;
            };
            if !simple_transform_subtree(b) {
                fast_ok = false;
                break;
            }
            fast_paths.push(path);
        }
    }
    if !fast_ok {
        fn patch(b: &mut LayoutBox, changed: &HashMap<NodeId, Rc<ComputedStyle>>) {
            if b.pseudo.is_none() {
                if let Some(n) = b.node {
                    if let Some(ns) = changed.get(&n) {
                        b.style = ns.clone();
                    }
                }
            }
            for c in &mut b.children {
                patch(c, changed);
            }
        }
        patch(tree.root.as_mut().unwrap(), &changed);
        // Row/cell caches hold old style copies; clear them so later appends
        // see the new transform. They are rebuilt lazily, and the layout boxes
        // above are unchanged by a transform.
        tree.row_layouts.clear();
        tree.cell_widths.clear();
        tree.table_geometry.clear();
        tree.last_changed_boxes.extend(changed.keys().copied());
        tree.last_damage_full = true;
        if prof_sub {
            PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.set(c.get() + 1));
        }
        finish_tree(tree, doc);
        if prof_sub {
            PROFILE_FINISH_TREE_SUPPRESS.with(|c| c.set(c.get().saturating_sub(1)));
            if let Some(t) = sub_t {
                add_layout_sub(5, t.elapsed().as_nanos() as u64);
            }
        }
        tree.last_maps_full = true;
        tree.layout_frames += 1;
        tree.prepatched_transforms.clear();
        return true;
    }
    fn overflow_subtree_max(
        b: &LayoutBox,
        parent_xf: Option<veyra_css::style::Transform2D>,
        right: &mut f32,
        bottom: &mut f32,
    ) {
        if b.style.position == Position::Fixed {
            return;
        }
        let xf = match (parent_xf, box_transform(b)) {
            (Some(p), Some(l)) => Some(p.multiply(&l)),
            (p, l) => l.or(p),
        };
        let rect = match &xf {
            Some(t) => transform_rect(b.rect, t),
            None => b.rect,
        };
        *right = right.max(rect.right() + b.margin.right);
        *bottom = bottom.max(rect.bottom() + b.margin.bottom);
        if b.clip && b.tag != "html" && b.tag != "body" {
            return;
        }
        for c in &b.children {
            overflow_subtree_max(c, xf, right, bottom);
        }
    }
    fn refresh_subtree_boxes(
        b: &LayoutBox,
        parent_xf: Option<veyra_css::style::Transform2D>,
        boxes: &mut NodeMap<Rect>,
    ) {
        let xf = match (parent_xf, box_transform(b)) {
            (Some(p), Some(l)) => Some(p.multiply(&l)),
            (p, l) => l.or(p),
        };
        let rect = match &xf {
            Some(t) => transform_rect(b.rect, t),
            None => b.rect,
        };
        if let Some(n) = b.node {
            if b.kind != LayoutKind::Text && b.pseudo.is_none() {
                boxes.insert(n, rect);
            }
        }
        for c in &b.children {
            refresh_subtree_boxes(c, xf, boxes);
        }
    }
    // Compute how much the old transformed subtrees contributed to document
    // overflow, and whether an ancestor clips them out.
    let mut old_max_r = 0.0f32;
    let mut old_max_b = 0.0f32;
    let mut path_data: Vec<(Vec<usize>, Option<veyra_css::style::Transform2D>, bool)> = Vec::with_capacity(fast_paths.len());
    {
        let root = tree.root.as_ref().unwrap();
        for path in &fast_paths {
            // Transform of the prefix before the dirty box, and whether an
            // ancestor clips the subtree out of document overflow.
            let mut pxf: Option<veyra_css::style::Transform2D> = None;
            let mut pclipped = root.clip && root.tag != "html" && root.tag != "body";
            let mut cur = root;
            for &i in &path[..path.len().saturating_sub(1)] {
                let Some(c) = cur.children.get(i) else { break };
                cur = c;
                pxf = match (pxf, box_transform(cur)) {
                    (Some(p), Some(l)) => Some(p.multiply(&l)),
                    (p, l) => l.or(p),
                };
                if cur.clip && cur.tag != "html" && cur.tag != "body" {
                    pclipped = true;
                }
            }
            if !pclipped {
                if let Some(b) = box_at(root, path) {
                    overflow_subtree_max(b, pxf, &mut old_max_r, &mut old_max_b);
                }
            }
            path_data.push((path.clone(), pxf, pclipped));
        }
    }
    fn patch(b: &mut LayoutBox, changed: &HashMap<NodeId, Rc<ComputedStyle>>) {
        if b.pseudo.is_none() {
            if let Some(n) = b.node {
                if let Some(ns) = changed.get(&n) {
                    b.style = ns.clone();
                }
            }
        }
        for c in &mut b.children {
            patch(c, changed);
        }
    }
    patch(tree.root.as_mut().unwrap(), &changed);
    tree.row_layouts.clear();
    tree.cell_widths.clear();
    tree.table_geometry.clear();
    tree.last_changed_boxes.extend(changed.keys().copied());
    tree.last_damage_full = true;
    let text_ink = build_text_ink_dense(&tree.texts);
    let mut new_max_r = 0.0f32;
    let mut new_max_b = 0.0f32;
    {
        let root = tree.root.as_ref().unwrap();
        for (path, pxf, pclipped) in &path_data {
            if !*pclipped {
                if let Some(b) = box_at(root, path) {
                    overflow_subtree_max(b, *pxf, &mut new_max_r, &mut new_max_b);
                }
            }
        }
    }
    let old_was_driver = (!path_data.is_empty() && path_data.iter().any(|(_, _, c)| !*c))
        && (old_max_r >= tree.content_size.w - 0.01 || old_max_b >= tree.content_size.h - 0.01);
    {
        let root = tree.root.as_mut().unwrap();
        for (path, pxf, _) in &path_data {
            let Some(b) = box_at(root, path) else { continue };
            refresh_subtree_boxes(b, *pxf, &mut tree.boxes);
            for end in (0..=path.len()).rev() {
                if let Some(ab) = box_at_mut(root, &path[..end]) {
                    recompute_paint_box(ab, &text_ink);
                }
            }
        }
        if old_was_driver {
            let mut content_w = root.rect.right();
            let mut content_h = root.rect.bottom();
            overflow_walk(root, &mut content_w, &mut content_h, None);
            tree.content_size = Size::new(
                content_w.max(tree.viewport.w),
                content_h.max(tree.viewport.h),
            );
        } else {
            tree.content_size = Size::new(
                tree.content_size.w.max(new_max_r).max(tree.viewport.w),
                tree.content_size.h.max(new_max_b).max(tree.viewport.h),
            );
        }
    }
    if prof_sub {
        if let Some(t) = sub_t {
            add_layout_sub(5, t.elapsed().as_nanos() as u64);
        }
    }
    tree.last_maps_full = true;
    tree.layout_frames += 1;
    tree.prepatched_transforms.clear();
    true
}

fn no_auto_margin(m: veyra_css::values::EdgesLength) -> bool {
    !matches!(m.top, Length::Auto)
        && !matches!(m.right, Length::Auto)
        && !matches!(m.bottom, Length::Auto)
        && !matches!(m.left, Length::Auto)
}

/// True when `new` differs from `old` only by its `width` declaration.
fn width_only_style_change(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    if old.width == new.width {
        return false;
    }
    let mut norm = old.clone();
    norm.width = new.width;
    &norm == new
}

/// Vertical padding only (horizontal padding, border, width, height and every
/// other computed field stay equal). Returns old and new used padding edges.
fn vertical_padding_only_change(
    old: &ComputedStyle,
    new: &ComputedStyle,
    cb_width: f32,
) -> Option<(Edges, Edges)> {
    if old.padding == new.padding {
        return None;
    }
    let mut norm = old.clone();
    norm.padding = new.padding;
    // `line-height: normal` can re-resolve by a tiny float step across style
    // snapshots; it is the same computed keyword and same font, so ignore the
    // resolved number when both styles keep the normal keyword.
    if old.line_height_normal && new.line_height_normal {
        norm.line_height = new.line_height;
    }
    if &norm != new {
        return None;
    }
    let old_pad = old.padding.to_edges(cb_width);
    let new_pad = new.padding.to_edges(cb_width);
    if (old_pad.left - new_pad.left).abs() > 0.001
        || (old_pad.right - new_pad.right).abs() > 0.001
    {
        return None;
    }
    Some((old_pad, new_pad))
}

/// Horizontal padding only (vertical padding and every other computed field
/// stay equal). Returns old and new used padding edges.
fn horizontal_padding_only_change(
    old: &ComputedStyle,
    new: &ComputedStyle,
    cb_width: f32,
) -> Option<(Edges, Edges)> {
    if old.padding == new.padding {
        return None;
    }
    let mut norm = old.clone();
    norm.padding = new.padding;
    // `line-height: normal` can re-resolve by a tiny float step across style
    // snapshots; it is the same computed keyword and same font, so ignore the
    // resolved number when both styles keep the normal keyword.
    if old.line_height_normal && new.line_height_normal {
        norm.line_height = new.line_height;
    }
    if &norm != new {
        return None;
    }
    let old_pad = old.padding.to_edges(cb_width);
    let new_pad = new.padding.to_edges(cb_width);
    if (old_pad.top - new_pad.top).abs() > 0.001
        || (old_pad.bottom - new_pad.bottom).abs() > 0.001
    {
        return None;
    }
    Some((old_pad, new_pad))
}

/// Small block whose only geometry input change is its width. Fixed-height
/// blocks are always candidates; an auto-height block is a candidate when the
/// reflow proves its measured height stays the same (checked after layout).
/// Re-laying out just this candidate (a few boxes) avoids popping to an
/// ancestor and rebuilding a large sibling subtree.
fn small_width_candidate_ok(candidate: &LayoutBox, new_style: &ComputedStyle) -> bool {
    candidate.pseudo.is_none()
        && candidate.node.is_some()
        && candidate.kind == LayoutKind::Block
        && candidate.style.display == Display::Block
        && new_style.display == Display::Block
        && matches!(candidate.style.position, Position::Static | Position::Relative)
        && candidate.style.float == Float::None
        && candidate.style.transform.is_none()
        && candidate.style.opacity >= 0.999
        && candidate.style.height == new_style.height
        && candidate.style.min_height == new_style.min_height
        && candidate.style.max_height == new_style.max_height
        && candidate.style.padding == new_style.padding
        && candidate.style.border_width == new_style.border_width
        && candidate.style.box_sizing == new_style.box_sizing
        && candidate.style.min_width == new_style.min_width
        && candidate.style.max_width == new_style.max_width
        && width_only_style_change(&candidate.style, new_style)
        && no_auto_margin(candidate.style.margin)
        && no_auto_margin(new_style.margin)
        && count_layout_boxes(candidate) <= 32
}

fn translate_box_subtree_y(b: &mut LayoutBox, dy: f32) {
    if dy.abs() < 1e-6 {
        return;
    }
    b.rect.y += dy;
    b.content.y += dy;
    if b.paint_bounds.w > 0.0 || b.paint_bounds.h > 0.0 {
        b.paint_bounds.y += dy;
    }
    if let Some(cb) = b.abs_cb.as_mut() {
        cb.y += dy;
    }
    for c in &mut b.children {
        translate_box_subtree_y(c, dy);
    }
}

fn style_height_only_changed(old: &ComputedStyle, new: &ComputedStyle) -> Option<f32> {
    let Length::Px(old_px) = old.height else { return None };
    let Length::Px(new_px) = new.height else { return None };
    if (new_px - old_px).abs() < 0.001 {
        return None;
    }
    let mut probe = new.clone();
    probe.height = old.height;
    if &probe != old {
        return None;
    }
    Some(new_px)
}

fn style_width_only_changed(old: &ComputedStyle, new: &ComputedStyle) -> Option<f32> {
    let Length::Px(old_px) = old.width else { return None };
    let Length::Px(new_px) = new.width else { return None };
    if (new_px - old_px).abs() < 0.001 {
        return None;
    }
    let mut probe = new.clone();
    probe.width = old.width;
    if &probe != old {
        return None;
    }
    Some(new_px)
}

fn collect_subtree_texts(
    tree: &LayoutTree,
    nodes: &NodeBitset,
    out: &mut Vec<Rc<TextFragment>>,
) {
    for t in &tree.texts {
        let inside = t.node.is_some_and(|n| nodes.contains(n))
            || t.owner.is_some_and(|n| nodes.contains(n));
        if inside {
            out.push(Rc::clone(t));
        }
    }
}

/// Fixed-height block with no child boxes whose height alone changed. Its text
/// runs and line layout are unchanged because width, padding, border and all
/// other style inputs are the same; only the box height moves.
fn try_patch_empty_block_height(
    doc: &Document,
    styles: &StyleEngine,
    candidate: &LayoutBox,
    node: NodeId,
    dirty: &[NodeId],
) -> Option<LayoutBox> {
    if candidate.pseudo.is_some()
        || candidate.kind != LayoutKind::Block
        || candidate.style.display != Display::Block
        || !matches!(candidate.style.position, Position::Static | Position::Relative)
        || candidate.style.float != Float::None
        || candidate.style.transform.is_some()
        || candidate.style.opacity < 0.999
        || candidate.clip
        || !candidate.children.is_empty()
        || candidate.style.height.is_auto()
    {
        return None;
    }
    if !dirty.iter().all(|d| *d == node) {
        return None;
    }
    let old = &*candidate.style;
    if !matches!(old.min_height, Length::Auto)
        || !matches!(old.max_height, Length::Auto)
        || old.aspect_ratio.is_some()
    {
        return None;
    }
    let new_style = styles.styles.get(&node)?;
    let new_px = style_height_only_changed(old, new_style)?;
    for p in [PseudoElement::Before, PseudoElement::After] {
        if let Some(ps) = styles.pseudo_style_rc(node, p) {
            if ps.content.is_some() && ps.display != Display::None {
                return None;
            }
        }
    }
    // Only inline text/comment children: no element subtree can reflow.
    if doc.children(node).iter().any(|c| doc.is_element(*c)) {
        return None;
    }
    let old_px = match old.height {
        Length::Px(v) => v,
        _ => return None,
    };
    let pad = candidate.padding.vertical();
    let border = candidate.border.vertical();
    let old_content = match old.box_sizing {
        BoxSizing::ContentBox => old_px,
        BoxSizing::BorderBox => (old_px - pad - border).max(0.0),
    };
    let old_h = old_content + pad + border;
    if (candidate.rect.h - old_h).abs() > 0.05
        || (candidate.content.h - old_content).abs() > 0.05
    {
        return None;
    }
    let new_content = match new_style.box_sizing {
        BoxSizing::ContentBox => new_px,
        BoxSizing::BorderBox => (new_px - pad - border).max(0.0),
    };
    let new_h = new_content + pad + border;
    if (new_h - candidate.rect.h).abs() < 0.01 {
        return None;
    }
    let mut b = candidate.shallow_clone();
    b.style = new_style.clone();
    b.rect.h = new_h;
    b.content.h = new_content;
    b.scroll_size.w = b.content.w;
    b.scroll_size.h = new_content;
    if (b.paint_bounds.h - candidate.rect.h).abs() < 0.05 {
        b.paint_bounds.h = new_h;
    }
    Some(b)
}

/// Fixed-height block whose width alone changed and whose only child boxes are
/// absolute, fixed-size boxes with px left/top and auto right/bottom. Their
/// boxes and text do not depend on the container width; only the container box
/// and their cached containing-block width change.
fn try_patch_absolute_children_width(
    doc: &Document,
    styles: &StyleEngine,
    candidate: &LayoutBox,
    node: NodeId,
    dirty: &[NodeId],
) -> Option<LayoutBox> {
    if candidate.pseudo.is_some()
        || candidate.kind != LayoutKind::Block
        || candidate.style.display != Display::Block
        || !matches!(candidate.style.position, Position::Static | Position::Relative)
        || candidate.style.float != Float::None
        || candidate.style.transform.is_some()
        || candidate.style.opacity < 0.999
        || candidate.clip
        || candidate.children.is_empty()
        || candidate.style.height.is_auto()
    {
        return None;
    }
    if !dirty.iter().all(|d| *d == node) {
        return None;
    }
    let old = &*candidate.style;
    if !matches!(old.min_height, Length::Auto)
        || !matches!(old.max_height, Length::Auto)
        || old.aspect_ratio.is_some()
    {
        return None;
    }
    let new_style = styles.styles.get(&node)?;
    let new_px = style_width_only_changed(old, new_style)?;
    for p in [PseudoElement::Before, PseudoElement::After] {
        if let Some(ps) = styles.pseudo_style_rc(node, p) {
            if ps.content.is_some() && ps.display != Display::None {
                return None;
            }
        }
    }
    let dom_children = doc.children(node);
    if dom_children.len() != candidate.children.len()
        || dom_children.iter().any(|c| !doc.is_element(*c))
    {
        return None;
    }
    for (dom, ch) in dom_children.iter().zip(candidate.children.iter()) {
        if ch.node != Some(*dom)
            || ch.kind != LayoutKind::Block
            || !ch.children.is_empty()
            || ch.style.position != Position::Absolute
            || ch.style.float != Float::None
            || ch.style.opacity < 0.999
            || !matches!(ch.style.left, Length::Px(_))
            || !matches!(ch.style.top, Length::Px(_))
            || !ch.style.right.is_auto()
            || !ch.style.bottom.is_auto()
            || !matches!(ch.style.width, Length::Px(_))
            || !matches!(ch.style.height, Length::Px(_))
            || ch.style.aspect_ratio.is_some()
        {
            return None;
        }
        if doc.children(*dom).iter().any(|c| doc.is_element(*c)) {
            return None;
        }
    }
    let old_px = match old.width {
        Length::Px(v) => v,
        _ => return None,
    };
    let pad = candidate.padding.horizontal();
    let border = candidate.border.horizontal();
    let old_content = match old.box_sizing {
        BoxSizing::ContentBox => old_px,
        BoxSizing::BorderBox => (old_px - pad - border).max(0.0),
    };
    let old_w = old_content + pad + border;
    if (candidate.rect.w - old_w).abs() > 0.05
        || (candidate.content.w - old_content).abs() > 0.05
    {
        return None;
    }
    let new_content = match new_style.box_sizing {
        BoxSizing::ContentBox => new_px,
        BoxSizing::BorderBox => (new_px - pad - border).max(0.0),
    };
    let new_w = new_content + pad + border;
    if (new_w - candidate.rect.w).abs() < 0.01 {
        return None;
    }
    let dw = new_content - old_content;
    let mut b = candidate.shallow_clone();
    b.style = new_style.clone();
    b.rect.w = new_w;
    b.content.w = new_content;
    b.children = candidate.children.clone();
    for ch in &mut b.children {
        if let Some(cb) = ch.abs_cb.as_mut() {
            cb.w = (cb.w + dw).max(0.0);
        }
    }
    b.scroll_size.w = if (candidate.scroll_size.w - candidate.content.w).abs() < 0.05 {
        new_content
    } else {
        (candidate.scroll_size.w + dw).max(0.0)
    };
    if (b.paint_bounds.w - candidate.rect.w).abs() < 0.05 {
        b.paint_bounds.w = new_w;
    }
    Some(b)
}

/// Narrow incremental relayout for a simple fixed-height block container whose
/// own style did not change: reuse the mirror boxes of unchanged children,
/// lay out only dirty/new children, and shift the rest in flow order. This
/// covers childList removal/reinsert and many fixed-height children changing
/// in one flush without rebuilding the whole container subtree.
/// Returns the patched container box and the number of freshly laid boxes, or
/// None so the caller falls back to the existing whole-candidate reflow.
fn try_patch_block_children(
    doc: &Document,
    styles: &StyleEngine,
    candidate: &LayoutBox,
    candidate_path: &[usize],
    dirty: &[NodeId],
    engine: &mut Engine,
    plans: &mut Vec<FragmentGroupPlan>,
    old_texts: &[Rc<TextFragment>],
    old_images: &[ImagePlacement],
) -> Option<(LayoutBox, u64, Vec<f32>, Vec<(usize, f32)>, Vec<(usize, Rc<ComputedStyle>)>, Vec<usize>)> {
    let prof = profile_on();
    let mut p_t = prof.then(Instant::now);
    let text_len = engine.texts.len();
    let img_len = engine.images_out.len();
    let saved_text_index = engine.text_index.clone();
    let saved_depth = engine.depth;
    let res = (|| -> Option<(LayoutBox, u64, Vec<f32>, Vec<(usize, f32)>, Vec<(usize, Rc<ComputedStyle>)>, Vec<usize>)> {
        let node = candidate.node?;
        if candidate.pseudo.is_some()
            || candidate.kind != LayoutKind::Block
            || candidate.style.display != Display::Block
            || !matches!(candidate.style.position, Position::Static | Position::Relative)
            || candidate.style.float != Float::None
            || candidate.style.transform.is_some()
            || candidate.style.opacity < 0.999
            || candidate.style.height.is_auto()
        {
            return None;
        }
        let new_style = styles.styles.get(&node)?;
        let old_content = candidate.content;
        let mut new_padding = candidate.padding;
        let mut content = old_content;
        if candidate.style.as_ref() != new_style.as_ref() {
            // Vertical padding change on a fixed border-box block: the outer
            // box stays put and children only shift with the content top.
            let (old_pad, new_pad) =
                vertical_padding_only_change(&candidate.style, new_style, candidate.rect.w)?;
            if candidate.style.box_sizing != BoxSizing::BorderBox {
                return None;
            }
            let new_content_w =
                (candidate.rect.w - candidate.border.horizontal() - new_pad.horizontal()).max(0.0);
            let new_content_h =
                (candidate.rect.h - candidate.border.vertical() - new_pad.vertical()).max(0.0);
            if (old_pad.left - candidate.padding.left).abs() > 0.01
                || (old_pad.right - candidate.padding.right).abs() > 0.01
                || (old_pad.top - candidate.padding.top).abs() > 0.01
                || (old_pad.bottom - candidate.padding.bottom).abs() > 0.01
                || (new_content_w - old_content.w).abs() > 0.01
            {
                return None;
            }
            new_padding = new_pad;
            content = Rect::new(
                candidate.rect.x + candidate.border.left + new_pad.left,
                candidate.rect.y + candidate.border.top + new_pad.top,
                new_content_w,
                new_content_h,
            );
        }
        let align = candidate
            .style
            .text_align
            .resolve(candidate.style.direction == Direction::Rtl);
        if !matches!(align, TextAlign::Start | TextAlign::Left) {
            return None;
        }
        for p in [PseudoElement::Before, PseudoElement::After] {
            if let Some(ps) = styles.pseudo_style_rc(node, p) {
                if ps.content.is_some() && ps.display != Display::None {
                    return None;
                }
            }
        }
        if candidate.children.is_empty() || candidate_path.is_empty() {
            return None;
        }
        let mut max_child_node = 0usize;
        for ch in candidate.children.iter() {
            let cn = ch.node?;
            max_child_node = max_child_node.max(cn.0 as usize);
            if ch.kind != LayoutKind::Block
                || ch.style.display != Display::Block
                || ch.style.position != Position::Static
                || ch.style.float != Float::None
                || ch.style.clear != Clear::None
                || ch.style.transform.is_some()
                || ch.style.opacity < 0.999
                || ch.style.overflow_x != Overflow::Visible
                || ch.style.overflow_y != Overflow::Visible
                || ch.margin != Edges::ZERO
                || ch.collapsed_top.abs() > 0.001
                || ch.collapsed_bottom.abs() > 0.001
                || (ch.rect.x - old_content.x).abs() > 0.01
                || (ch.rect.w - old_content.w).abs() > 0.01
            {
                return None;
            }
        }
        // Direct old-child lookup by DOM node id is a dense table: this loop
        // probes it once per rendered child on every block patch.
        let mut old_by_node: Vec<u32> = vec![u32::MAX; max_child_node + 1];
        for (i, ch) in candidate.children.iter().enumerate() {
            let cn = ch.node?;
            let slot = &mut old_by_node[cn.0 as usize];
            if *slot != u32::MAX {
                return None;
            }
            *slot = i as u32;
        }
        let old_child_index = |n: NodeId| -> Option<usize> {
            let v = *old_by_node.get(n.0 as usize)?;
            (v != u32::MAX).then_some(v as usize)
        };
        let rendered = doc.rendered_children_slice(node);
        if rendered.is_empty() {
            return None;
        }
        for cn in rendered {
            if !doc.is_element(*cn) {
                return None;
            }
        }
        let mut p_map_ns: u64 = 0;
        if prof {
            p_map_ns = p_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
            p_t = Some(Instant::now());
        }
        // Map every old fragment to the direct old child that owns it so
        // reused children carry their text/image runs into the engine output
        // in paint order. Climb the DOM parent chain instead of building a
        // HashSet of the whole subtree for every child (400 allocations a
        // flush on a tall scroll container).
        let mut grouped_fragments = 0u64;
        let direct_child = |mut n: NodeId| -> Option<usize> {
            let mut guard = 0;
            while n != node {
                if let Some(i) = old_child_index(n) {
                    let parent = doc.parent(n);
                    if parent == Some(node) {
                        return Some(i);
                    }
                }
                n = doc.parent(n)?;
                guard += 1;
                if guard > 64 {
                    return None;
                }
            }
            None
        };
        // Group old text/image runs under their direct child with index
        // chains instead of one heap Vec per child (400 allocations a patch
        // on a tall scroll container). Order within each child stays ascending.
        let child_count = candidate.children.len();
        // The plan key hashes the candidate's child nodes and the old fragment
        // keys. A hit re-checks each cached direct-child resolution live
        // against the DOM, so any reparenting or child-list change is caught
        // without a global epoch that unrelated mutations would bump.
        let mut key_hash: u64 = 1469598103934665603;
        let mut mix = |v: u32| {
            key_hash ^= v as u64;
            key_hash = key_hash.wrapping_mul(1099511628211);
        };
        mix(node.0);
        mix(child_count as u32);
        for c in &candidate.children {
            if let Some(cn) = c.node {
                mix(cn.0);
            } else {
                mix(u32::MAX);
            }
        }
        mix(old_texts.len() as u32);
        for t in old_texts {
            mix(t.node.map_or(u32::MAX, |n| n.0));
            mix(t.owner.map_or(u32::MAX, |n| n.0));
        }
        mix(old_images.len() as u32);
        for im in old_images {
            mix(im.node.0);
        }
        // Group old text/image runs under their direct child with index
        // chains. The layout owner is the nearest inline ancestor, so for the
        // common case (text directly under a block child) it resolves with one
        // dense lookup and no DOM parent walk.
        let fragment_child = |t: &TextFragment| -> Option<usize> {
            if let Some(o) = t.owner {
                if let Some(i) = old_child_index(o) {
                    if doc.parent(o) == Some(node) {
                        return Some(i);
                    }
                }
                if let Some(i) = direct_child(o) {
                    return Some(i);
                }
            }
            t.node.and_then(|n| {
                let start = if doc.is_element(n) { n } else { doc.parent(n)? };
                direct_child(start)
            })
        };
        let mut hit_idx: Option<usize> = None;
        for pi in 0..plans.len() {
            let plan = &plans[pi];
            if plan.key_hash == key_hash
                && plan.candidate == Some(node)
                && plan.child_count == child_count
                && plan.text_child.len() == old_texts.len()
                && plan.image_child.len() == old_images.len()
            {
                // Prove the cached grouping still matches the live DOM: each
                // old fragment must resolve to the same direct child now.
                let mut ok = true;
                for (ti, t) in old_texts.iter().enumerate() {
                    let live = fragment_child(t).map_or(u32::MAX, |i| i as u32);
                    if plan.text_child[ti] != live {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    for (ii, im) in old_images.iter().enumerate() {
                        let live = direct_child(im.node).map_or(u32::MAX, |i| i as u32);
                        if plan.image_child[ii] != live {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    hit_idx = Some(pi);
                    break;
                }
            }
        }
        let (
            runs_ok,
            text_start,
            text_end,
            text_head,
            text_next,
            image_head,
            image_next,
        ): (
            bool,
            Rc<[u32]>,
            Rc<[u32]>,
            Rc<[usize]>,
            Rc<[usize]>,
            Rc<[usize]>,
            Rc<[usize]>,
        ) = if let Some(pi) = hit_idx {
            PATCH_GROUP_SKIPS.with(|c| c.set(c.get() + 1));
            (
                plans[pi].runs_ok,
                Rc::clone(&plans[pi].text_start),
                Rc::clone(&plans[pi].text_end),
                Rc::clone(&plans[pi].text_head),
                Rc::clone(&plans[pi].text_next),
                Rc::clone(&plans[pi].image_head),
                Rc::clone(&plans[pi].image_next),
            )
        } else {
            let mut text_start = vec![u32::MAX; child_count];
            let mut text_end = vec![0u32; child_count];
            let mut text_child = vec![u32::MAX; old_texts.len()];
            let mut runs_ok = true;
            let mut last_child: i32 = -1;
            let mut last_ti: usize = 0;
            for (ti, t) in old_texts.iter().enumerate() {
                if let Some(i) = fragment_child(t) {
                    text_child[ti] = i as u32;
                    if text_start[i] == u32::MAX {
                        text_start[i] = ti as u32;
                    } else if last_child != i as i32 {
                        runs_ok = false;
                    } else if ti != last_ti + 1 {
                        runs_ok = false;
                    }
                    text_end[i] = ti as u32 + 1;
                    last_child = i as i32;
                    last_ti = ti;
                    grouped_fragments += 1;
                } else {
                    last_child = -1;
                }
            }
            let (text_head, text_next) = if runs_ok {
                (Vec::new(), Vec::new())
            } else {
                let mut text_head = vec![usize::MAX; child_count];
                let mut text_tail = vec![usize::MAX; child_count];
                let mut text_next = vec![usize::MAX; old_texts.len()];
                for (ti, t) in old_texts.iter().enumerate() {
                    if let Some(i) = fragment_child(t) {
                        let tail = text_tail[i];
                        if tail == usize::MAX {
                            text_head[i] = ti;
                        } else {
                            text_next[tail] = ti;
                        }
                        text_tail[i] = ti;
                    }
                }
                (text_head, text_next)
            };
            let mut image_head = vec![usize::MAX; child_count];
            let mut image_tail = vec![usize::MAX; child_count];
            let mut image_next = Vec::new();
            let mut image_child = vec![u32::MAX; old_images.len()];
            if !old_images.is_empty() {
                image_next = vec![usize::MAX; old_images.len()];
                for (ii, im) in old_images.iter().enumerate() {
                    if let Some(i) = direct_child(im.node) {
                        image_child[ii] = i as u32;
                        let tail = image_tail[i];
                        if tail == usize::MAX {
                            image_head[i] = ii;
                        } else {
                            image_next[tail] = ii;
                        }
                        image_tail[i] = ii;
                        grouped_fragments += 1;
                    }
                }
            }
            let text_start: Rc<[u32]> = Rc::from(text_start);
            let text_end: Rc<[u32]> = Rc::from(text_end);
            let text_head: Rc<[usize]> = Rc::from(text_head);
            let text_next: Rc<[usize]> = Rc::from(text_next);
            let image_head: Rc<[usize]> = Rc::from(image_head);
            let image_next: Rc<[usize]> = Rc::from(image_next);
            let text_child: Rc<[u32]> = Rc::from(text_child);
            let image_child: Rc<[u32]> = Rc::from(image_child);
            plans.insert(
                0,
                FragmentGroupPlan {
                    candidate: Some(node),
                    key_hash,
                    child_count,
                    text_child,
                    image_child,
                    runs_ok,
                    text_start: Rc::clone(&text_start),
                    text_end: Rc::clone(&text_end),
                    text_head: Rc::clone(&text_head),
                    text_next: Rc::clone(&text_next),
                    image_head: Rc::clone(&image_head),
                    image_next: Rc::clone(&image_next),
                },
            );
            plans.truncate(8);
            (
                runs_ok,
                text_start,
                text_end,
                text_head,
                text_next,
                image_head,
                image_next,
            )
        };
        let mut p_group_ns: u64 = 0;
        if prof {
            p_group_ns = p_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
            p_t = Some(Instant::now());
        }
        // Resolve each dirty root to its direct child of this candidate once,
        // instead of walking the DOM parent chain again for every rendered
        // child (about 400 children per patch on a tall scroll container).
        let mut dirty_children = NodeBitset::new();
        for d in dirty {
            if *d == node {
                continue;
            }
            let mut cur = *d;
            loop {
                if cur == node {
                    break;
                }
                let Some(p) = doc.parent(cur) else { break };
                if p == node {
                    dirty_children.insert(cur);
                    break;
                }
                cur = p;
            }
        }
        let child_is_dirty = |child: NodeId| -> bool { dirty_children.contains(child) };
        engine.texts.reserve(old_texts.len());
        engine.images_out.reserve(old_images.len());
        let mut new_children: Vec<ChildBox> = Vec::with_capacity(rendered.len());
        let mut child_shifts: Vec<f32> = Vec::with_capacity(rendered.len());
        let mut text_shifts: Vec<(usize, f32)> = Vec::new();
        let mut cursor_y = content.y;
        let mut scroll_bottom = content.h;
        let mut fresh_boxes = 0u64;
        let mut fresh_children: Vec<usize> = Vec::new();
        let mut comparisons = 0u64;
        let mut style_updates: Vec<(usize, Rc<ComputedStyle>)> = Vec::new();
        // When the candidate's own style did not change and a child is not
        // dirty, its cascade style is unchanged too. Skip one hash lookup per
        // rendered child on the common childList patch.
        let parent_style_same = Rc::ptr_eq(&candidate.style, new_style)
            || *candidate.style == **new_style;
        for &cn in rendered {
            let old_i = old_child_index(cn);
            let mut reusable: Option<usize> = None;
            let mut looked_up: Option<Rc<ComputedStyle>> = None;
            if let Some(i) = old_i {
                if !child_is_dirty(cn) {
                    if parent_style_same {
                        reusable = Some(i);
                    } else {
                        let new_cs = styles.styles.get(&cn)?;
                        let saved = &candidate.children[i].style;
                        if Rc::ptr_eq(saved, new_cs) {
                            reusable = Some(i);
                        } else {
                            STYLE_COMPARISONS.with(|c| c.set(c.get() + 1));
                            comparisons += 1;
                            if **saved == **new_cs {
                                reusable = Some(i);
                                looked_up = Some(new_cs.clone());
                            }
                        }
                    }
                }
            }
            let cs: &Rc<ComputedStyle> = if let Some(c) = looked_up.as_ref() {
                c
            } else if let Some(i) = reusable {
                &candidate.children[i].style
            } else {
                styles.styles.get(&cn)?
            };
            if let Some(i) = reusable {
                let old_ch = &candidate.children[i];
                let dy = cursor_y - old_ch.rect.y;
                // Share the child mirror box now; the deferred shift below
                // touches it only after the old tree drops its `Rc`, so no
                // private copy is made for an unchanged child.
                let b = old_ch.clone();
                child_shifts.push(dy);
                if !Rc::ptr_eq(&old_ch.style, cs) {
                    // The value matched but the cascade supplied a newer handle.
                    // Adopt it after the swap so the next patch compares by
                    // pointer instead of walking the whole style again.
                    style_updates.push((new_children.len(), cs.clone()));
                }
                if runs_ok {
                    let s = text_start[i] as usize;
                    let e = text_end[i] as usize;
                    if s < e {
                        if dy.abs() > 1e-6 {
                            for t in &old_texts[s..e] {
                                let ei = engine.texts.len();
                                engine.texts.push(Rc::clone(t));
                                text_shifts.push((ei, dy));
                            }
                        } else {
                            engine.texts.extend_from_slice(&old_texts[s..e]);
                        }
                    }
                } else {
                    let mut ti = text_head[i];
                    while ti != usize::MAX {
                        let ei = engine.texts.len();
                        engine.texts.push(Rc::clone(&old_texts[ti]));
                        if dy.abs() > 1e-6 {
                            text_shifts.push((ei, dy));
                        }
                        ti = text_next[ti];
                    }
                }
                let mut ii = image_head[i];
                while ii != usize::MAX {
                    let mut im = old_images[ii].clone();
                    if dy.abs() > 1e-6 {
                        im.rect.y += dy;
                    }
                    engine.images_out.push(im);
                    ii = image_next[ii];
                }
                cursor_y = b.rect.bottom() + dy + b.margin.bottom;
                scroll_bottom = scroll_bottom.max(cursor_y - content.y);
                new_children.push(b);
            } else {
                if cs.display != Display::Block
                    || cs.position != Position::Static
                    || cs.float != Float::None
                    || cs.clear != Clear::None
                    || cs.transform.is_some()
                    || cs.opacity < 0.999
                {
                    return None;
                }
                for p in [PseudoElement::Before, PseudoElement::After] {
                    if let Some(ps) = styles.pseudo_style_rc(cn, p) {
                        if ps.content.is_some() && ps.display != Display::None {
                            return None;
                        }
                    }
                }
                let tstart = engine.texts.len();
                let istart = engine.images_out.len();
                let mut b = engine.layout_element(
                    cn,
                    None,
                    content.x,
                    cursor_y,
                    content.w,
                    Some(content.h),
                    None,
                    None,
                    LayoutKind::Block,
                    1,
                );
                if b.kind != LayoutKind::Block
                    || b.margin != Edges::ZERO
                    || b.collapsed_top.abs() > 0.001
                    || b.collapsed_bottom.abs() > 0.001
                    || (b.rect.x - content.x).abs() > 0.01
                    || (b.rect.w - content.w).abs() > 0.01
                {
                    return None;
                }
                let dy = cursor_y - b.rect.y;
                if dy.abs() > 1e-6 {
                    translate_box_subtree_y(&mut b, dy);
                    for t in &mut engine.texts[tstart..] {
                        if Rc::strong_count(t) > 1 {
                            MIRROR_TEXT_COPIES.with(|c| c.set(c.get() + 1));
                        }
                        let t = Rc::make_mut(t);
                        t.rect.y += dy;
                        t.baseline += dy;
                    }
                    for im in &mut engine.images_out[istart..] {
                        im.rect.y += dy;
                    }
                }
                cursor_y = b.rect.bottom() + b.margin.bottom;
                scroll_bottom = scroll_bottom.max(cursor_y - content.y);
                fresh_boxes += count_layout_boxes(&b);
                fresh_children.push(new_children.len());
                STYLE_SNAPSHOTS.with(|c| c.set(c.get() + 1));
                new_children.push(ChildBox::new(b));
                child_shifts.push(0.0);
            }
        }
        let mut new_box = candidate.shallow_clone();
        new_box.style = new_style.clone();
        new_box.padding = new_padding;
        new_box.content = content;
        new_box.children = new_children;
        new_box.scroll_size = Size::new(content.w, scroll_bottom.max(content.h));
        PATCH_GROUP_FRAGMENTS.with(|c| c.set(c.get() + grouped_fragments));
        PATCH_GROUP_CALLS.with(|c| c.set(c.get() + 1));
        // PATCH_GROUP_VECS stays zero: the chain arrays replace the old
        // per-child grouping Vecs (2 per child per patch before r157).
        if prof {
            PROFILE_FRAGMENT_GROUP_NS.with(|c| c.set(c.get().saturating_add(p_group_ns)));
            let fresh_ns = p_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
            add_layout_sub(0, p_map_ns);
            add_layout_sub(1, fresh_ns);
            let out_t = Instant::now();
            eprintln!(
                "PROBE_PATCH map_ns={} group_ns={} child_ns={} children={} old_texts={} old_images={} grouped={} comparisons={} fresh_boxes={}",
                p_map_ns,
                p_group_ns,
                fresh_ns,
                candidate.children.len(),
                old_texts.len(),
                old_images.len(),
                grouped_fragments,
                comparisons,
                fresh_boxes
            );
            add_layout_sub(15, out_t.elapsed().as_nanos() as u64);
        }
        Some((new_box, fresh_boxes, child_shifts, text_shifts, style_updates, fresh_children))
    })();
    if res.is_none() {
        engine.texts.truncate(text_len);
        engine.images_out.truncate(img_len);
        engine.text_index = saved_text_index;
        engine.depth = saved_depth;
    }
    res
}

fn relayout_subtree_single(
    doc: &Document,
    styles: &StyleEngine,
    fonts: &dyn TextMeasure,
    images: &dyn ImageInfo,
    viewport: Size,
    tree: &mut LayoutTree,
    dirty: &[NodeId],
    allow_flex_promotion: bool,
) -> bool {
    let _prof = profile_guard("relayout_subtree_single");
    let prof_sub = profile_on();
    let prep_guard = LayoutSubGuard::new(prof_sub, 11, 14);
    // `VEYRA_DEBUG_INCREMENTAL=1` names the guard that declined, so a page
    // that never takes this path says which rule to look at first.
    macro_rules! decline {
        ($why:expr) => {{
            if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!("[incremental] declined: {}", $why);
            }
            return false;
        }};
    }
    if tree.viewport != viewport {
        decline!("viewport changed");
    }
    if dirty.is_empty() {
        decline!("no dirty roots");
    }
    let Some(root) = tree.root.as_ref() else { decline!("no layout tree") };
    let mut paths = Vec::new();
    for n in dirty {
        if !dom_connected(doc, *n) {
            if doc.is_in_shadow(*n) && !doc.is_shadow_root(*n) {
                decline!("a shadow node has no box in the layout tree");
            }
            continue;
        }
        let mut cur = Some(*n);
        let mut found = None;
        while let Some(c) = cur {
            if let Some(p) = box_path(root, &tree.box_paths, c) {
                found = Some(p);
                break;
            }
            cur = doc.parent(c);
        }
        let Some(p) = found else {
            decline!("a connected node has no box in the layout tree");
        };
        paths.push(p);
    }
    if paths.is_empty() {
        decline!("every dirty node is outside the layout tree");
    }
    let mut lca = paths[0].clone();
    for p in &paths[1..] {
        let n = lca.iter().zip(p).take_while(|(a, b)| a == b).count();
        lca.truncate(n);
    }
    let root_meet = lca.is_empty();
    if root_meet {
        if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
            for (i, p) in paths.iter().enumerate() {
                let n = dirty.get(i).copied();
                eprintln!(
                    "[incremental] root-meet dirty#{} <{}> id={:?} class={:?} path={:?}",
                    i,
                    n.map(|x| doc.tag_name(x)).unwrap_or("?"),
                    n.and_then(|x| doc.attr(x, "id")),
                    n.and_then(|x| doc.attr(x, "class")),
                    p
                );
            }
        }
        if paths.len() > 4 {
            decline!("dirty roots meet only at the root");
        }
    }
    // The dirty box is usually inline: a text run, a span, an inline-block.
    // Its style comes from the inline formatting context of the nearest
    // ancestor that is a plain in-flow block container, so that block is the
    // smallest box whose height the change can move. Walk up to it instead of
    // declining on the inline box itself.
    let mut candidate_path = lca.clone();
    let mut candidate = if root_meet {
        if matches!(root.kind, LayoutKind::Flex | LayoutKind::Grid) {
            decline!("the shared ancestor is a flex or grid item");
        }
        root
    } else {
        loop {
            let b = box_at(root, &candidate_path).unwrap();
            let is_block = (b.kind == LayoutKind::Block && b.style.display == Display::Block)
                || (matches!(b.kind, LayoutKind::Flex | LayoutKind::Grid)
                    && matches!(b.style.display, Display::Flex | Display::Grid));
            let is_table = b.kind == LayoutKind::Table && b.style.display == Display::Table;
            if is_block || is_table {
                break b;
            }
            if candidate_path.is_empty() {
                decline!("no block container above the dirty box");
            }
            candidate_path.pop();
        }
    };
    let Some(inner_node) = candidate.node else { decline!("the candidate block has no node") };
    // Flex auto-height ancestors: promote the candidate to the nearest flex
    // ancestor only when the inner candidate would pass every existing guard
    // and the flex ancestor is itself a safe auto-height candidate. The
    // reflowed flex box is then checked for exact equal used px below.
    let mut promoted_flex = false;
    if allow_flex_promotion && !root_meet {
    if let Some(fp) = flex_ancestor_path(root, &candidate_path) {
        let flex_box = box_at(root, &fp).unwrap();
        let inner = candidate;
        let mut ok = matches!(inner.style.position, Position::Static | Position::Relative)
            && inner.style.float == Float::None
            && inner.style.transform.is_none()
            && inner.style.opacity >= 0.999
            && inner.style.height.is_auto();
        if ok {
            if let Some(ns) = styles.styles.get(&inner_node) {
                let old = &inner.style;
                if old.width != ns.width
                    || old.min_width != ns.min_width
                    || old.max_width != ns.max_width
                    || old.padding != ns.padding
                    || old.border_width != ns.border_width
                    || old.box_sizing != ns.box_sizing
                {
                    ok = false;
                }
                let clips = old.overflow_x != Overflow::Visible
                    || old.overflow_y != Overflow::Visible;
                let hsame = old.height == ns.height
                    && old.min_height == ns.min_height
                    && old.max_height == ns.max_height;
                let clip_auto = clips
                    && hsame
                    && old.overflow_x == ns.overflow_x
                    && old.overflow_y == ns.overflow_y;
                if clips && !clip_auto {
                    ok = false;
                }
                if inner.clip && !clip_auto {
                    ok = false;
                }
            } else {
                ok = false;
            }
        }
        let flex_ok = ok
            && flex_box.node.is_some()
            && matches!(flex_box.style.position, Position::Static | Position::Relative)
            && flex_box.style.float == Float::None
            && flex_box.style.transform.is_none()
            && flex_box.style.opacity >= 0.999
            && flex_box.style.height.is_auto()
            && !fp.is_empty()
            && flex_box.node.map_or(false, |fn_node| {
                styles.styles.get(&fn_node).map_or(false, |fs| {
                    let old = &flex_box.style;
                    let width_same = old.width == fs.width
                        && old.min_width == fs.min_width
                        && old.max_width == fs.max_width
                        && old.padding == fs.padding
                        && old.border_width == fs.border_width
                        && old.box_sizing == fs.box_sizing;
                    let hsame = old.height == fs.height
                        && old.min_height == fs.min_height
                        && old.max_height == fs.max_height;
                    let clips = old.overflow_x != Overflow::Visible
                        || old.overflow_y != Overflow::Visible;
                    let clip_auto = clips
                        && hsame
                        && old.overflow_x == fs.overflow_x
                        && old.overflow_y == fs.overflow_y;
                    width_same
                        && hsame
                        && flex_inputs_equal(old, fs)
                        && (!clips || clip_auto)
                })
            });
        let mut above_ok = flex_ok;
        if above_ok {
            let mut ap = fp.clone();
            while !ap.is_empty() {
                ap.pop();
                let a = box_at(root, &ap).unwrap();
                // An ancestor whose own overflow property changed could gain
                // or lose a scrollbar; keep that conservative. Its geometry is
                // checked through the flex box's exact scroll size below.
                let overflow_changed = a.node.map_or(false, |an| {
                    styles.styles.get(&an).map_or(true, |ns| {
                        ns.overflow_x != a.style.overflow_x || ns.overflow_y != a.style.overflow_y
                    })
                });
                if overflow_changed {
                    above_ok = false;
                    if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                        eprintln!(
                            "[incremental] flex-reject ancestor-overflow <{}> id={:?}",
                            a.node.map(|n| doc.tag_name(n)).unwrap_or("?"),
                            a.node.and_then(|n| doc.attr(n, "id"))
                        );
                    }
                    break;
                }
            }
        }
        if !above_ok && std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
            eprintln!(
                "[incremental] flex-reject <{}> id={:?} ok={} flex_node={}",
                flex_box.node.map(|n| doc.tag_name(n)).unwrap_or("?"),
                flex_box.node.and_then(|n| doc.attr(n, "id")),
                flex_ok,
                flex_box.node.is_some()
            );
        }
        if above_ok {
            candidate_path = fp;
            candidate = box_at(root, &candidate_path).unwrap();
            promoted_flex = true;
            if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!(
                    "[incremental] promoted flex ancestor <{}> id={:?} class={:?} path={:?}",
                    candidate.node.map(|n| doc.tag_name(n)).unwrap_or("?"),
                    candidate.node.and_then(|n| doc.attr(n, "id")),
                    candidate.node.and_then(|n| doc.attr(n, "class")),
                    candidate_path
                );
            }
        }
    }
    }
    // A candidate subtree rebuilt earlier in this same flush was laid out from
    // the current document and styles, which already include every mutation
    // of this flush. A later group that resolves to the same candidate (for
    // example two dirty flex items that both promote to the same flex
    // ancestor) or to a descendant of it is already exact.
    if tree.laid_paths_this_flush.iter().any(|p| candidate_path.starts_with(p)) {
        tree.last_single_unchanged = true;
        return true;
    }
    let Some(node) = candidate.node else { decline!("the candidate block has no node") };
    let candidate_is_pseudo = candidate.pseudo.is_some();
    let transformed_candidate = candidate.style.transform.is_some();
    if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
        let ns = styles.styles.get(&node);
        eprintln!(
            "[incremental] pick <{}> id={:?} class={:?} kind={:?} pos={:?} float={:?} h_auto={} old_h={:?} new_h={:?} old_minh={:?} new_minh={:?} old_maxh={:?} new_maxh={:?} ov={:?}/{:?} new_ov={:?}/{:?} clip={} rect={:?}",
            doc.tag_name(node), doc.attr(node, "id"), doc.attr(node, "class"),
            candidate.kind, candidate.style.position, candidate.style.float,
            candidate.style.height.is_auto(), candidate.style.height,
            ns.map(|s| format!("{:?}", s.height)),
            candidate.style.min_height, ns.map(|s| format!("{:?}", s.min_height)),
            candidate.style.max_height, ns.map(|s| format!("{:?}", s.max_height)),
            candidate.style.overflow_x, candidate.style.overflow_y,
            ns.map(|s| format!("{:?}", s.overflow_x)), ns.map(|s| format!("{:?}", s.overflow_y)),
            candidate.clip, candidate.rect
        );
    }
    // A relatively positioned block is still in normal flow: a height change
    // moves its following siblings and grows auto-height ancestors exactly as
    // a static block does. Only out-of-flow positions (absolute, fixed) and
    // sticky offsets need the full document pass.
    // An absolutely positioned block is out of flow: a size change in its
    // subtree moves neither its ancestors nor its siblings. Its origin can
    // still depend on right/bottom; that case is checked after the reflow.
    let absolute_candidate = candidate.style.position == Position::Absolute;
    if !matches!(candidate.style.position, Position::Static | Position::Relative)
        && !absolute_candidate
    {
        decline!(format_args!("the candidate block is positioned ({:?})", candidate.style.position));
    }
    if candidate.style.float != Float::None {
        decline!("the candidate block floats");
    }
    if transformed_candidate {
        // An unchanged transform does not change layout: the box and its
        // children lay out in local coordinates and the transform applies at
        // paint. Allow an in-place subtree reflow only when the transform and
        // its origin are unchanged; mark the damage pass full below so paint
        // refreshes the transformed bounds.
        let transform_same = styles.styles.get(&node).map_or(false, |ns| {
            ns.transform == candidate.style.transform
                && ns.transform_origin == candidate.style.transform_origin
        });
        if !transform_same {
            decline!("a transform changed");
        }
    }
    // The candidate is rebuilt with `forced_w = old_w`; a width input change
    // needs the full layout pass to compute the new used width, except for a
    // small fixed-height block (width-only change) or a vertical-only padding
    // change on a fixed border-box block.
    let mut small_width_patch = false;
    if let Some(new_style) = styles.styles.get(&node) {
        let old = &candidate.style;
        let padding_ok = old.padding == new_style.padding
            || (old.box_sizing == BoxSizing::BorderBox
                && (vertical_padding_only_change(old, new_style, candidate.rect.w).is_some()
                    || horizontal_padding_only_change(old, new_style, candidate.rect.w).is_some()));
        let width_ok = old.width == new_style.width
            || (padding_ok
                && old.padding == new_style.padding
                && small_width_candidate_ok(candidate, new_style));
        if old.width != new_style.width && width_ok {
            small_width_patch = true;
        }
        if !width_ok
            || old.min_width != new_style.min_width
            || old.max_width != new_style.max_width
            || !padding_ok
            || old.border_width != new_style.border_width
            || old.box_sizing != new_style.box_sizing
        {
            decline!("the candidate width inputs changed");
        }
        if old.position != new_style.position {
            decline!("the candidate position changed");
        }
        if old.transform != new_style.transform
            || old.transform_origin != new_style.transform_origin
        {
            decline!("a transform changed");
        }
    }
    // A fixed-height scroll container (`overflow: auto|scroll|hidden` with a
    // set height, like testsite's `#log` that receives a line per scroll
    // event) cannot move anything outside it. Its inner content can still be
    // reflowed in place and swapped when its outer box stays the same; the
    // checks below require that and refuse positioned descendants.
    let fixed_height = !candidate.style.height.is_auto();
    let clips_overflow = candidate.style.overflow_x != Overflow::Visible
        || candidate.style.overflow_y != Overflow::Visible;
    let scroll_box = fixed_height && clips_overflow;
    // A fixed-height box whose height inputs did not change keeps the same
    // outer height; only its contents change, so it can be swapped in place if
    // its box stays the same (checked after the reflow).
    let height_inputs_same = styles.styles.get(&node).map_or(false, |new_style| {
        let old = &candidate.style;
        old.height == new_style.height
            && old.min_height == new_style.min_height
            && old.max_height == new_style.max_height
    });
    // A fixed-height box may change its used height in place (for example a
    // changed min-height or a padding/border-box difference): the box and its
    // descendants are laid out again, then only a height-only change is
    // accepted and its delta propagates like any other in-flow height change.
    // An auto-height box that clips its own overflow: the clip boundary is
    // derived from the box the reflow computes, so it does not feed the
    // subtree geometry. The height and overflow inputs must be unchanged;
    // a changed clip or max-height still needs the full pass.
    let clipping_auto = !scroll_box && clips_overflow
        && height_inputs_same
        && styles.styles.get(&node).map_or(false, |new_style| {
            let old = &candidate.style;
            old.overflow_x == new_style.overflow_x && old.overflow_y == new_style.overflow_y
        });
    if !scroll_box && clips_overflow && !clipping_auto {
        decline!("the candidate block clips its overflow");
    }
    if scroll_box {
        fn has_out_of_flow(b: &LayoutBox) -> bool {
            b.children.iter().any(|c| {
                c.style.position != Position::Static || has_out_of_flow(c)
            })
        }
        // A positioned fixed-height container is the containing block for its
        // absolute and fixed descendants, so reflowing its whole subtree in
        // place cannot leave an out-of-flow box anchored to an ancestor that
        // did not move. Static containers still decline: their absolute
        // descendants can anchor outside the subtree.
        let establishes_cb = candidate.style.position != Position::Static
            || candidate.style.transform.is_some();
        if has_out_of_flow(candidate) && !establishes_cb {
            decline!(format_args!(
                "a fixed-height candidate contains an out-of-flow box <{}> id={:?} class={:?}",
                doc.tag_name(node),
                doc.attr(node, "id"),
                doc.attr(node, "class")
            ));
        }
    }
    if candidate.clip && !scroll_box && !clipping_auto {
        decline!("the candidate block is clipped by an ancestor");
    }
    if candidate.style.opacity < 0.999 {
        decline!("the candidate block is translucent");
    }
    let old_h = candidate.rect.h;
    let old_x = candidate.rect.x;
    let old_y = candidate.rect.y;
    let old_w = candidate.rect.w;
    let kind = candidate.kind;
    let pseudo = candidate.pseudo;
    let track_paint = tree.paint_tree_id != 0;
    let mut inherited_clip = false;
    if track_paint {
        let mut cur = root;
        for &i in &candidate_path {
            inherited_clip |= cur.style.clip_hidden;
            cur = &cur.children[i];
        }
    }
    let mut hidden_removed = Vec::new();
    if track_paint {
        collect_hidden_box_nodes(candidate, inherited_clip, &mut hidden_removed);
    }
    let mut old_nodes = NodeBitset::new();
    subtree_nodes_bits(candidate, &mut old_nodes);
    let mut cell_widths = std::mem::take(&mut tree.cell_widths);
    let mut row_layouts = std::mem::take(&mut tree.row_layouts);
    let mut table_geometry = std::mem::take(&mut tree.table_geometry);
    let mut line_cache = std::mem::take(&mut tree.line_cache);
    let mut engine = Engine {
        doc,
        styles,
        fonts,
        images,
        viewport,
        texts: Vec::new(),
        text_index: Default::default(),
        images_out: Vec::new(),
        cb_stack: Vec::new(),
        measuring: 0,
        depth: 0,
        active_floats: Vec::new(),
        bfc_float_bottoms: Vec::new(),
        pending_indent: 0.0,
        suppress_auto_margins: false,
        fitting_buttons: Vec::new(),
        cell_border: None,
        atomic_cache: HashMap::new(),
        flex_baselines: HashMap::new(),
        base_url_cache: std::cell::OnceCell::new(),
        img_size_cache: std::cell::RefCell::new(HashMap::new()),
        inline_cb_w: None,
        max_content_cache: HashMap::new(),
        min_content_cache: HashMap::new(),
        cell_widths: &mut cell_widths,
        cell_hits: 0,
        cell_misses: 0,
        row_layouts: &mut row_layouts,
        table_geometry: &mut table_geometry,
        row_hits: 0,
        row_misses: 0,
        line_cache: &mut line_cache,
        line_cache_on: std::env::var_os("VEYRA_NO_LINE_CACHE").is_none(),
        table_rows_cache: std::cell::RefCell::new(HashMap::new()),
        table_cache_epoch: std::cell::Cell::new(u64::MAX),
        marker_index_cache: std::cell::RefCell::new(HashMap::new()),
        marker_cache_epoch: std::cell::Cell::new(u64::MAX),
        icb_w: viewport.w,
        debug_grid: false,
        pending_subgrid: None,
        grid_tracks_out: NodeMap::default(),
        subgrid_row_results: HashMap::new(),
        scroll: Point::new(0.0, 0.0),
        anchors: HashMap::new(),
        style_override: None,
    };
    // A percentage height on the candidate resolves against its parent's
    // definite height in a full pass. Pass that height here so the in-place
    // layout computes the same box instead of collapsing (YouTube's
    // #movie_player is height:100% of a 360 px parent).
    let width_parent_content = if small_width_patch && !root_meet && !candidate_path.is_empty() {
        let parent_path = &candidate_path[..candidate_path.len() - 1];
        box_at(root, parent_path).map(|p| p.content)
    } else {
        None
    };
    if small_width_patch && width_parent_content.is_none() {
        decline!("the small width candidate has no block parent");
    }
    let parent_cb_height = if candidate_path.is_empty() {
        if root_meet { Some(viewport.h) } else { None }
    } else {
        let parent_path = &candidate_path[..candidate_path.len() - 1];
        box_at(root, parent_path).and_then(|parent| {
            let definite = matches!(
                parent.style.height,
                Length::Px(_) | Length::Calc { .. } | Length::Clamped { .. }
            ) || parent.style.aspect_ratio.is_some();
            definite.then_some(parent.content.h)
        })
    };
    // An absolute candidate must use the same placement code as a full
    // layout (`layout_absolute` passes a forced height as a border-box size).
    // Calling `layout_element` directly treated a content-box height plus
    // padding as content and produced 59px instead of 56px for
    // `.ytp-chrome-bottom`. Its placement may only be re-run when it does not
    // depend on the static-position cursor.
    let mut patched_boxes: Option<u64> = None;
    let mut patched_child_shifts: Option<Vec<f32>> = None;
    let mut patched_text_shifts: Vec<(usize, f32)> = Vec::new();
    let mut patched_style_updates: Option<Vec<(usize, Rc<ComputedStyle>)>> = None;
    let mut patched_fresh_children: Vec<usize> = Vec::new();
    prep_guard.finish();
    let mut new_box = if absolute_candidate {
        let Some(new_style) = styles.styles.get(&node) else {
            decline!("the absolute candidate has no style");
        };
        if new_style.position != Position::Absolute {
            decline!("the candidate position changed");
        }
        let Some(cb) = candidate.abs_cb else {
            decline!("the absolute candidate has no containing block");
        };
        let parent_content = if candidate_path.is_empty() {
            Rect::new(0.0, 0.0, viewport.w, viewport.h)
        } else {
            box_at(root, &candidate_path[..candidate_path.len() - 1])
                .map(|p| p.content)
                .unwrap_or_else(|| Rect::new(0.0, 0.0, viewport.w, viewport.h))
        };
        let mut cursor = old_y - candidate.margin.top;
        let abs_t = prof_sub.then(Instant::now);
        let abs_box = engine.layout_absolute(node, pseudo, new_style, cb, &mut cursor, parent_content, 0);
        if let Some(t) = abs_t {
            add_layout_sub(13, t.elapsed().as_nanos() as u64);
        }
        abs_box
    } else if let Some(b) = {
        let sub_t = prof_sub.then(Instant::now);
        let fixed = if !small_width_patch {
            try_patch_empty_block_height(doc, styles, candidate, node, dirty)
        } else {
            None
        };
        if let Some(t) = sub_t {
            add_layout_sub(2, t.elapsed().as_nanos() as u64);
        }
        fixed
    } {
        collect_subtree_texts(&tree, &old_nodes, &mut engine.texts);
        b
    } else if small_width_patch {
        let sub_t = prof_sub.then(Instant::now);
        let abs_b = try_patch_absolute_children_width(doc, styles, candidate, node, dirty);
        if let Some(t) = sub_t {
            add_layout_sub(3, t.elapsed().as_nanos() as u64);
        }
        if let Some(b) = abs_b {
            collect_subtree_texts(&tree, &old_nodes, &mut engine.texts);
            b
        } else {
            PATCH_FALLBACK_RELAYOUTS.with(|c| c.set(c.get() + 1));
            let parent_content = width_parent_content.unwrap();
            engine.layout_element(
                node,
                pseudo,
                old_x,
                old_y,
                parent_content.w,
                parent_cb_height,
                None,
                None,
                kind,
                0,
            )
        }
    } else if let Some((patched, fresh, shifts, text_shifts, style_updates, fresh_children)) =
        try_patch_block_children(
            doc,
            styles,
            candidate,
            &candidate_path,
            dirty,
            &mut engine,
            &mut tree.fragment_group_plans,
            &tree.texts,
            &tree.images,
        )
    {
        patched_boxes = Some(fresh);
        patched_child_shifts = Some(shifts);
        patched_text_shifts = text_shifts;
        patched_style_updates = Some(style_updates);
        patched_fresh_children = fresh_children;
        patched
    } else {
        PATCH_FALLBACK_RELAYOUTS.with(|c| c.set(c.get() + 1));
        let mut b = engine.layout_element(
            node,
            pseudo,
            old_x,
            old_y,
            old_w,
            parent_cb_height,
            if root_meet { None } else { Some(old_w) },
            None,
            kind,
            0,
        );
        if root_meet && b.rect.h < viewport.h {
            b.rect.h = viewport.h;
            b.content.h = (viewport.h - b.padding.vertical() - b.border.vertical()).max(0.0);
        }
        b
    };
    let boxes_built = patched_boxes.unwrap_or_else(|| count_layout_boxes(&new_box));
    let analysis_t = prof_sub.then(Instant::now);
    let mut hidden_added = Vec::new();
    if track_paint {
        collect_hidden_box_nodes(&new_box, inherited_clip, &mut hidden_added);
    }
    // `layout_element` takes the containing block's origin and adds the box's
    // own margins; the candidate's old border-box origin is already past its
    // margins. Translate the whole new subtree so its border box sits exactly
    // where the old one did (the default `ul` margin moved every line 14 px
    // down when this was not done).
    // An absolute box was already placed at its final page coordinates by
    // `layout_absolute`; a bottom-anchored box legitimately moves when its
    // height changes, so it must not be translated back to the old origin.
    let (dx, dy) = if absolute_candidate {
        (0.0, 0.0)
    } else {
        (old_x - new_box.rect.x, old_y - new_box.rect.y)
    };
    let mut shift = |b: &mut LayoutBox, dx: f32, dy: f32| {
        fn go(b: &mut LayoutBox, dx: f32, dy: f32) {
            b.rect.x += dx;
            b.rect.y += dy;
            b.content.x += dx;
            b.content.y += dy;
            if b.paint_bounds.w > 0.0 || b.paint_bounds.h > 0.0 {
                b.paint_bounds.x += dx;
                b.paint_bounds.y += dy;
            }
            if let Some(cb) = b.abs_cb.as_mut() {
                cb.x += dx;
                cb.y += dy;
            }
            for c in &mut b.children {
                go(c, dx, dy);
            }
        }
        go(b, dx, dy);
    };
    if dx.abs() > 1e-6 || dy.abs() > 1e-6 {
        shift(&mut new_box, dx, dy);
    }
    if !small_width_patch && (new_box.rect.w - old_w).abs() >= 0.5 {
        decline!("the reflowed width changed");
    }
    if small_width_patch
        && candidate.style.height.is_auto()
        && (new_box.rect.h - old_h).abs() >= 0.5
    {
        decline!("the auto-height small width candidate changed height");
    }
    if dx.abs() > 1e-6 || dy.abs() > 1e-6 {
        for t in engine.texts.iter_mut() {
            let t = make_text_mut(t);
            t.rect.x += dx;
            t.rect.y += dy;
            t.baseline += dy;
        }
        for im in engine.images_out.iter_mut() {
            im.rect.x += dx;
            im.rect.y += dy;
        }
    }
    let cell_hits = engine.cell_hits;
    let cell_misses = engine.cell_misses;
    let row_hits = engine.row_hits;
    let row_misses = engine.row_misses;
    let delta = new_box.rect.h - old_h;
    let same_box = delta.abs() < 0.5
        && (new_box.rect.y - old_y).abs() < 0.5
        && (new_box.rect.w - old_w).abs() < 0.5;
    if promoted_flex {
        if new_box.rect.x != old_x
            || new_box.rect.y != old_y
            || new_box.rect.w != old_w
            || !new_box.rect.h.is_finite()
            || new_box.rect.h < 0.0
        {
            if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!(
                    "[incremental] flex-box-change old=({:.4},{:.4},{:.4},{:.4}) new=({:.4},{:.4},{:.4},{:.4})",
                    old_x, old_y, old_w, old_h,
                    new_box.rect.x, new_box.rect.y, new_box.rect.w, new_box.rect.h
                );
            }
            decline!("a flex ancestor box changed");
        }
        // Only the auto height may change. Its content box and scroll width
        // must stay exactly the same; the height delta then propagates through
        // the normal following-sibling/auto-ancestor path below. Scrollbar
        // state and every flex input are still checked by flex_subtree_ok.
        if new_box.content.x != candidate.content.x
            || new_box.content.y != candidate.content.y
            || new_box.content.w != candidate.content.w
            || new_box.scroll_size.w != candidate.scroll_size.w
            || !new_box.scroll_size.h.is_finite()
        {
            decline!("a flex ancestor scroll size changed");
        }
        if !flex_subtree_ok(candidate, &new_box) {
            decline!("flex inputs, child count or scrollbars changed");
        }
    }
    if root_meet {
        if new_box.rect.x != old_x
            || new_box.rect.y != old_y
            || new_box.rect.w != old_w
            || new_box.rect.h != old_h
            || box_scrollbars(&new_box) != box_scrollbars(candidate)
        {
            if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!(
                    "[incremental] root-box-change old=({:.4},{:.4},{:.4},{:.4}) new=({:.4},{:.4},{:.4},{:.4}) scroll_old={:?} scroll_new={:?}",
                    old_x, old_y, old_w, old_h,
                    new_box.rect.x, new_box.rect.y, new_box.rect.w, new_box.rect.h,
                    candidate.scroll_size, new_box.scroll_size
                );
            }
            decline!("the shared ancestor box changed");
        }
    }
    let scrollbars_same = box_scrollbars(&new_box) == box_scrollbars(candidate);
    if absolute_candidate {
        // Out of flow: the box may change height and (for bottom anchoring)
        // y, but its x, width and scrollbar state must stay exact.
        if !new_box.rect.x.is_finite()
            || !new_box.rect.y.is_finite()
            || !new_box.rect.w.is_finite()
            || !new_box.rect.h.is_finite()
            || new_box.rect.h < 0.0
            || (new_box.rect.x - old_x).abs() >= 0.5
            || (new_box.rect.w - old_w).abs() >= 0.5
            || !scrollbars_same
        {
            if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!(
                    "[incremental] abs-box-change old=({:.4},{:.4},{:.4},{:.4}) new=({:.4},{:.4},{:.4},{:.4}) scroll_old={:?} scroll_new={:?}",
                    old_x, old_y, old_w, old_h,
                    new_box.rect.x, new_box.rect.y, new_box.rect.w, new_box.rect.h,
                    box_scrollbars(candidate), box_scrollbars(&new_box)
                );
            }
            decline!("an absolute candidate changed width, x or scrollbars");
        }
    } else if fixed_height {
        // In flow: only the used height may change in place; the origin,
        // width and scrollbar state must stay exact. The height delta below
        // shifts following siblings and grows auto-height ancestors.
        if !new_box.rect.x.is_finite()
            || !new_box.rect.y.is_finite()
            || !new_box.rect.w.is_finite()
            || !new_box.rect.h.is_finite()
            || new_box.rect.h < 0.0
            || (new_box.rect.x - old_x).abs() >= 0.5
            || (new_box.rect.y - old_y).abs() >= 0.5
            || (!small_width_patch && (new_box.rect.w - old_w).abs() >= 0.5)
            || !scrollbars_same
        {
            if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!(
                    "[incremental] fixed-box-change old={:?} new={:?} delta={:.2} dx={:.2} dy={:.2} scroll_old={:?} scroll_new={:?}",
                    (old_x, old_y, old_w, old_h),
                    (new_box.rect.x, new_box.rect.y, new_box.rect.w, new_box.rect.h),
                    delta, dx, dy, box_scrollbars(candidate), box_scrollbars(&new_box)
                );
            }
            decline!("a fixed-height candidate changed more than its height");
        }
    }
    // A reflow with the same box still replaces the subtree: the text or
    // content inside it can differ (testsite's `#frames` counter changes
    // "10" to "18": same box, new glyphs). The swap below only needs a height
    // change to propagate; with delta 0 no following sibling moves and no
    // ancestor grows, so the path handles it as is. Declining here forced a
    // full document layout for every same-size text change.
    if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
        eprintln!(
            "[incremental] candidate <{}> id={:?} w {:.1}->{:.1} h {:.1}->{:.1} delta={:.1} boxes={boxes_built}",
            doc.tag_name(node),
            doc.attr(node, "id"),
            old_w,
            new_box.rect.w,
            old_h,
            new_box.rect.h,
            delta
        );
    }
    // Otherwise a height change has to propagate through auto-height block
    // ancestors, and only a chain with no following sibling can do that. Once
    // the chain reaches an out-of-flow box, that box positions against its own
    // containing block; require its old height to already cover the child, so
    // it is not shrink-wrapping it.
    // The boxes whose bottom edge moves down by `delta`: the candidate itself
    // and each auto-height block ancestor the shift grows. An out-of-flow box
    // anchored to one of them with a `bottom` offset moves with it.
    let mut heights: Vec<Vec<usize>> = Vec::new();
    // Following siblings to shift, level by level, validated once the set of
    // boxes that grow is known.
    let mut levels: Vec<(Vec<usize>, usize)> = Vec::new();
    // Filled below, after `heights`; declared here so the shift loop can use it.
    let mut grown: Vec<Rect> = Vec::new();
    let mut shifted_movers: Vec<Rect> = Vec::new();
    let mut shifted_grown: Vec<Rect> = Vec::new();
    // Boxes that ride along with the growth: the following siblings at each
    // level, moved rigidly by `delta`. Each entry is a parent path and the
    // first child index of the shifted suffix (one range per level instead of
    // one path vector per shifted box).
    let mut shifted: Vec<(Vec<usize>, usize)> = Vec::new();
    if !same_box {
        let mut cur = candidate_path.clone();
        loop {
            if absolute_candidate {
                // Out of flow: nothing above the candidate moves.
                break;
            }
            if cur.is_empty() {
                // Reached the root; nothing above it moves.
                break;
            }
            let parent_path = cur[..cur.len() - 1].to_vec();
            let parent = box_at(root, &parent_path).unwrap();
            if matches!(parent.style.position, Position::Absolute | Position::Fixed) {
                // An out-of-flow box sizes to its content and its siblings sit
                // against a different container, so nothing above it moves.
                break;
            }
            let child_index = *cur.last().unwrap();
            let flex_col = parent.kind == LayoutKind::Flex
                && matches!(parent.style.display, Display::Flex | Display::InlineFlex)
                && parent.style.flex_direction == FlexDirection::Column;
            let flex_row = parent.kind == LayoutKind::Flex
                && matches!(parent.style.display, Display::Flex | Display::InlineFlex)
                && parent.style.flex_direction == FlexDirection::Row;
            let mut no_sibling_shift = false;
            let mut flex_absorb = false;
            if parent.kind != LayoutKind::Block || parent.style.display != Display::Block {
                // A non-block ancestor can absorb a child height change only
                // when its own box size does not depend on the dirty subtree:
                // a definite px height, and the candidate is its only child
                // (so no following sibling needs to move). Inline formatting
                // context ancestors and definite-height table cells qualify
                // only if the new child box fits (a table cell grows to fit
                // even when it clips); an inline box with a definite height
                // may clip instead.
                let definite_px = matches!(parent.style.height, veyra_css::Length::Px(_));
                let single_child = parent.children.len() == 1
                    && child_index == 0
                    && !candidate_is_pseudo
                    && parent.node.map_or(false, |pn| {
                        let rc = doc.rendered_children_slice(pn);
                        rc.len() == 1 && rc[0] == node
                    });
                let inline_ancestor = parent.kind == LayoutKind::Inline
                    && matches!(parent.style.display, Display::Inline | Display::InlineBlock);
                let table_cell = parent.kind == LayoutKind::TableCell
                    && parent.style.display == Display::TableCell;
                let mut absorb = definite_px
                    && single_child
                    && parent.style.float == Float::None
                    && (inline_ancestor || table_cell);
                if absorb {
                    let pc = parent.content;
                    let fits = new_box.rect.x >= pc.x - 0.5
                        && new_box.rect.y >= pc.y - 0.5
                        && new_box.rect.right() <= pc.right() + 0.5
                        && new_box.rect.bottom() + new_box.margin.bottom <= pc.bottom() + 0.5;
                    absorb = if table_cell { fits } else { fits || parent.style.clips_children() };
                }
                let mut flex_ok = false;
                if flex_col || flex_row {
                    let parent_in_flex_col = parent_path.len() >= 2 && {
                        let gp = &parent_path[..parent_path.len() - 1];
                        box_at(root, gp).is_some_and(|g| {
                            g.kind == LayoutKind::Flex
                                && g.style.flex_direction == FlexDirection::Column
                        })
                    };
                    if flex_row {
                        // Row: following siblings keep their x and y unless the
                        // row's cross size grows. Height propagates only when
                        // this child drives the row height.
                        let child_old_h = box_at(root, &cur)
                            .map_or(new_box.rect.h, |b| b.rect.h);
                        let driven = (parent.content.h - child_old_h).abs() < 0.5;
                        if driven {
                            no_sibling_shift = true;
                            flex_ok = true;
                        } else if delta.abs() < 0.5 {
                            no_sibling_shift = true;
                            flex_absorb = true;
                            flex_ok = true;
                        }
                    } else {
                        // Column: following siblings shift down; a flex item
                        // whose used height is fixed by its parent absorbs.
                        flex_ok = true;
                        if parent_in_flex_col
                            && parent.style.height.is_auto()
                            && parent.style.flex_grow > 0.0
                            && parent.style.flex_shrink > 0.0
                            && parent.style.min_height == veyra_css::Length::Px(0.0)
                        {
                            flex_absorb = true;
                        }
                    }
                    if flex_ok {
                        levels.push((parent_path.clone(), child_index));
                        if !flex_absorb && parent.style.height.is_auto() && !parent_path.is_empty() {
                            heights.push(parent_path.clone());
                        }
                        if flex_absorb || !parent.style.height.is_auto() {
                            break;
                        }
                        // Row: siblings do not shift; rewrite the last level so
                        // the shift loop skips following siblings.
                        if no_sibling_shift {
                            if let Some(last) = levels.last_mut() {
                                last.1 = parent.children.len().saturating_sub(1);
                            }
                        }
                        cur = parent_path;
                        continue;
                    }
                }
                if !absorb {
                    if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                        let pn = parent.node;
                        eprintln!(
                            "[incremental] bad-ancestor <{}> id={:?} class={:?} kind={:?} display={:?} pos={:?} float={:?} h_auto={} h={:?} ov={:?}/{:?} rect={:?}",
                            pn.map(|n| doc.tag_name(n)).unwrap_or("?"), pn.and_then(|n| doc.attr(n, "id")), pn.and_then(|n| doc.attr(n, "class")),
                            parent.kind, parent.style.display, parent.style.position, parent.style.float,
                            parent.style.height.is_auto(), parent.style.height,
                            parent.style.overflow_x, parent.style.overflow_y, parent.rect
                        );
                    }
                    decline!("an ancestor is not a plain block");
                }
            }
            if parent.style.float != Float::None {
                decline!("an ancestor floats");
            }
            levels.push((parent_path.clone(), child_index));
            // The root box is the initial containing block: its height is the
            // viewport's, so content growth does not change it.
            let auto = parent.style.height.is_auto() && !parent_path.is_empty();
            if auto {
                heights.push(parent_path.clone());
            } else {
                // A definite height absorbs the change for everything above.
                break;
            }
            cur = parent_path;
        }
        // Only the document's own flow is left; if its total height grows the
        // root box grows with it, which `finish_tree` records.
    }
    if delta < -0.5 && !heights.is_empty() {
        // A shrink through an auto-height ancestor that currently sits at the
        // viewport clamp (body min-height:100vh) can stop clamping when the
        // content falls below the viewport. The incremental box algebra does
        // not model that floor, so refuse the patch and take the full pass.
        let crosses_viewport_clamp = heights.iter().any(|hp| {
            box_at(root, hp).is_some_and(|b| {
                b.rect.h >= tree.viewport.h - 0.5 && b.rect.h + delta < tree.viewport.h - 0.5
            })
        });
        if crosses_viewport_clamp {
            decline!("an auto-height ancestor shrink crosses the viewport clamp");
        }
    }
    // The boxes whose bottom edge moves down by `delta`: the candidate itself
    // and each ancestor the loop above grows.
    let mut any_out_of_flow = false;
    for (parent_path, child_index) in &levels {
        let parent = box_at(root, parent_path).unwrap();
        for s in parent.children.iter().skip(child_index + 1) {
            if !rigid_shift_plain(s) {
                any_out_of_flow = true;
                break;
            }
            // `clear` would measure itself against the floats of the box that
            // just grew, which are only laid out inside its new box.
            if s.style.clear != Clear::None {
                decline!("a following sibling has clearance");
            }
        }
        if any_out_of_flow {
            break;
        }
    }
    if !any_out_of_flow {
        for (parent_path, child_index) in &levels {
            let parent = box_at(root, parent_path).unwrap();
            let start = child_index + 1;
            if start < parent.children.len() {
                shifted.push((parent_path.clone(), start));
            }
        }
    } else {
        if let Some(b) = box_at(root, &candidate_path) {
            grown.push(b.rect);
        }
        for p in &heights {
            if let Some(b) = box_at(root, p) {
                grown.push(b.rect);
            }
        }
        // Every box the shift moves: the candidate and each following sibling
        // at every level. An out-of-flow box is placed against one of these
        // and moves with it, or against something that does not move and
        // stays put.
        let mut movers: Vec<Rect> = Vec::new();
        if let Some(b) = box_at(root, &candidate_path) {
            movers.push(b.rect);
        }
        for (parent_path, child_index) in &levels {
            let parent = box_at(root, parent_path).unwrap();
            for s in parent.children.iter().skip(child_index + 1) {
                movers.push(s.rect);
            }
        }
        for (parent_path, child_index) in &levels {
            let parent = box_at(root, parent_path).unwrap();
            for s in parent.children.iter().skip(child_index + 1) {
                if !rigid_shift_ok(s, &movers, &grown) {
                    decline!("a following sibling cannot be shifted rigidly");
                }
                if s.style.clear != Clear::None {
                    decline!("a following sibling has clearance");
                }
            }
            let start = child_index + 1;
            if start < parent.children.len() {
                shifted.push((parent_path.clone(), start));
            }
        }
        shifted_movers = movers;
        shifted_grown = grown;
    }
    let mut shift_nodes = NodeBitset::new();
    let mut stay_nodes = NodeBitset::new();
    for (parent_path, start) in &shifted {
        let parent = box_at(root, parent_path).unwrap();
        for b in parent.children.iter().skip(*start) {
            if let Some(n) = b.node {
                collect_dom_subtree_bits(doc, n, &mut shift_nodes);
            }
            if any_out_of_flow {
                collect_unmoved_bits(doc, b, &shifted_movers, &shifted_grown, &mut stay_nodes);
            }
        }
    }
    let has_deferred_shifts = patched_child_shifts
        .as_ref()
        .is_some_and(|v| v.iter().any(|d| d.abs() > 1e-6))
        || patched_text_shifts.iter().any(|(_, d)| d.abs() > 1e-6);
    let (geom_same, root_geom_ok, texts_same) = if same_box {
        let old_box = box_at(tree.root.as_ref().unwrap(), &candidate_path).unwrap();
        let root_ok = finish_root_geometry_eq(old_box, &new_box);
        if has_deferred_shifts {
            // Child boxes and text runs are shifted after the swap; the
            // whole-subtree equality check sees unshifted copies, so skip it
            // and let finish_tree refresh the candidate maps.
            (false, root_ok, false)
        } else {
            (
                finish_geometry_eq(old_box, &new_box),
                root_ok,
                finish_texts_eq(tree, &old_nodes, &engine.texts),
            )
        }
    } else {
        (false, false, false)
    };
    let finish_unchanged = geom_same && texts_same;
    if track_paint && finish_unchanged {
        let old_box = box_at(tree.root.as_ref().unwrap(), &candidate_path).unwrap();
        copy_paint_bounds(old_box, &mut new_box);
    }
    let simple_shift_patch = !same_box
        && delta.abs() >= 1e-4
        && heights.is_empty()
        && !shifted.is_empty()
        && !shift_nodes.is_empty()
        && !any_out_of_flow
        && !has_deferred_shifts
        && patched_child_shifts.is_none()
        && patched_style_updates.is_none()
        && !absolute_candidate
        && fixed_height
        && stay_nodes.is_empty()
        && !root_meet;
    let try_incremental_maps = (root_geom_ok
        && !finish_unchanged
        && delta.abs() < 1e-4
        && heights.is_empty()
        && shifted.is_empty()
        && shift_nodes.is_empty()
        && !tree.last_maps_dirty)
        || (simple_shift_patch && !tree.last_maps_dirty);
    if let Some(t) = analysis_t {
        add_layout_sub(12, t.elapsed().as_nanos() as u64);
    }
    let prof_post = prof_sub;
    let mut post_t = prof_post.then(Instant::now);
    let mut post_boxes_ns: u64 = 0;
    let mut swap_collect_ns: u64 = 0;
    let mut swap_paths_ns: u64 = 0;
    let mut paths_update_ns: u64 = 0;
    let mut paths_remove_ns: u64 = 0;
    let mut swap_assign_ns: u64 = 0;
    let mut swap_tail_ns: u64 = 0;
    let mut post_text_ns: u64 = 0;
    let mut post_image_ns: u64 = 0;
    let mut text_retain_ns: u64 = 0;
    let mut text_splice_ns: u64 = 0;
    let mut text_shift_ns: u64 = 0;
    let mut text_patched_ns: u64 = 0;
    let collect_new_nodes = track_paint || try_incremental_maps;
    let mut new_nodes = NodeBitset::new();
    if !track_paint {
        // Geometry readers copy complete maps. No damage or map deltas
        // are available to a consumer of this mirror.
        tree.last_damage_full = true;
        tree.last_maps_full = true;
    }
    if prof_post {
        swap_collect_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    let mut seen_nodes = NodeBitset::empty_like(&old_nodes);
    if prof_post {
        post_t = Some(Instant::now());
    }
    let inserted_paths = {
        let old_box_ref = tree
            .root
            .as_ref()
            .and_then(|r| box_at(r, &candidate_path));
        let mut path = candidate_path.clone();
        update_box_paths(
            &new_box,
            &mut path,
            &mut tree.box_paths,
            &mut seen_nodes,
            &mut new_nodes,
            collect_new_nodes,
            old_box_ref,
        )
    };
    if track_paint {
        for n in old_nodes.iter().chain(new_nodes.iter()) {
            tree.last_changed_boxes.insert(n);
            tree.last_changed_texts.insert(n);
        }
    }
    if prof_post {
        paths_update_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    // Reused children that only moved vertically keep their stored boxes,
    // metrics and paint bounds; the finish shifts them instead of walking.
    let rigid_child_shifts: Option<Vec<f32>> = if try_incremental_maps
        && !simple_shift_patch
        && patched_child_shifts.is_some()
        && patched_style_updates.is_some()
    {
        let shifts = patched_child_shifts.as_ref().unwrap();
        let mut changed = vec![false; shifts.len()];
        for &i in &patched_fresh_children {
            if i < changed.len() {
                changed[i] = true;
            }
        }
        // style_updates only adopts a newer style handle whose value matched,
        // so those children are still rigid.
        let _ = &patched_style_updates;
        let v: Vec<f32> = shifts
            .iter()
            .enumerate()
            .map(|(i, &dy)| {
                let ok = !changed[i]
                    && new_box
                        .children
                        .get(i)
                        .is_some_and(|c| rigid_shift_child_ok(c));
                if ok { dy } else { f32::NAN }
            })
            .collect();
        Some(v)
    } else {
        None
    };
    let mut removed_paths = 0u64;
    for n in old_nodes.iter() {
        if !seen_nodes.contains(n) && tree.box_paths.remove(&n).is_some() {
            removed_paths += 1;
        }
    }
    PATCH_PATH_REMOVES.with(|c| c.set(c.get() + removed_paths));
    PATCH_PATH_INSERTS.with(|c| c.set(c.get() + inserted_paths));
    if prof_post {
        paths_remove_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        swap_paths_ns = paths_update_ns + paths_remove_ns;
        post_t = Some(Instant::now());
    }
    let root = tree.root.as_mut().unwrap();
    *box_at_mut(root, &candidate_path).unwrap() = new_box;
    if let Some(shifts) = patched_child_shifts {
        // The old subtree now dropped its Rc handles, so shifting a reused
        // child mutates the shared box in place (no mirror copy).
        let patched = box_at_mut(root, &candidate_path).unwrap();
        for (i, sdy) in shifts.into_iter().enumerate() {
            if sdy.abs() > 1e-6 {
                if let Some(ch) = patched.children.get_mut(i) {
                    translate_box_subtree_y(ch, sdy);
                }
            }
        }
    }
    if let Some(updates) = patched_style_updates {
        let patched = box_at_mut(root, &candidate_path).unwrap();
        for (i, st) in updates {
            if let Some(ch) = patched.children.get_mut(i) {
                if !Rc::ptr_eq(&ch.style, &st) {
                    ch.style = st;
                }
            }
        }
    }
    for p in &heights {
        if let Some(b) = box_at_mut(root, p) {
            b.rect.h = (b.rect.h + delta).max(0.0);
            b.content.h = (b.content.h + delta).max(0.0);
        }
    }
    for (parent_path, start) in &shifted {
        if let Some(parent) = box_at_mut(root, parent_path) {
            for ch in parent.children.iter_mut().skip(*start) {
                shift_box_down(ch, delta, &shifted_movers, &shifted_grown);
            }
        }
    }
    if prof_post {
        swap_assign_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    if track_paint {
        for n in shift_nodes.iter() {
            tree.last_changed_boxes.insert(n);
            tree.last_changed_texts.insert(n);
        }
        let mut extra = Vec::new();
        if let Some(r) = tree.root.as_ref() {
            for p in &heights {
                if let Some(b) = box_at(r, p) {
                    if let Some(n) = b.node {
                        extra.push(n);
                    }
                }
            }
            if let Some(n) = r.node {
                extra.push(n);
            }
        }
        tree.last_changed_boxes.extend(extra);
    }
    // A subtree swap can change the document height. The ancestor loop above
    // deliberately skips the root (its box is the initial containing block),
    // so an auto-height root is refreshed here from its moved children and
    // clamped to the viewport, matching `layout_document`.
    if let Some(root) = tree.root.as_mut() {
        if let Some(h) = auto_root_height(root, viewport.h) {
            let ch = (h - root.padding.vertical() - root.border.vertical()).max(0.0);
            if (root.rect.h - h).abs() > 0.005 {
                root.rect.h = h;
                root.content.h = ch;
            }
        }
    }
    if prof_post {
        swap_tail_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_boxes_ns = swap_collect_ns + swap_paths_ns + swap_assign_ns + swap_tail_ns;
        post_t = Some(Instant::now());
    }
    // Replace the old subtree's text and image runs in place, so paint order
    // among the remaining runs is unchanged.
    let mut first_text = tree.texts.len();
    let mut removed_owners = Vec::new();
    let text_scanned = tree.texts.len() as u64;
    let old_bits = &old_nodes;
    let mut kept_len = 0usize;
    tree.texts.retain(|t| {
        let inside = t.node.is_some_and(|n| old_bits.contains(n))
            || t.owner.is_some_and(|n| old_bits.contains(n));
        if inside {
            first_text = first_text.min(kept_len);
            if track_paint {
                removed_owners.push(t.owner);
            }
            false
        } else {
            kept_len += 1;
            true
        }
    });
    if prof_post {
        text_retain_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    if track_paint {
        if tree.paint_edits.len() >= 512 {
            tree.paint_edits.clear();
            tree.paint_tree_id = next_paint_tree_id();
        }
        tree.paint_edits.push(PaintTextEdit {
            at: first_text,
            removed_owners,
            inserted_owners: engine.texts.iter().map(|t| t.owner).collect(),
            hidden_removed,
            hidden_added,
        });
    }
    let inserted_texts = engine.texts.len();
    tree.texts.splice(first_text..first_text, engine.texts);
    if prof_post {
        text_splice_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    // Text fragments of the boxes that rode down with the growth move too.
    // With no moved nodes or no delta there is nothing to shift, so skip the
    // full fragment scan.
    if delta.abs() < 1e-9 || shift_nodes.is_empty() {
        PATCH_TEXT_SHIFT_SKIPPED.with(|c| c.set(c.get() + 1));
        PATCH_TEXT_SHIFT_FRAGMENTS.with(|c| c.set(c.get() + tree.texts.len() as u64));
    } else {
        PATCH_TEXT_SHIFT_SCANS.with(|c| c.set(c.get() + 1));
        for t in tree.texts.iter_mut() {
            let moves = t.node.is_some_and(|n| shift_nodes.contains(n))
                || t.owner.is_some_and(|n| shift_nodes.contains(n));
            let stays = t.node.is_some_and(|n| stay_nodes.contains(n))
                || t.owner.is_some_and(|n| stay_nodes.contains(n));
            if moves && !stays {
                let t = make_text_mut(t);
                t.rect.y += delta;
                t.baseline += delta;
            }
        }
    }
    if prof_post {
        text_shift_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    PATCH_TEXT_SCANNED.with(|c| c.set(c.get() + text_scanned));
    PATCH_TEXT_SPLICED.with(|c| c.set(c.get() + inserted_texts as u64));
    if !patched_text_shifts.is_empty() {
        // Old text run handles are gone after the splice; shifting a reused
        // run now touches its shared Rc in place.
        for (ei, sdy) in patched_text_shifts {
            if sdy.abs() > 1e-6 {
                if let Some(t) = tree.texts.get_mut(first_text + ei) {
                    if Rc::strong_count(t) > 1 {
                        crate::layout::MIRROR_TEXT_COPIES.with(|c| c.set(c.get() + 1));
                    }
                    let t = Rc::make_mut(t);
                    t.rect.y += sdy;
                    t.baseline += sdy;
                }
            }
        }
    }
    if prof_post {
        text_patched_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_text_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    let mut first_image = tree.images.len();
    let mut kept = Vec::with_capacity(tree.images.len());
    for im in tree.images.drain(..) {
        if old_nodes.contains(im.node) {
            first_image = first_image.min(kept.len());
        } else {
            kept.push(im);
        }
    }
    for im in kept.iter_mut() {
        if shift_nodes.contains(im.node) && !stay_nodes.contains(im.node) {
            im.rect.y += delta;
        }
    }
    kept.splice(first_image..first_image, engine.images_out);
    tree.images = kept;
    if prof_post {
        post_image_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        post_t = Some(Instant::now());
    }
    tree.boxes_laid += boxes_built;
    tree.boxes_laid_max = tree.boxes_laid_max.max(boxes_built);
    tree.layout_frames += 1;
    tree.laid_paths_this_flush.push(candidate_path.clone());
    if transformed_candidate {
        tree.last_damage_full = true;
    }
    let mut incremental_ok = false;
    let mut map_path = 0u8;
    if try_incremental_maps {
        let inc_t = prof_sub.then(Instant::now);
        let inc_ok = finish_tree_text_incremental(
            tree,
            &candidate_path,
            &old_nodes,
            &new_nodes,
            if simple_shift_patch { Some((&shift_nodes, delta)) } else { None },
            rigid_child_shifts.as_deref(),
        );
        if let Some(t) = inc_t {
            add_layout_sub(7, t.elapsed().as_nanos() as u64);
        }
        if inc_ok {
            PATCH_INCREMENTAL_FINISHES.with(|c| c.set(c.get() + 1));
            map_path = 1;
            incremental_ok = true;
        } else {
            PATCH_FULL_FINISHES.with(|c| c.set(c.get() + 1));
            tree.last_maps_full = true;
            finish_tree(tree, doc);
            tree.last_maps_dirty = false;
            map_path = 2;
            incremental_ok = true;
        }
    }
    if prof_post {
        add_layout_sub(8, post_boxes_ns);
        add_layout_sub(9, post_text_ns);
        add_layout_sub(10, post_image_ns);
        let map_ns = post_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        let out_t = Instant::now();
        eprintln!(
            "PROBE_POST swap_ns={} text_ns={} image_ns={} map_ns={} map_path={} old_nodes={} new_nodes={} texts_scanned={} texts_inserted={} retain_ns={} splice_ns={} shift_ns={} patched_ns={} collect_ns={} paths_ns={} assign_ns={} tail_ns={} paths_update_ns={} paths_remove_ns={}",
            post_boxes_ns,
            post_text_ns,
            post_image_ns,
            map_ns,
            map_path,
            old_nodes.len(),
            new_nodes.len(),
            text_scanned,
            inserted_texts,
            text_retain_ns,
            text_splice_ns,
            text_shift_ns,
            text_patched_ns,
            swap_collect_ns,
            swap_paths_ns,
            swap_assign_ns,
            swap_tail_ns,
            paths_update_ns,
            paths_remove_ns
        );
        add_layout_sub(15, out_t.elapsed().as_nanos() as u64);
    }
    // A combined root reflow always refreshes the full post-order maps
    // (scroll sizes, metrics, document size) in the caller; only the layout
    // pass itself was shared.
    let tail_t = prof_sub.then(Instant::now);
    tree.last_single_unchanged = if root_meet { false } else { finish_unchanged || incremental_ok };
    let _ = (cell_hits, cell_misses, row_hits, row_misses);
    tree.cell_widths = cell_widths;
    tree.row_layouts = row_layouts;
    tree.table_geometry = table_geometry;
    tree.line_cache = line_cache;
    if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
        eprintln!(
            "[incremental] accepted: <{}> id={:?} nodes={} h {:.1}->{:.1} delta={:.1}",
            doc.tag_name(node),
            doc.attr(node, "id"),
            dirty.len(),
            old_h,
            old_h + delta,
            delta
        );
    }
    debug_print_line_cache();
    if let Some(t) = tail_t {
        add_layout_sub(17, t.elapsed().as_nanos() as u64);
    }
    true
}

/// Fills `out` with each element's border box, border widths and scrollable
/// overflow extent, returning the right and bottom edges of this subtree so a
/// parent can fold its descendants' overflow into its own extent.
///
/// `detached` carries the extents of out-of-flow boxes up to the box that
/// established their containing block: an absolutely positioned box extends
/// the scrollable area of that containing block and its ancestors, not of the
/// boxes it happens to be nested in. A box that is positioned against the
/// initial containing block belongs to none of them (the document's scroll
/// size is computed separately, from every box).
fn collect_metrics(
    b: &LayoutBox,
    text_bounds: &NodeMap<(f32, f32)>,
    detached: &mut Vec<(Rect, f32, f32)>,
    out: &mut NodeMap<ElementMetrics>,
) -> (f32, f32) {
    let pad = b.padding_box();
    // A box's scrollable area starts at its own padding box; only content that
    // reaches past that edge extends it (the box's border box is not itself
    // overflow, which kept `scrollHeight` a border too tall).
    let mut right = pad.right();
    let mut bottom = pad.bottom();
    if let Some((tr, tb)) = b.node.and_then(|n| text_bounds.get(&n)) {
        right = right.max(*tr);
        bottom = bottom.max(*tb);
    }
    for c in &b.children {
        let (r, bo) = collect_metrics(c, text_bounds, detached, out);
        match c.abs_cb {
            Some(cb) => detached.push((cb, r, bo)),
            None => {
                right = right.max(r);
                bottom = bottom.max(bo);
            }
        }
    }
    // Absorb the out-of-flow boxes this box is the containing block for.
    let mut i = 0;
    while i < detached.len() {
        let (cb, r, bo) = detached[i];
        let same_cb = (cb.x - pad.x).abs() < 0.5
            && (cb.y - pad.y).abs() < 0.5
            && (cb.w - pad.w).abs() < 0.5
            && (cb.h - pad.h).abs() < 0.5;
        if same_cb {
            right = right.max(r);
            bottom = bottom.max(bo);
            detached.remove(i);
        } else {
            i += 1;
        }
    }
    // A scroll container follows overflowing content with its own end padding
    // (Chromium's `scrollHeight` counts the bottom padding); a box that does
    // not scroll, or that has no overflow on an axis, does not.
    let (end_r, end_b) = if b.style.clips_children() {
        (
            if right > pad.right() + 0.5 { b.padding.right } else { 0.0 },
            if bottom > pad.bottom() + 0.5 { b.padding.bottom } else { 0.0 },
        )
    } else {
        (0.0, 0.0)
    };
    // A generated box has no DOM node of its own: its overflow belongs to the
    // host element's scrollable area, which is what a scroll container sees.
    if b.pseudo.is_none() && b.kind != LayoutKind::Text {
        if let Some(node) = b.node {
            let scroll = Size::new(
                (right - pad.x + end_r).max(pad.w).max(0.0),
                (bottom - pad.y + end_b).max(pad.h).max(0.0),
            );
            out.entry(node)
                .and_modify(|m| {
                    // An inline element owns one box per line; its metrics
                    // cover all of them.
                    m.border_box = m.border_box.union(&b.rect);
                    m.scroll.w = m.scroll.w.max(scroll.w);
                    m.scroll.h = m.scroll.h.max(scroll.h);
                })
                .or_insert(ElementMetrics { border_box: b.rect, border: b.border, scroll });
        }
    }
    // The parent's scrollable area sees this box's border box, its own
    // overflow (a text line taller than its 10px cell) and its margins.
    (
        (right + end_r).max(b.rect.right()) + b.margin.right,
        (bottom + end_b).max(b.rect.bottom()) + b.margin.bottom,
    )
}

/// The transform a box applies to itself and its subtree, in document
/// coordinates (its `transform` about its `transform-origin`).
fn box_transform(b: &LayoutBox) -> Option<veyra_css::style::Transform2D> {
    use veyra_css::style::Transform2D;
    let t = b.style.transform?.resolve(b.rect.w, b.rect.h);
    if t.is_identity() {
        return None;
    }
    let ox = b.rect.x + b.style.transform_origin.0.resolve(b.rect.w).unwrap_or(b.rect.w / 2.0);
    let oy = b.rect.y + b.style.transform_origin.1.resolve(b.rect.h).unwrap_or(b.rect.h / 2.0);
    Some(veyra_css::style::Transform2D::translate(ox, oy).multiply(&t).multiply(&veyra_css::style::Transform2D::translate(-ox, -oy)))
}

/// Axis-aligned bounds of `r` mapped through `t`.
fn transform_rect(r: Rect, t: &veyra_css::style::Transform2D) -> Rect {
    let pts = [t.apply(r.x, r.y), t.apply(r.right(), r.y), t.apply(r.x, r.bottom()), t.apply(r.right(), r.bottom())];
    let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (x, y) in pts {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn collect_boxes(
    b: &LayoutBox,
    own: &mut NodeMap<(Rect, LayoutKind)>,
    generated: &mut NodeMap<Rect>,
) {
    collect_boxes_xf(b, own, generated, None);
}

/// `xf` is the accumulated transform of the ancestors. Like Chromium's
/// `getBoundingClientRect`, a transformed box reports the bounds of its
/// transformed border box: a drawer parked off-screen with
/// `translateX(-100%)` measures at x = -320, not at its layout position.
fn collect_boxes_xf(
    b: &LayoutBox,
    own: &mut NodeMap<(Rect, LayoutKind)>,
    generated: &mut NodeMap<Rect>,
    xf: Option<veyra_css::style::Transform2D>,
) {
    let xf = match (xf, box_transform(b)) {
        (Some(p), Some(l)) => Some(p.multiply(&l)),
        (p, l) => l.or(p),
    };
    let rect = match &xf {
        Some(t) => transform_rect(b.rect, t),
        None => b.rect,
    };
    // A generated box carries its host's node id but has no DOM node of its
    // own. Its geometry belongs to the host, as in Chromium: an `<a>` whose
    // only content is a `::before` icon measures 24x24, not 0x0. A generated
    // box taken out of flow is not part of it, exactly like an out-of-flow
    // child element.
    if b.pseudo.is_some() && b.style.position.is_out_of_flow() {
        return;
    }
    if let Some(node) = b.node {
        if b.kind != LayoutKind::Text {
            if b.pseudo.is_some() {
                generated.entry(node).and_modify(|r| *r = r.union(&rect)).or_insert(rect);
            } else {
                own.entry(node)
                    .and_modify(|(r, _)| *r = r.union(&rect))
                    .or_insert((rect, b.kind));
            }
        }
    }
    for c in &b.children {
        collect_boxes_xf(c, own, generated, xf);
    }
}

/// Horizontal space reserved by active floats on the line at `y`.
fn float_insets(floats: &[(Rect, Float)], y: f32, line_h: f32, content: Rect) -> (f32, f32) {
    let mut left = 0.0f32;
    let mut right = 0.0f32;
    for (fr, side) in floats {
        if fr.bottom() <= y + 0.5 || fr.y >= y + line_h {
            continue;
        }
        match side {
            Float::Left => left = left.max(fr.right() - content.x),
            Float::Right => right = right.max(content.right() - fr.x),
            _ => {}
        }
    }
    (left.max(0.0), right.max(0.0))
}

fn kind_for(style: &ComputedStyle, tag: &str) -> LayoutKind {
    match style.display {
        Display::Flex | Display::InlineFlex => LayoutKind::Flex,
        Display::Grid | Display::InlineGrid => LayoutKind::Grid,
        Display::Table | Display::InlineTable => LayoutKind::Table,
        Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup => {
            LayoutKind::TableRow
        }
        Display::TableCell => LayoutKind::TableCell,
        Display::TableCaption => LayoutKind::TableCaption,
        _ => {
            if matches!(tag, "img" | "video" | "canvas" | "iframe" | "object" | "svg") {
                LayoutKind::Replaced
            } else if is_form_control(tag) && tag != "button" {
                // A `<button>` is a container: Chromium lays out its children
                // (labels, icons, spans) like any other box, with the button
                // shrink-wrapping them. Only `<input>`-style controls draw a
                // synthesised label.
                LayoutKind::Form
            } else if style.display.is_inline_level() {
                LayoutKind::Inline
            } else {
                LayoutKind::Block
            }
        }
    }
}

/// Elements Chromium sizes like a button: shrink-to-fit at `width: auto`.
fn is_button_like(doc: &Document, node: NodeId, tag: &str) -> bool {
    match tag {
        "button" => true,
        "input" => matches!(
            doc.attr(node, "type").map(|t| t.to_ascii_lowercase()).as_deref(),
            Some("submit" | "button" | "reset")
        ),
        _ => false,
    }
}

fn is_form_control(tag: &str) -> bool {
    matches!(tag, "input" | "button" | "select" | "textarea")
}

/// Elements whose intrinsic size comes from their attributes or content
/// rather than their children (`svg` included: an icon's box is its viewport).
fn is_replaced_tag(tag: &str) -> bool {
    matches!(tag, "img" | "svg" | "video" | "canvas" | "iframe" | "object")
}

/// A flex container's children include anonymous items for bare text runs,
/// so `<div class="flex">1</div>` still renders its text.
#[derive(Clone, Copy)]
enum FlexItem {
    Node(NodeId),
    Text(NodeId),
    /// A generated `::before`/`::after` box. It has no DOM node of its own, so
    /// it carries its originating element and which pseudo it is.
    Pseudo(NodeId, PseudoElement),
}

impl FlexItem {
    fn node(self) -> NodeId {
        match self {
            FlexItem::Node(n) | FlexItem::Text(n) | FlexItem::Pseudo(n, _) => n,
        }
    }
}

struct Engine<'a> {
    doc: &'a Document,
    styles: &'a StyleEngine,
    fonts: &'a dyn TextMeasure,
    images: &'a dyn ImageInfo,
    viewport: Size,
    /// Width of the initial containing block: the viewport minus the scrollbar
    /// strip a `scrollbar-gutter: stable` root reserves. Fixed boxes size
    /// against this, not against the full viewport.
    icb_w: f32,
    texts: Vec<Rc<TextFragment>>,
    /// Indices into `texts` of the fragments each node (text node or owning
    /// element) produced, kept in step by `push_text`/`discard_since`, so a
    /// moved subtree finds its fragments without scanning all of them.
    text_index: veyra_dom::NodeMap<Vec<u32>>,
    images_out: Vec<ImagePlacement>,
    cb_stack: Vec<Rect>,
    measuring: u32,
    depth: u32,
    /// Floats from enclosing blocks whose vertical range can affect inline
    /// content laid out inside this subtree.
    active_floats: Vec<(Rect, Float)>,
    /// Bottom edges of floats seen inside each open block formatting context.
    /// An overflow BFC contains its descendants' floats, not just the floats
    /// that are its direct children (Debian's carousel wrapper is 0px tall
    /// without this: the floated slides sit inside a plain `.inner` div).
    bfc_float_bottoms: Vec<f32>,
    /// `text-indent` for the first line box of the next block that produces
    /// one; consumed by inline layout.
    pending_indent: f32,
    /// Set by flex/grid layout, which places items itself and therefore owns
    /// their auto margins. Consumed by the next `layout_element` call only, so
    /// the item's own descendants still centre themselves normally.
    suppress_auto_margins: bool,
    /// Buttons whose shrink-to-fit width is being measured; measuring lays
    /// the button out again, which must not ask for its fit width anew.
    fitting_buttons: Vec<NodeId>,
    /// Half-widths of the collapsed edges around the cell currently being
    /// laid out. `layout_element` consumes it once, so cell content starts
    /// inside half of each shared edge while the table paints the full edge.
    cell_border: Option<Edges>,
    /// Per-pass memo of intrinsic measurements; the DOM and styles cannot
    /// change during one layout pass.
    atomic_cache: HashMap<(NodeId, u32, Option<u32>), (f32, f32)>,
    /// First baseline of each measured inline flex/grid container, from its
    /// border-box top, taken from its first item (CSS Flexbox §8.5).
    flex_baselines: HashMap<NodeId, f32>,
    /// The document's `<base href>`, found once per pass: looking it up walks
    /// the whole tree, and doing that per image made IANA's 1,400-row table
    /// (two images a row) quadratic.
    base_url_cache: std::cell::OnceCell<Url>,
    /// Intrinsic image sizes for this pass. Tables and shrink-to-fit boxes
    /// measure an image many times; each lookup re-read `srcset` and
    /// re-resolved the URL.
    img_size_cache: std::cell::RefCell<HashMap<NodeId, Option<Size>>>,
    /// Content width of the block container whose line boxes are being
    /// built: what an atomic inline's percentage width resolves against.
    inline_cb_w: Option<f32>,
    max_content_cache: HashMap<NodeId, f32>,
    min_content_cache: HashMap<NodeId, f32>,
    /// Per-page cell intrinsic widths (`LayoutTree::cell_widths`), borrowed
    /// for the duration of one pass; hits and misses count reads of it.
    cell_widths: &'a mut HashMap<u64, CellWidthEntry>,
    cell_hits: u64,
    cell_misses: u64,
    row_layouts: &'a mut HashMap<u64, RowLayoutEntry>,
    table_geometry: &'a mut NodeMap<TableGeometry>,
    row_hits: u64,
    row_misses: u64,
    /// Plain-paragraph line-break plans reused across reflows.
    line_cache: &'a mut HashMap<LinePlanKey, LinePlan>,
    line_cache_on: bool,
    /// Table rows and captions already collected during this layout pass.
    /// Keyed by table node and guarded by the document's child epoch; the
    /// style engine is immutably borrowed for the whole pass, so a pass
    /// cannot change any display or child list under the cache.
    table_rows_cache: std::cell::RefCell<HashMap<NodeId, Rc<CachedTableRows>>>,
    table_cache_epoch: std::cell::Cell<u64>,
    /// List marker indices per parent, built once per parent per pass.
    marker_index_cache: std::cell::RefCell<HashMap<NodeId, Rc<HashMap<NodeId, usize>>>>,
    marker_cache_epoch: std::cell::Cell<u64>,
    /// `VEYRA_DEBUG_GRID`: trace the placement of every grid with more than a
    /// few items. Read once, because the lock behind `env::var_os` is orders of
    /// magnitude slower than the check it guards.
    debug_grid: bool,
    /// Shared parent tracks for the next `layout_element` call when that
    /// element is a `subgrid`; consumed once, like `suppress_auto_margins`.
    pending_subgrid: Option<SubgridCtx>,
    grid_tracks_out: NodeMap<GridTracks>,
    /// Row heights computed by subgrids with shared raw rows during the first
    /// measurement pass, so the parent can contribute them to its own rows.
    subgrid_row_results: HashMap<NodeId, Vec<f32>>,
    /// Current scroll offset, used when resolving fixed-position anchors.
    scroll: Point,
    /// Anchor border boxes by `anchor-name`, in document coordinates.
    anchors: HashMap<String, Rect>,
    /// Resolved style for the next `layout_element` call; consumed once.
    style_override: Option<Rc<ComputedStyle>>,
}

#[derive(Clone, Debug)]
enum SubgridTracks {
    /// Parent tracks already resolved to border-box sizes in pixels.
    Resolved(Vec<f32>),
    /// Parent track sizing functions, used for the first-pass row sizing so
    /// subgrid items can contribute to auto/flexible parent rows.
    Raw(Vec<GridTrack>),
}

#[derive(Clone, Debug)]
struct SubgridAxisCtx {
    tracks: SubgridTracks,
    gap: f32,
    line_names: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
struct SubgridCtx {
    columns: Option<SubgridAxisCtx>,
    rows: Option<SubgridAxisCtx>,
}

fn subgrid_line_names(
    parent: &[Vec<String>],
    start: usize,
    span: usize,
    own: &[Vec<String>],
) -> Vec<Vec<String>> {
    let mut out = vec![Vec::new(); span + 1];
    for i in 0..=span {
        if let Some(line) = parent.get(start + i) {
            out[i].extend(line.iter().cloned());
        }
        if let Some(line) = own.get(i) {
            for name in line {
                if !out[i].contains(name) {
                    out[i].push(name.clone());
                }
            }
        }
    }
    out
}

fn build_subgrid_context(
    cs: &ComputedStyle,
    parent_col_names: &[Vec<String>],
    parent_row_names: &[Vec<String>],
    col_sizes: &[f32],
    col_start: usize,
    col_span: usize,
    row_sizes: Option<&[f32]>,
    row_tracks: Option<&[GridTrack]>,
    row_start: usize,
    row_span: usize,
    gap_x: f32,
    gap_y: f32,
) -> Option<SubgridCtx> {
    if !cs.grid_subgrid_columns && !cs.grid_subgrid_rows {
        return None;
    }
    let mut ctx = SubgridCtx::default();
    if cs.grid_subgrid_columns {
        let sizes: Vec<f32> = (0..col_span)
            .map(|i| col_sizes.get(col_start + i).copied().unwrap_or(0.0))
            .collect();
        ctx.columns = Some(SubgridAxisCtx {
            tracks: SubgridTracks::Resolved(sizes),
            gap: gap_x,
            line_names: subgrid_line_names(
                parent_col_names,
                col_start,
                col_span,
                &cs.grid_subgrid_column_lines,
            ),
        });
    }
    if cs.grid_subgrid_rows {
        let tracks = if let Some(sizes) = row_sizes {
            SubgridTracks::Resolved(
                (0..row_span)
                    .map(|i| sizes.get(row_start + i).copied().unwrap_or(0.0))
                    .collect(),
            )
        } else {
            SubgridTracks::Raw(
                (0..row_span)
                    .map(|i| {
                        row_tracks
                            .and_then(|t| t.get(row_start + i))
                            .cloned()
                            .unwrap_or(GridTrack::Auto)
                    })
                    .collect(),
            )
        };
        ctx.rows = Some(SubgridAxisCtx {
            tracks,
            gap: gap_y,
            line_names: subgrid_line_names(
                parent_row_names,
                row_start,
                row_span,
                &cs.grid_subgrid_row_lines,
            ),
        });
    }
    Some(ctx)
}

static DBG_LINE_ELIGIBLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_LINE_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_LINE_MISSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn debug_print_line_cache() {
    if std::env::var_os("VEYRA_DEBUG_LINES").is_some() {
        eprintln!(
            "[line-cache] eligible={} hits={} rebreaks={}",
            DBG_LINE_ELIGIBLE.load(std::sync::atomic::Ordering::Relaxed),
            DBG_LINE_HITS.load(std::sync::atomic::Ordering::Relaxed),
            DBG_LINE_MISSES.load(std::sync::atomic::Ordering::Relaxed)
        );
    }
}

#[derive(Clone, Copy, Debug)]
struct EdgeSpec {
    width: f32,
    style: BorderStyle,
    color: veyra_common::Color,
    hidden: bool,
}

impl EdgeSpec {
    fn none() -> Self {
        EdgeSpec {
            width: 0.0,
            style: BorderStyle::None,
            color: veyra_common::Color::TRANSPARENT,
            hidden: false,
        }
    }

    fn from(cs: &ComputedStyle, side: usize) -> Self {
        let style = cs.border_style[side];
        if style == BorderStyle::Hidden {
            return EdgeSpec { hidden: true, ..EdgeSpec::none() };
        }
        if !style.visible() {
            return EdgeSpec::none();
        }
        let widths = cs.border_edges_width();
        let width = match side {
            0 => widths.top,
            1 => widths.right,
            2 => widths.bottom,
            _ => widths.left,
        };
        if width <= 0.0 {
            return EdgeSpec::none();
        }
        EdgeSpec { width, style, color: cs.border_color[side], hidden: false }
    }

    /// CSS 2.1 17.6.2.1 border conflict resolution: hidden suppresses the
    /// whole edge, then width decides, then style priority.
    fn combine(self, other: EdgeSpec) -> EdgeSpec {
        if self.hidden || other.hidden {
            return EdgeSpec { hidden: true, ..EdgeSpec::none() };
        }
        if other.width <= 0.0 {
            return self;
        }
        if self.width <= 0.0 {
            return other;
        }
        if (other.width - self.width).abs() > 0.01 {
            return if other.width > self.width { other } else { self };
        }
        if border_priority(other.style) >= border_priority(self.style) {
            other
        } else {
            self
        }
    }
}

fn border_priority(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::Hidden => 9,
        BorderStyle::Double => 8,
        BorderStyle::Solid => 7,
        BorderStyle::Dashed => 6,
        BorderStyle::Dotted => 5,
        BorderStyle::Ridge => 4,
        BorderStyle::Outset => 3,
        BorderStyle::Groove => 2,
        BorderStyle::Inset => 1,
        BorderStyle::None => 0,
    }
}

struct CollapseModel {
    row_v: Vec<Vec<EdgeSpec>>,
    h_line: Vec<EdgeSpec>,
    v_width: Vec<f32>,
}

/// Blink keeps used lengths in LayoutUnits of 1/64 px. It reaches that unit
/// by different routes: a unitless `line-height` is floored, while a
/// length/percentage is rounded to nearest. Both matter. blog.rust-lang.org's
/// `font-size:27px;line-height:1.6` is 43.2 and Chromium uses 43.1875; flooring
/// that keeps its 404 post rows from drifting 5px. `line-height:22.4px` is
/// 22.40625 in Chromium, not the floored 22.390625.
fn quantize_line_height(v: f32, unitless: bool) -> f32 {
    if unitless {
        (v * 64.0).floor() / 64.0
    } else {
        (v * 64.0).round() / 64.0
    }
}

/// The line height Chromium uses. `line-height: normal` is not 1.2em: it is
/// the font's ascent, descent and line gap, each rounded to whole pixels. The
/// cascade stores 1.2em as a placeholder because it has no font data; layout
/// resolves it here, where the font metrics are available.
fn used_line_height(fonts: &dyn TextMeasure, style: &ComputedStyle) -> f32 {
    if style.line_height_normal {
        fonts.metrics(&FontSpec::from_style(style)).normal_line_height()
    } else {
        quantize_line_height(style.line_height, style.line_height_unitless)
    }
}

/// Where a line of text in `m` sits inside a `line_height`-tall inline box:
/// (ascent, descent) measured from the baseline, leading included. Chromium
/// rounds the font's ascent and descent to whole pixels and gives the top
/// half-leading `floor(leading / 2)`, the bottom the rest; an even split put
/// every line of text on a `line-height: 24px` page 0.54px lower than
/// Chromium (and every image on that line with it).
pub(crate) fn text_extents(m: &FontMetrics, line_height: f32) -> (f32, f32) {
    let ascent = m.ascent.round();
    let descent = m.descent.round();
    let leading = line_height - (ascent + descent);
    let top = (leading / 2.0).floor();
    (ascent + top, descent + leading - top)
}

/// Borrowed rendered children of `node`, as a value iterator so loops that
/// mutate the layout engine do not keep it borrowed.
fn layout_children<'a>(
    doc: &'a Document,
    node: NodeId,
) -> impl Iterator<Item = NodeId> + 'a {
    doc.rendered_children_slice(node).iter().copied()
}

/// One table's rows and captions for the current layout pass.
struct CachedTableRows {
    rows: Vec<(Option<NodeId>, Vec<NodeId>)>,
    captions: Vec<NodeId>,
}

/// Key for a cacheable plain paragraph: one text node directly in the
/// block, no inline boxes or pseudos, no floats, no wrapping overrides and no
/// bidi runs. Everything that can change the break positions is in the key.
/// Rejected because the key does not cover them: ancestor inline boxes (their
/// unions depend on glyph positions), generated content, atomic/box/newline
/// tokens, floats (line insets vary per line), RTL or mixed bidirectional
/// levels, `pre`/`pre-wrap`/`break-spaces`, `overflow-wrap`/`word-break`
/// chunking, and groups with more than one child. A hit also compares the
/// token widths recorded with the plan, so a later-loaded web font misses.
fn line_plan_key(
    items: &[NodeId],
    doc: &Document,
    style: &ComputedStyle,
    tokens: &[InlineToken],
    max_w: f32,
    no_floats: bool,
    base_level: u8,
) -> Option<LinePlanKey> {
    if !no_floats || base_level != 0 || style.direction != Direction::Ltr {
        return None;
    }
    if !matches!(style.white_space, WhiteSpace::Normal | WhiteSpace::Nowrap)
        || style.word_break != WordBreak::Normal
        || style.overflow_wrap != OverflowWrap::Normal
    {
        return None;
    }
    if items.len() != 1 {
        return None;
    }
    let text_node = items[0];
    let text = match doc.node(text_node).map(|n| &n.node_type) {
        Some(NodeType::Text(t)) => t,
        _ => return None,
    };
    if !tokens.iter().all(|t| {
        matches!(&t.kind, TokenKind::Text { .. } | TokenKind::Space { .. })
            && t.node == Some(text_node)
            && t.ancestors.is_empty()
            && t.level == 0
            && t.style.as_ref() == style
    }) {
        return None;
    }
    Some(LinePlanKey {
        text: text.clone(),
        font_family: style.font_family.clone(),
        font_size: style.font_size_px().to_bits(),
        font_weight: style.font_weight,
        italic: style.font_style != FontStyle::Normal,
        letter_spacing: style.letter_spacing.to_bits(),
        word_spacing: style.word_spacing.to_bits(),
        line_height: style.line_height.to_bits(),
        white_space: white_space_tag(style.white_space),
        text_transform: text_transform_tag(style.text_transform),
        word_break: 0,
        overflow_wrap: 0,
        direction: 0,
        max_w: max_w.to_bits(),
    })
}

impl<'a> Engine<'a> {
    fn style_of(&self, node: NodeId) -> Rc<ComputedStyle> {
        self.styles.style_rc(node)
    }

    fn line_height(&self, style: &ComputedStyle) -> f32 {
        used_line_height(self.fonts, style)
    }

    fn base_url(&self) -> Url {
        self.base_url_cache.get_or_init(|| self.doc.effective_base()).clone()
    }

    /// Looks up an anchor's border box for an anchored box. Fixed boxes use
    /// viewport coordinates, so anchor rectangles (kept in document
    /// coordinates) are shifted by the current scroll offset.
    fn anchor_rect_for(&self, name: Option<&str>, style: &ComputedStyle) -> Option<Rect> {
        let n = name.or(style.position_anchor.as_deref())?;
        let mut r = *self.anchors.get(n)?;
        if style.position == Position::Fixed {
            r.x -= self.scroll.x;
            r.y -= self.scroll.y;
        }
        Some(r)
    }

    fn anchor_side_coord(rect: Rect, side: AnchorSide, horizontal: bool) -> f32 {
        if horizontal {
            match side {
                AnchorSide::Left => rect.x,
                AnchorSide::Right => rect.right(),
                AnchorSide::Percent(p) => rect.x + rect.w * p / 100.0,
                _ => rect.x + rect.w / 2.0,
            }
        } else {
            match side {
                AnchorSide::Top => rect.y,
                AnchorSide::Bottom => rect.bottom(),
                AnchorSide::Percent(p) => rect.y + rect.h * p / 100.0,
                _ => rect.y + rect.h / 2.0,
            }
        }
    }

    /// Resolves an `anchor()` value on inset side `prop_side` (0 top, 1 right,
    /// 2 bottom, 3 left) to a distance from the containing block edge.
    fn resolve_anchor_value(
        &self,
        func: &AnchorFunc,
        prop_side: usize,
        cb: Rect,
        style: &ComputedStyle,
    ) -> Option<f32> {
        let horizontal = matches!(prop_side, 1 | 3);
        if let Some(rect) = self.anchor_rect_for(func.name.as_deref(), style) {
            let coord = Self::anchor_side_coord(rect, func.side, horizontal);
            Some(match prop_side {
                0 => coord - cb.y,
                1 => cb.right() - coord,
                2 => cb.bottom() - coord,
                _ => coord - cb.x,
            })
        } else {
            func.fallback
                .and_then(|l| l.resolve(if horizontal { cb.w } else { cb.h }))
        }
    }

    fn resolve_anchor_size(
        &self,
        func: &AnchorSizeFunc,
        cb: Rect,
        style: &ComputedStyle,
    ) -> Option<f32> {
        if let Some(rect) = self.anchor_rect_for(func.name.as_deref(), style) {
            Some(match func.axis {
                AnchorSizeAxis::Width => rect.w,
                AnchorSizeAxis::Height => rect.h,
            })
        } else {
            let horizontal = func.axis == AnchorSizeAxis::Width;
            func.fallback
                .and_then(|l| l.resolve(if horizontal { cb.w } else { cb.h }))
        }
    }

    /// Returns a style with `anchor()`, `anchor-size()` and anchor margins
    /// resolved against the current anchor rectangles.
    fn anchored_style(
        &self,
        style: &ComputedStyle,
        cb: Rect,
    ) -> Option<Rc<ComputedStyle>> {
        if !style.has_anchor_positioning() {
            return None;
        }
        let mut st = style.clone();
        for i in 0..4 {
            if let Some(f) = style.inset_anchor[i].clone() {
                if let Some(v) = self.resolve_anchor_value(&f, i, cb, style) {
                    let l = Length::Px(v);
                    match i {
                        0 => st.top = l,
                        1 => st.right = l,
                        2 => st.bottom = l,
                        _ => st.left = l,
                    }
                }
            }
            if let Some(f) = style.margin_anchor[i].clone() {
                if let Some(v) = self.resolve_anchor_value(&f, i, cb, style) {
                    let l = Length::Px(v);
                    match i {
                        0 => st.margin.top = l,
                        1 => st.margin.right = l,
                        2 => st.margin.bottom = l,
                        _ => st.margin.left = l,
                    }
                }
            }
        }
        if let Some(af) = &style.width_anchor_size {
            if let Some(w) = self.resolve_anchor_size(af, cb, style) {
                st.width = Length::Px(w);
            }
        }
        if let Some(af) = &style.height_anchor_size {
            if let Some(h) = self.resolve_anchor_size(af, cb, style) {
                st.height = Length::Px(h);
            }
        }
        if let Some(af) = &style.min_width_anchor_size {
            if let Some(w) = self.resolve_anchor_size(af, cb, style) {
                st.min_width = Length::Px(w);
            }
        }
        if let Some(af) = &style.max_width_anchor_size {
            if let Some(w) = self.resolve_anchor_size(af, cb, style) {
                st.max_width = Length::Px(w);
            }
        }
        if let Some(af) = &style.min_height_anchor_size {
            if let Some(h) = self.resolve_anchor_size(af, cb, style) {
                st.min_height = Length::Px(h);
            }
        }
        if let Some(af) = &style.max_height_anchor_size {
            if let Some(h) = self.resolve_anchor_size(af, cb, style) {
                st.max_height = Length::Px(h);
            }
        }
        Some(Rc::new(st))
    }

    fn anchor_candidates(&self, base: &ComputedStyle, cb: Rect) -> Vec<ComputedStyle> {
        let mut out = Vec::new();
        if let Some(res) = self.anchored_style(base, cb) {
            out.push((*res).clone());
        }
        for fb in &base.position_try_fallbacks {
            let mut st = base.clone();
            if fb.starts_with("--") {
                let Some(decls) = self.styles.position_try_declarations(fb) else {
                    continue;
                };
                let ctx = StyleCtx {
                    font_size: st.font_size,
                    root_font_size: self.styles.root_font_size,
                    viewport: Size::new(self.icb_w, self.viewport.h),
                    current_color: st.color,
                    base_url: self.doc.base_url.clone(),
                    prefers_dark: false,
                    color_profiles: self.styles.color_profiles().clone(),
                };
                for d in &decls {
                    st.apply(&d.name, &d.value, &ctx);
                }
            } else {
                match fb.as_str() {
                    "flip-inline" => flip_anchor_style(&mut st, true, false),
                    "flip-block" => flip_anchor_style(&mut st, false, true),
                    "flip-start" | "flip-end" => flip_anchor_style(&mut st, true, true),
                    _ => continue,
                }
            }
            if let Some(res) = self.anchored_style(&st, cb) {
                out.push((*res).clone());
            }
        }
        out
    }

    /// Computes the border-box position for an anchored style. Each axis is
    /// `None` when that axis has no anchor-driven placement.
    fn place_anchored(
        &self,
        style: &ComputedStyle,
        cb: Rect,
        box_w: f32,
        box_h: f32,
    ) -> Option<(Option<f32>, Option<f32>, Edges)> {
        let m = self.resolve_margins(style, cb.w);
        let outer_w = box_w + m.horizontal();
        let outer_h = box_h + m.vertical();
        if let Some(area) = style.position_area {
            let rect = self.anchor_rect_for(None, style)?;
            use PositionArea::*;
            let x = match area {
                TopLeft | Left | BottomLeft => rect.x - outer_w,
                TopRight | Right | BottomRight => rect.right(),
                _ => rect.x + rect.w / 2.0 - outer_w / 2.0,
            };
            let y = match area {
                TopLeft | Top | TopRight => rect.y - outer_h,
                BottomLeft | Bottom | BottomRight => rect.bottom(),
                _ => rect.y + rect.h / 2.0 - outer_h / 2.0,
            };
            return Some((Some(x + m.left), Some(y + m.top), m));
        }
        let left = style.left.resolve(cb.w);
        let right = style.right.resolve(cb.w);
        let top = style.top.resolve(cb.h);
        let bottom = style.bottom.resolve(cb.h);
        let x = if let Some(l) = left {
            Some(cb.x + l + m.left)
        } else if let Some(r) = right {
            Some(cb.right() - r - box_w - m.right)
        } else {
            None
        };
        let y = if let Some(t) = top {
            Some(cb.y + t + m.top)
        } else if let Some(b) = bottom {
            Some(cb.bottom() - b - box_h - m.bottom)
        } else {
            None
        };
        if x.is_none() && y.is_none() {
            return None;
        }
        Some((x, y, m))
    }

    /// True when a placed box (margin box) stays within both its containing
    /// block and the viewport.
    fn placement_fits(
        &self,
        x: f32,
        y: f32,
        box_w: f32,
        box_h: f32,
        m: Edges,
        cb: Rect,
    ) -> bool {
        let left = x - m.left;
        let top = y - m.top;
        let right = x + box_w + m.right;
        let bottom = y + box_h + m.bottom;
        left >= cb.x - 0.5
            && top >= cb.y - 0.5
            && right <= cb.right() + 0.5
            && bottom <= cb.bottom() + 0.5
            && left >= -0.5
            && top >= -0.5
            && right <= self.icb_w + 0.5
            && bottom <= self.viewport.h + 0.5
    }

    fn resolve_margins(&self, style: &ComputedStyle, cb_width: f32) -> Edges {
        Edges {
            top: style.margin.top.resolve_or(cb_width, 0.0),
            right: style.margin.right.resolve_or(cb_width, 0.0),
            bottom: style.margin.bottom.resolve_or(cb_width, 0.0),
            left: style.margin.left.resolve_or(cb_width, 0.0),
        }
    }

    fn clamp_width(&self, style: &ComputedStyle, w: f32, cb: f32) -> f32 {
        let min = style.min_width.resolve(cb).unwrap_or(0.0);
        let max = style.max_width.resolve(cb).unwrap_or(f32::INFINITY);
        w.max(min).min(max).max(0.0)
    }

    /// Clamps a *content* width by `min-width`/`max-width`. With
    /// `box-sizing: border-box` those limits apply to the border box, so the
    /// content box they bound is smaller by the box's padding and border.
    /// Applying the limit to the content box made `max-width:1100px;
    /// padding:20px` 1140px wide.
    fn clamp_content_width(&self, style: &ComputedStyle, w: f32, cb: f32) -> f32 {
        let extra = style.padding.to_edges(cb).horizontal()
            + style.border_edges_width().horizontal();
        let to_content = |limit: f32| {
            if style.box_sizing == BoxSizing::BorderBox {
                (limit - extra).max(0.0)
            } else {
                limit
            }
        };
        let min = style.min_width.resolve(cb).map(to_content).unwrap_or(0.0);
        let max = style.max_width.resolve(cb).map(to_content).unwrap_or(f32::INFINITY);
        w.max(min).min(max).max(0.0)
    }

    fn clamp_height(&self, style: &ComputedStyle, h: f32, cb: Option<f32>) -> f32 {
        // A percentage min/max-height against an indefinite containing block
        // behaves as `none`, not as zero: resolving it against 0 collapsed
        // every `<picture><img style="max-height:100%">` to nothing. Absolute
        // lengths do not depend on the basis, so `min-height:100px` still
        // applies when the parent's height is auto (CSS 2.1 §10.7).
        let resolve = |len: Length| match len {
            Length::Px(_) => len.resolve(0.0),
            Length::Calc { pct: 0.0, .. } => len.resolve(0.0),
            Length::Clamped { pct: 0.0, .. } => len.resolve(0.0),
            _ => cb.and_then(|base| len.resolve(base)),
        };
        let mut min = resolve(style.min_height).unwrap_or(0.0);
        let mut max = resolve(style.max_height).unwrap_or(f32::INFINITY);
        // `box-sizing: border-box` moves the min/max-height limits to the border
        // box, so the content box they clamp is smaller by padding and border.
        // Applying a border-box `min-height` to the content box made every
        // 43px-tall bordered button 57px (padding and border counted twice).
        if style.box_sizing == BoxSizing::BorderBox {
            let extra = style.padding.to_edges(0.0).vertical() + style.border_edges_width().vertical();
            min = (min - extra).max(0.0);
            max = (max - extra).max(0.0);
        }
        h.max(min).min(max).max(0.0)
    }

        fn layout_element(
        &mut self,
        node: NodeId,
        pseudo: Option<PseudoElement>,
        x: f32,
        y: f32,
        cb_width: f32,
        cb_height: Option<f32>,
        forced_w: Option<f32>,
        forced_h: Option<f32>,
        kind: LayoutKind,
        depth: u32,
    ) -> LayoutBox {
        self.depth = self.depth.max(depth);
        let _fl_guard = FullLayoutGuard::new(depth);
        let _fl_style_t = PROFILE_IN_FULL_DOC.with(|c| c.get()).then(Instant::now);
        let style = if let Some(ov) = self.style_override.take() {
            ov
        } else {
            match pseudo {
                Some(p) => self
                    .styles
                    .pseudo_style_rc(node, p)
                    .unwrap_or_else(|| self.style_of(node)),
                None => self.style_of(node),
            }
        };
        if let Some(t) = _fl_style_t {
            PROFILE_FULL_DOC_SUB_NS.with(|c| {
                let mut a = c.get();
                a[3] = a[3].saturating_add(t.elapsed().as_nanos() as u64);
                c.set(a);
            });
        }
        let tag = self.doc.tag_name(node).to_string();
        let auto_margins_allowed = !std::mem::replace(&mut self.suppress_auto_margins, false);
        let pending_subgrid = self.pending_subgrid.take();
        // Margins do not apply to table cells (CSS 2.1 17.5); IANA's
        // `td{margin:1.2em 0}` made every root-zone row twice as tall.
        let mut margin = if kind == LayoutKind::TableCell {
            Edges::ZERO
        } else {
            self.resolve_margins(&style, cb_width)
        };
        // A collapsed cell's used border is half of each shared edge: its box
        // meets the neighbouring box on the edge's centerline. The table owns
        // the full-width edge for painting.
        let border = self.cell_border.take().unwrap_or_else(|| style.border_edges_width());
        let padding = style.padding.to_edges(cb_width);
        let inner_extra = padding.horizontal() + border.horizontal();
        let vertical_extra = padding.vertical() + border.vertical();

        // Every `forced_w`/`forced_h` handed to this function is a border-box
        // size, whatever the box's `box-sizing`: callers know the size the box
        // has to fill, and only this function knows its padding and border.
        // Two conventions in one `Option<f32>` is how a stretched grid item lost
        // its padding, so the conversion lives here alone.
        // `intrinsic_content_width` speaks `Length::resolve`'s convention, so
        // a content-box `width: max-content` gains its padding and border
        // here, exactly like a specified length does just below.
        let intrinsic_w = self.intrinsic_content_width(node, &style, cb_width).map(|w| {
            if style.box_sizing == BoxSizing::BorderBox {
                w
            } else {
                w + inner_extra
            }
        });
        // A table's `width` is its border-box width (CSS 2.1 17.5.2), unlike
        // ordinary content-box elements. Treating `width:100%` as content made
        // a collapsed table with 2px borders 1284px wide instead of 1280.
        let specified_w = style.width.resolve(cb_width).map(|w| {
            if kind == LayoutKind::Table || style.box_sizing == BoxSizing::BorderBox {
                w
            } else {
                w + inner_extra
            }
        });
        // A `<button>` (and `<input type=submit|button|reset>`) with an auto
        // width is shrink-to-fit even when it is block-level or a flex/grid
        // container: Chromium lays buttons out at their fit-content width
        // and never stretches them across a block's line.
        let button_fit = if forced_w.is_none()
            && specified_w.is_none()
            && intrinsic_w.is_none()
            && is_button_like(&self.doc, node, &tag)
            && !matches!(kind, LayoutKind::Inline)
            && !self.fitting_buttons.contains(&node)
        {
            let avail = (cb_width - margin.left - margin.right).max(0.0);
            self.fitting_buttons.push(node);
            let w = self.shrink_to_fit(node, &style, avail);
            self.fitting_buttons.pop();
            Some(w)
        } else {
            None
        };
        let explicit_w = forced_w.or(specified_w).or(intrinsic_w).or(button_fit);
        let mut content_w = match explicit_w {
            Some(w) => (w - inner_extra).max(0.0),
            None => (cb_width - margin.left - margin.right - inner_extra).max(0.0),
        };
        content_w = self.clamp_content_width(&style, content_w, cb_width);
        // `scrollbar-gutter: stable` reserves the classic scrollbar strip inside
        // a scroll container — the same 15px the root reserves — even when the
        // scroller does not overflow yet. Chromium reports clientWidth 285 for a
        // 300px scroller with the gutter reserved.
        if style.scrollbar_gutter_stable
            && matches!(style.overflow_y, Overflow::Auto | Overflow::Scroll | Overflow::Hidden)
            && self.doc.document_element() != Some(node)
        {
            content_w = (content_w - SCROLLBAR_WIDTH).max(0.0);
        }
        if kind == LayoutKind::Table {
            if explicit_w.is_some() {
                // A specified width is a minimum, not a ceiling: the percent
                // column in a 200px table with a 269px unbreakable word grows
                // the table to 281px, exactly as Chromium does.
                let min_content = self.table_min_content_width(node, &style, content_w);
                content_w = content_w.max(min_content);
            } else {
                // An auto-width table is shrink-to-fit: as wide as its columns'
                // preferred widths, but never below their minimum widths.
                let available =
                    (cb_width - margin.left - margin.right - inner_extra).max(0.0);
                content_w = self.table_ideal_width(node, &style, available);
            }
        }

        // Centre with auto margins. This must also run for a block whose width was
        // shrunk by `max-width` (e.g. Tailwind's `mx-auto max-w-5xl`), not only for
        // an explicitly sized box, otherwise the block hugs the left edge.
        if auto_margins_allowed {
            let border_w = content_w + inner_extra;
            let free = (cb_width - border_w - margin.left - margin.right).max(0.0);
            let left_auto = matches!(style.margin.left, Length::Auto);
            let right_auto = matches!(style.margin.right, Length::Auto);
            if left_auto && right_auto {
                margin.left = free / 2.0;
                margin.right = free / 2.0;
            } else if left_auto {
                margin.left = free;
            } else if right_auto {
                margin.right = free;
            }
        }

        let mut explicit_h = match forced_h {
            // A border-box height, like `forced_w`.
            Some(h) => Some((h - vertical_extra).max(0.0)),
            None => {
                let definite = cb_height.is_some()
                    || matches!(style.height, Length::Px(_))
                    || matches!(style.height, Length::Calc { px, .. } if px != 0.0)
                    || matches!(style.height, Length::Clamped { .. });
                // A table cell's `height` is a content-box height like every
                // other element's unless `box-sizing:border-box` says
                // otherwise: a `height:80px` cell with 4px padding is 88px
                // tall, matching Chromium's rowspan fixture.
                let border_box = style.box_sizing == BoxSizing::BorderBox;
                match style.height.resolve(cb_height.unwrap_or(0.0)) {
                    Some(h) if definite => Some(if border_box {
                        (h - vertical_extra).max(0.0)
                    } else {
                        h.max(0.0)
                    }),
                    _ => None,
                }
            }
        };

        if explicit_h.is_none() {
            if let Some((rw, rh)) = style.aspect_ratio {
                if explicit_w.is_some() || forced_w.is_some() {
                    let h = content_w * rh / rw;
                    explicit_h = Some(h);
                }
            }
        }
        if explicit_w.is_none() && forced_w.is_none() {
            if let Some((rw, rh)) = style.aspect_ratio {
                if let Some(h) = explicit_h {
                    let w = (h * rw / rh).max(0.0);
                    content_w = self.clamp_content_width(&style, w, cb_width);
                }
            }
        }

        if style.container_type != veyra_css::style::ContainerType::Normal {
            veyra_css::values::record_container_size(
                node.0,
                content_w,
                explicit_h.unwrap_or(0.0),
            );
        }

        let border_x = x + margin.left;
        let border_y = y + margin.top;
        let content_x = border_x + border.left + padding.left;
        let content_y = border_y + border.top + padding.top;

        // Percentage heights of children resolve against *this* box's height.
        // When it is auto (indefinite), percentages behave as auto instead of
        // arbitrarily resolving against the viewport.
        let child_cb_height = explicit_h;
        let mut children: Vec<LayoutBox> = Vec::new();
        let mut content_h = explicit_h.unwrap_or(0.0);
        let mut form = None;
        let mut image = None;
        let mut svg = None;
        let mut scroll_size = Size::ZERO;
        let mut collapsed_top = 0.0f32;
        let mut collapsed_bottom = 0.0f32;
        let mut table_edges = Vec::new();

        let is_replaced = matches!(kind, LayoutKind::Replaced);
        let mut provisional_cb: Option<(Rect, f32)> = None;
        if is_replaced {
            let (iw, ih) = if tag == "svg" {
                self.svg_size(node, &style, content_w, cb_height)
            } else {
                // Percentage widths and `max-width` resolve against the
                // containing block, not the width the inline line already
                // allocated. Passing `content_w` here applied `max-width:95%`
                // twice: Debian's 470px slide image got 446px wide but the
                // height of a 424px image (16px too short).
                self.replaced_size(node, &style, &tag, cb_width, cb_height)
            };
            content_h = explicit_h.unwrap_or(ih);
            if forced_w.is_none() && style.width.resolve(cb_width).is_none() {
                content_w = self.clamp_content_width(&style, iw, cb_width);
                // `max-width:100%` shrinking an auto-height image carries the
                // ratio into the height: a 728x90 banner in a 300px column is
                // 300x37, not 300x90. A height hint from the `height`
                // attribute is a used height, not auto, unless CSS said auto.
                let height_auto = explicit_h.is_none()
                    && style.height.resolve(cb_height.unwrap_or(0.0)).is_none()
                    && (style.size_declared & 2 != 0 || self.doc.attr(node, "height").is_none());
                if height_auto && iw > 0.0 && (content_w - iw).abs() > 0.01 {
                    content_h = content_w * ih / iw;
                }
            }
            if let Some(src) = self.doc.image_source(node) {
                let url = self.base_url().resolve(&src);
                if url.is_http() || url.scheme == "data" || url.scheme == "file" {
                    image = Some(url.clone());
                    if self.measuring == 0 {
                        self.images_out.push(ImagePlacement {
                            node,
                            url,
                            rect: Rect::new(content_x, content_y, content_w.max(0.0), content_h),
                            border_radius: style.border_radius,
                        });
                    }
                }
            }
            if tag == "svg" {
                // Inline SVG is a replaced box: its artwork lives in the
                // subtree but is drawn by paint, not laid out as children.
                let vb = self
                    .doc
                    .attr(node, "viewBox")
                    .or_else(|| self.doc.attr(node, "viewbox"))
                    .and_then(|v| {
                        let n: Vec<f32> = v
                            .split(|c: char| c == ',' || c.is_whitespace())
                            .filter_map(|t| t.trim().parse::<f32>().ok())
                            .collect();
                        if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
                            Some((n[2], n[3]))
                        } else {
                            None
                        }
                    });
                // An inline SVG is rasterised on its own, so a `<use>` pointing
                // at a `<symbol>` in another SVG (the usual hidden sprite at the
                // top of the page) would resolve to nothing. Carry the document's
                // symbols into the fragment that references them.
                let mut markup = self.doc.outer_html(node);
                let mut injected: Vec<NodeId> = Vec::new();
                if markup.contains("<use") {
                    let mut defs = String::new();
                    for i in 0..self.doc.len() {
                        let id = NodeId(i as u32);
                        if id == node || self.doc.is_ancestor(node, id) {
                            continue;
                        }
                        let is_symbol = self
                            .doc
                            .node(id)
                            .map(|n| matches!(&n.node_type, NodeType::Element(t) if t == "symbol"))
                            .unwrap_or(false);
                        if is_symbol {
                            defs.push_str(&self.doc.outer_html(id));
                            injected.push(id);
                        }
                    }
                    if !defs.is_empty() {
                        if let Some(end) = markup.find('>') {
                            markup.insert_str(end + 1, &format!("<defs>{defs}</defs>"));
                        }
                    }
                }
                let root_all = svg_subtree_overrides(
                    self.doc,
                    self.styles,
                    node,
                    Some((content_w, content_h)),
                );
                let mut style_overrides: Vec<SvgStyleOverride> = Vec::new();
                let mut root_entries = root_all.into_iter();
                if let Some(first) = root_entries.next() {
                    style_overrides.push(first);
                }
                if !injected.is_empty() {
                    // The injected `<defs>` wrapper has no source node.
                    style_overrides.push(SvgStyleOverride::default());
                    for &symbol in &injected {
                        style_overrides.extend(svg_subtree_overrides(
                            self.doc,
                            self.styles,
                            symbol,
                            None,
                        ));
                    }
                }
                style_overrides.extend(root_entries);
                svg = Some(InlineSvg {
                    markup: Rc::from(markup),
                    view_box: vb,
                    styles: style_overrides,
                });
            }
        } else if matches!(kind, LayoutKind::Form) {
            form = Some(self.form_info(node, &style, &tag));
            if let Some(f) = &form {
                if explicit_h.is_none() {
                    content_h = self.control_height(f, &style, content_w);
                }
            }
        } else if style.display.generates_box() && pseudo.is_none() {
            // A generated `::before`/`::after` box has no children of its own:
            // laying out the originating element's content here duplicated every
            // label (MDN's menu tabs painted twice, once per generated icon).
            // An inside list marker is an inline box before the item's
            // content. Reserve its advance in the content area so text starts
            // after the marker (Chromium's summary disclosure triangle is an
            // inside marker with a 1.06em advance).
            let marker_advance = if pseudo.is_none() {
                self.inside_marker_advance(node, &style)
            } else {
                0.0
            };
            let (layout_x, layout_w) = if marker_advance > 0.0 {
                (content_x + marker_advance, (content_w - marker_advance).max(0.0))
            } else {
                (content_x, content_w)
            };
            let content_rect = Rect::new(layout_x, content_y, layout_w, content_h.max(0.0));
            // A positioned element establishes the containing block (its
            // padding box) for absolutely positioned descendants.
            let positioned = style.position != Position::Static;
            if positioned {
                let padding = style.padding.to_edges(content_w);
                let cb = Rect::new(
                    content_x - padding.left,
                    content_y - padding.top,
                    content_w + padding.horizontal(),
                    content_h.max(0.0) + padding.vertical(),
                );
                provisional_cb = Some((cb, padding.vertical()));
                self.cb_stack.push(cb);
            }
            // Margins of in-flow children collapse with this box's own
            // margins unless it establishes an independent formatting context.
            // The root element is the boundary: its children's margins stay
            // inside it even though it has no border or padding.
            // Flex and grid items establish an independent formatting context
            // (CSS Display §2.4); the containers mark them by suppressing auto
            // margins, which only they do. Collapsing through one lost the
            // 20px top margin of the first heading inside MDN's grid-placed
            // `.homepage-body`.
            let bfc = establishes_bfc(&style, kind) || !auto_margins_allowed;
            let is_root = self.doc.document_element() == Some(node);
            // A top border or padding separates a box's margin from its
            // first child's; without one the margins are adjoining.
            let top_edge = padding.top + border.top;
            let bottom_edge = padding.bottom + border.bottom;
            let allow_top = !bfc && !is_root && top_edge <= 0.0;
            // Top padding only separates the top margin; it says nothing
            // about the bottom edge. Grid by Example's header has 8px of top
            // padding and no bottom edge, so its nav's 26px bottom margin
            // still collapses through the header.
            let allow_bottom = !bfc && !is_root && bottom_edge <= 0.0 && explicit_h.is_none();
            let (kids, h, ctop, cbottom) = match kind {
                LayoutKind::Flex => {
                    let (k, h) = self.layout_flex(node, &style, content_rect, child_cb_height, depth);
                    (k, h, 0.0, 0.0)
                }
                LayoutKind::Grid => {
                    let (k, h) = self.layout_grid(
                        node,
                        &style,
                        content_rect,
                        child_cb_height,
                        depth,
                        pending_subgrid.as_ref(),
                    );
                    (k, h, 0.0, 0.0)
                }
                LayoutKind::Table => {
                    let (k, h, edges) = self.layout_table(node, &style, content_rect, depth);
                    table_edges = edges;
                    (k, h, 0.0, 0.0)
                }
                _ if is_multicol(&style) => {
                    let (k, h) = self.layout_multicol(node, &style, content_rect, child_cb_height, depth);
                    (k, h, 0.0, 0.0)
                }
                // A generated pseudo box owns no DOM subtree: laying the
                // host's children inside it duplicated every thumbnail and
                // turned each `::before` spacer into a full second copy.
                _ if pseudo.is_some() => (Vec::new(), 0.0, 0.0, 0.0),
                _ => self.layout_flow(
                    node,
                    &style,
                    content_rect,
                    child_cb_height,
                    depth,
                    allow_top,
                    allow_bottom,
                    bfc,
                ),
            };
            collapsed_top = ctop;
            collapsed_bottom = cbottom;
            if positioned {
                self.cb_stack.pop();
            }
            children = kids;
            // A cell's height is only a minimum; taller content grows it.
            content_h = match explicit_h {
                Some(e) if kind == LayoutKind::TableCell => e.max(h),
                Some(e) => e,
                None => h,
            }
            .max(0.0);
            scroll_size = Size::new(content_w, content_h);
            for c in &children {
                let bottom = c.rect.bottom() + c.margin.bottom - content_y;
                scroll_size.h = scroll_size.h.max(bottom);
            }
        }
        content_h = self.clamp_height(&style, content_h, cb_height);
        // Absolutely positioned descendants were placed while this box's
        // height was still unknown; those anchored to its bottom or sized from
        // its height are corrected now that it is (an `inset: 0` overlay in an
        // auto-height header was only as tall as the header's padding).
        if let Some((old_cb, pad_v)) = provisional_cb {
            let new_cb = Rect::new(old_cb.x, old_cb.y, old_cb.w, content_h + pad_v);
            if (new_cb.h - old_cb.h).abs() > 0.01 {
                for c in &mut children {
                    self.fix_abs_for_height(c, old_cb, new_cb);
                }
            }
        }

        let rect = Rect::new(border_x, border_y, content_w + inner_extra, content_h + vertical_extra);
        let content = Rect::new(content_x, content_y, content_w, content_h);
        if !self.doc.rendered_children_slice(node).is_empty() {
            scroll_size.h = scroll_size.h.max(content_h);
        }
        let clip = style.clips_children();
        let paint_border = !style.border_collapse || kind != LayoutKind::Table;
        let collapsed_table = style.border_collapse && kind == LayoutKind::Table;
        let mut box_ = LayoutBox {
            node: Some(node),
            pseudo,
            tag,
            style,
            kind,
            rect,
            content,
            // A collapsed table's border is the outer half of its edge grid,
            // not a padding-box inset. Chromium reports the table's client box
            // as the full 736px border box for a 736px table with 1px borders,
            // while a cell still subtracts its one collapsed border width.
            border: if collapsed_table { Edges::ZERO } else { border },
            padding,
            margin,
            children: children.into_iter().map(ChildBox::new).collect(),
            collapsed_edges: table_edges,
            paint_border,
            clip,
            form,
            image,
            svg,
            scroll_size,
            paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
            collapsed_top,
            collapsed_bottom,
            abs_cb: None,
            grid_tracks: if kind == LayoutKind::Grid {
                self.grid_tracks_out.get(&node).cloned()
            } else {
                None
            },
        };
        // List markers.
        if box_.style.display == Display::ListItem && pseudo.is_none() {
            self.add_marker(&mut box_);
        }
        box_
    }

    /// Text that is actually rendered inside an element, ignoring contents of
    /// non-rendered elements such as `<style>` and `<script>`. Buttons on real
    /// pages often contain a `<style>` before their label; `text_content`
    /// includes it, which made those stylesheets show up as button text.
    fn rendered_text(&self, node: NodeId) -> String {
        fn walk(engine: &Engine<'_>, node: NodeId, out: &mut String) {
            match engine.doc.node(node).map(|n| n.node_type.clone()) {
                Some(NodeType::Text(t)) => out.push_str(&t),
                Some(NodeType::Element(_)) => {
                    let tag = engine.doc.tag_name(node);
                    if matches!(
                        tag,
                        "style" | "script" | "template" | "head" | "title" | "meta" | "link"
                            | "noscript" | "base"
                    ) {
                        return;
                    }
                    for child in layout_children(engine.doc, node) {
                        walk(engine, child, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = String::new();
        walk(self, node, &mut out);
        out
    }

    fn form_info(&self, node: NodeId, style: &ComputedStyle, tag: &str) -> FormInfo {
        let ty = self.doc.attr(node, "type").unwrap_or("text").to_ascii_lowercase();
        let kind = match tag {
            "textarea" => FormControlKind::Textarea,
            "select" => {
                let size = self.doc.attr(node, "size").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
                if self.doc.attr(node, "multiple").is_some() || size > 1 {
                    FormControlKind::Listbox
                } else {
                    FormControlKind::Select
                }
            }
            "button" => FormControlKind::Button,
            _ => match ty.as_str() {
                "password" => FormControlKind::PasswordInput,
                "checkbox" => FormControlKind::Checkbox,
                "radio" => FormControlKind::Radio,
                "submit" => FormControlKind::Submit,
                "button" | "reset" => FormControlKind::Button,
                "range" => FormControlKind::Range,
                "file" => FormControlKind::File,
                "date" | "datetime-local" | "month" | "week" => FormControlKind::Date,
                "time" => FormControlKind::Time,
                "color" => FormControlKind::Color,
                "text" | "search" | "email" | "url" | "tel" | "number" | "" => FormControlKind::TextInput,
                _ => FormControlKind::Other,
            },
        };
        let value = match kind {
            FormControlKind::Textarea => self.doc.text_content(node),
            FormControlKind::Select => self
                .doc
                .children(node)
                .iter()
                .filter_map(|c| {
                    if self.doc.tag_name(*c) == "option" {
                        let selected = self.doc.attr(*c, "selected").is_some();
                        Some((selected, self.doc.text_content(*c)))
                    } else {
                        None
                    }
                })
                .find(|(sel, _)| *sel)
                .map(|(_, t)| t.trim().to_string())
                .unwrap_or_default(),
            FormControlKind::Button | FormControlKind::Submit => {
                let attr = self.doc.attr(node, "value").map(|v| v.to_string()).unwrap_or_default();
                if !attr.is_empty() {
                    attr
                } else if tag == "input" {
                    // An `<input>` button with no value shows its type's
                    // default label (a reset button says "Reset").
                    match self.doc.attr(node, "type").map(|t| t.to_ascii_lowercase()).as_deref() {
                        Some("reset") => "Reset".to_string(),
                        Some("submit") | None => "Submit".to_string(),
                        _ => String::new(),
                    }
                } else {
                    self.rendered_text(node).trim().to_string()
                }
            }
            // Chromium shows dates and times in the en-US locale:
            // `2026-12-05` as 12/05/2026 and `13:37` as 01:37 PM.
            FormControlKind::Date => {
                let v = self.doc.attr(node, "value").unwrap_or("").trim().to_string();
                let parts: Vec<&str> = v.split('T').next().unwrap_or("").split('-').collect();
                match parts.as_slice() {
                    [y, m, d] if ty == "date" || ty == "datetime-local" => format!("{m}/{d}/{y}"),
                    _ if ty == "date" => "mm/dd/yyyy".to_string(),
                    _ => v,
                }
            }
            FormControlKind::Time => {
                let v = self.doc.attr(node, "value").unwrap_or("").trim().to_string();
                let mut it = v.split(':');
                match (it.next().and_then(|h| h.parse::<u32>().ok()), it.next()) {
                    (Some(h), Some(m)) if h < 24 => {
                        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
                        format!("{h12:02}:{} {}", &m[..m.len().min(2)], if h < 12 { "AM" } else { "PM" })
                    }
                    _ => "--:-- --".to_string(),
                }
            }
            FormControlKind::File => "No file chosen".to_string(),
            _ => self.doc.attr(node, "value").unwrap_or("").to_string(),
        };
        let placeholder = self
            .doc
            .attr(node, "placeholder")
            .map(|p| p.to_string())
            .unwrap_or_default();
        let options = self
            .doc
            .children(node)
            .iter()
            .filter(|c| self.doc.tag_name(**c) == "option")
            .map(|c| self.doc.text_content(*c).trim().to_string())
            .collect();
        let _ = style;
        let rows = self
            .doc
            .attr(node, "rows")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|r| *r > 0)
            .unwrap_or(2);
        let selected = self
            .doc
            .children(node)
            .iter()
            .filter(|c| self.doc.tag_name(**c) == "option")
            .map(|c| self.doc.attr(*c, "selected").is_some())
            .collect();
        let size = self
            .doc
            .attr(node, "size")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|v| *v > 1)
            .unwrap_or(4);
        FormInfo {
            rows,
            kind,
            value,
            checked: self.doc.attr(node, "checked").is_some() || self.doc.attr(node, "selected").is_some(),
            placeholder,
            disabled: self.doc.attr(node, "disabled").is_some(),
            options,
            selected,
            size,
        }
    }

    /// Content height of a form control with `height: auto`. Text fields are
    /// one line of their own font tall and a textarea `rows` lines (2 by
    /// default), as in Chromium, so a page that enlarges the font or the
    /// padding gets a taller field instead of clipped text.
    fn control_height(&self, form: &FormInfo, style: &ComputedStyle, width: f32) -> f32 {
        // The UA border is Chromium's 2px inset one, so a text field's
        // content is exactly one line of its font.
        let line = self.line_height(style);
        match form.kind {
            FormControlKind::Checkbox | FormControlKind::Radio => 13.0f32,
            FormControlKind::Textarea => {
                let rows = form.rows.max(1) as f32;
                return rows * line;
            }
            FormControlKind::TextInput | FormControlKind::PasswordInput | FormControlKind::Other => return line,
            // The date/time editor's fields sit in a box a little taller
            // than the line (21.33px overall at 13.33px).
            FormControlKind::Date | FormControlKind::Time => return line + 2.0,
            // A select ignores `line-height`: its box is the font's normal
            // line plus 2px (Chromium computes `line-height: normal` for it).
            FormControlKind::Select => {
                let normal = self.fonts.metrics(&FontSpec::from_style(style)).normal_line_height();
                return normal + 2.0;
            }
            // List-box rows are 1.2em (rounded) plus 1px.
            FormControlKind::Listbox => {
                let row = (style.font_size * 1.2).round() + 1.0;
                return form.size.max(1) as f32 * row;
            }
            FormControlKind::Color => return (27.0 - 4.0 - 2.0f32).max(0.0),
            // One line of text; the caller adds padding and border. A default
            // button is 21px tall in Chromium (its 2px border is 1px here), so
            // the content fills up to that. Adding the edges here as well
            // counted the padding twice: the test page's `padding: 8px 14px`
            // submit buttons were 53px tall instead of 31.
            FormControlKind::Button | FormControlKind::Submit => {
                let edges = style.padding.to_edges(0.0).vertical()
                    + style.border_edges_width().vertical();
                return self.line_height(style).max(21.0 - edges);
            }
            FormControlKind::File => 21.0,
            _ => 21.0,
        }
        .max(line + 2.0)
        .min(width.max(0.0).max(0.0) + 1000.0)
    }

    /// The root element's font size, the basis of `rem`.
    fn root_font_size(&self) -> f32 {
        self.doc
            .document_element()
            .map(|html| self.style_of(html).font_size)
            .unwrap_or(16.0)
    }

    /// The used content size of an outermost `<svg>`: CSS 2 §10.3.2 and
    /// §10.6.2 sizing with the min/max constraint table of §10.4. Its
    /// `width`/`height` attributes are presentation hints (the CSS size
    /// unless a stylesheet declares one, `auto` included) and also its
    /// intrinsic size; the intrinsic ratio is theirs, or the `viewBox`'s
    /// when one is missing. So `<svg width=272 height=46 style="width:auto">`
    /// is 272x46, and a `viewBox`-only icon fills its containing block.
    fn svg_size(&self, node: NodeId, style: &ComputedStyle, cb_w: f32, cb_h: Option<f32>) -> (f32, f32) {
        let attr_len = |name: &str| -> Option<Length> {
            let v = self.doc.attr(node, name)?.trim();
            if let Some(p) = v.strip_suffix('%') {
                return p.trim().parse::<f32>().ok().map(Length::Percent);
            }
            // SVG's `width`/`height` are CSS lengths, so units are allowed:
            // CNN's privacy icon is `width="2.14em" height="1em"`, and
            // dropping the unit made it fill the line at 1260x588.
            let split = v
                .find(|c: char| c.is_ascii_alphabetic())
                .unwrap_or(v.len());
            let (num, unit) = v.split_at(split);
            let scale = match unit.trim().to_ascii_lowercase().as_str() {
                "" | "px" => 1.0,
                "em" => style.font_size,
                "rem" => self.root_font_size(),
                "ex" => style.font_size * 0.5,
                "pt" => 4.0 / 3.0,
                "pc" => 16.0,
                "in" => 96.0,
                "cm" => 96.0 / 2.54,
                "mm" => 96.0 / 25.4,
                _ => return None,
            };
            num.trim().parse::<f32>().ok().filter(|n| *n >= 0.0).map(|n| Length::Px(n * scale))
        };
        let attr_w = attr_len("width");
        let attr_h = attr_len("height");
        let intrinsic_w = match attr_w {
            Some(Length::Px(v)) => Some(v),
            _ => None,
        };
        let intrinsic_h = match attr_h {
            Some(Length::Px(v)) => Some(v),
            _ => None,
        };
        let view_box = self
            .doc
            .attr(node, "viewBox")
            .or_else(|| self.doc.attr(node, "viewbox"))
            .and_then(|v| {
                let n: Vec<f32> = v
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter_map(|t| t.trim().parse::<f32>().ok())
                    .collect();
                (n.len() == 4 && n[2] > 0.0 && n[3] > 0.0).then(|| n[2] / n[3])
            });
        let ratio = match (intrinsic_w, intrinsic_h) {
            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
            _ => view_box,
        };
        let css_w = if style.size_declared & 1 != 0 { style.width } else { attr_w.unwrap_or(style.width) };
        let css_h = if style.size_declared & 2 != 0 { style.height } else { attr_h.unwrap_or(style.height) };
        let used_w = css_w.resolve(cb_w);
        // A percentage height needs a definite containing block height.
        let used_h = match css_h {
            Length::Px(_) => css_h.resolve(0.0),
            Length::Auto | Length::MaxContent | Length::MinContent | Length::FitContent => None,
            _ => cb_h.and_then(|h| css_h.resolve(h)),
        };
        let (mut w, mut h, w_auto, h_auto) = match (used_w, used_h) {
            (Some(w), Some(h)) => (w, h, false, false),
            (Some(w), None) => (w, ratio.map(|r| w / r).or(intrinsic_h).unwrap_or(150.0), false, true),
            (None, Some(h)) => (ratio.map(|r| h * r).or(intrinsic_w).unwrap_or(300.0), h, true, false),
            (None, None) => match (intrinsic_w, intrinsic_h, ratio) {
                (Some(iw), Some(ih), _) => (iw, ih, true, true),
                (Some(iw), None, Some(r)) => (iw, iw / r, true, true),
                (None, Some(ih), Some(r)) => (ih * r, ih, true, true),
                (Some(iw), None, None) => (iw, 150.0, true, true),
                (None, Some(ih), None) => (300.0, ih, true, true),
                // No size at all but a ratio: as wide as the containing block.
                (None, None, Some(r)) => (cb_w.max(0.0), cb_w.max(0.0) / r, true, true),
                (None, None, None) => (300.0, 150.0, true, true),
            },
        };
        // Min/max constraints; an auto axis follows the other through the
        // ratio (`width:auto; max-height:20px` on a 272x92 icon is 59x20).
        // While measuring intrinsic sizes (`cb_w` 0) a percentage limit is
        // indefinite and does not apply.
        let clamp_w = |w: f32| -> f32 {
            if cb_w > 0.0 {
                return self.clamp_content_width(style, w, cb_w);
            }
            let fixed = |len: Length| match len {
                Length::Px(v) => Some(v),
                _ => None,
            };
            w.max(fixed(style.min_width).unwrap_or(0.0)).min(fixed(style.max_width).unwrap_or(f32::INFINITY))
        };
        let clamped_w = clamp_w(w);
        if (clamped_w - w).abs() > 0.01 {
            w = clamped_w;
            if h_auto {
                if let Some(r) = ratio {
                    h = w / r;
                }
            }
        }
        let clamped_h = self.clamp_height(style, h, cb_h);
        if (clamped_h - h).abs() > 0.01 {
            h = clamped_h;
            if w_auto {
                if let Some(r) = ratio {
                    w = clamp_w(h * r);
                }
            }
        }
        (w.max(0.0), h.max(0.0))
    }

    fn replaced_size(&self, node: NodeId, style: &ComputedStyle, tag: &str, content_w: f32, cb_height: Option<f32>) -> (f32, f32) {
        if tag == "svg" {
            return self.svg_size(node, style, content_w, cb_height);
        }
        let w = style.width.resolve(content_w);
        // A percentage height resolves against the containing block's height,
        // not its width; when that height is indefinite it behaves as auto
        // so the intrinsic ratio decides (CSS 2.1 10.5). Resolving it against
        // the width made YouTube's `height:100%` thumbnail square (500x500)
        // instead of 500x281.
        let h = if matches!(style.height, Length::Percent(_) | Length::Calc { .. } | Length::Clamped { .. }) && cb_height.is_none() {
            None
        } else {
            style.height.resolve(cb_height.unwrap_or(content_w))
        };
        // `width="20%"` is a presentation hint resolved against the
        // containing block, not an intrinsic size. Markdown Guide's tux image
        // carries it; ignoring it rendered a 1080 px image in a 690 px column
        // and pushed every following section down by more than a screen.
        let attr_len = |name: &str| -> Option<f32> {
            let v = self.doc.attr(node, name)?.trim();
            if let Some(p) = v.strip_suffix('%') {
                // A percentage hint on the width resolves against the
                // containing block width. The height's percentage basis is not
                // available here, so leave it unresolved rather than assuming
                // the width is its basis.
                if name != "width" {
                    return None;
                }
                let pct = p.trim().parse::<f32>().ok()?;
                return Some((content_w * pct / 100.0).max(0.0));
            }
            v.trim_end_matches("px").trim().parse::<f32>().ok().filter(|n| *n >= 0.0)
        };
        let attr_w = attr_len("width");
        let attr_h = attr_len("height");
        let intrinsic = if tag == "img" {
            let cached = self.img_size_cache.borrow().get(&node).copied();
            match cached {
                Some(size) => size,
                None => {
                    let size = self
                        .doc
                        .image_source(node)
                        .and_then(|src| self.images.image_size(&self.base_url().resolve(&src)));
                    self.img_size_cache.borrow_mut().insert(node, size);
                    size
                }
            }
        } else if tag == "iframe" {
            Some(Size::new(300.0, 150.0))
        } else if tag == "canvas" {
            let cw = self.doc.attr(node, "width").and_then(|v| v.parse::<f32>().ok()).unwrap_or(300.0);
            let ch = self.doc.attr(node, "height").and_then(|v| v.parse::<f32>().ok()).unwrap_or(150.0);
            Some(Size::new(cw, ch))
        } else {
            None
        };
        let intrinsic_ratio = if tag == "img" && intrinsic.is_none() {
            self.doc
                .image_source(node)
                .and_then(|src| self.images.image_ratio(&self.base_url().resolve(&src)))
        } else {
            None
        };
        let ratio_only = intrinsic.is_none() && intrinsic_ratio.is_some();
        // An inline `<svg>` without a width or height is `width:auto`, which
        // for inline SVG means 100% of its containing block, not the 300x150
        // default a replaced element gets. Chromium measures such an icon as
        // 0 wide inside a shrink-to-fit box, so the indefinite case passes 0.
        // A deferred (`loading=lazy`) image that has not been fetched has no
        // intrinsic size. Chromium lays the empty box out as 0x0; reserving
        // the 300x150 replaced-element fallback pushed every later section
        // down by a screen the moment the page opened.
        let lazy_unloaded = tag == "img"
            && intrinsic.is_none()
            && self
                .doc
                .attr(node, "loading")
                .is_some_and(|v| v.eq_ignore_ascii_case("lazy"));
        let (iw, ih) = match intrinsic {
            Some(s) => (s.w, s.h),
            None if tag == "svg" => (0.0, 0.0),
            None if lazy_unloaded || ratio_only => (0.0, 0.0),
            None => (300.0, 150.0),
        };
        // An inline `<svg>` has no intrinsic size of its own; its `viewBox`
        // supplies the aspect ratio, so a CSS height alone decides the width
        // (MDN's mandala is 412px wide for a 560px height, not the 300px
        // default, which sized its whole grid column wrongly).
        let view_box = if tag == "svg" {
            self.doc.attr(node, "viewBox").and_then(|v| {
                let n: Vec<f32> = v
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter_map(|t| t.trim().parse::<f32>().ok())
                    .collect();
                if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
                    Some((n[2], n[3]))
                } else {
                    None
                }
            })
        } else {
            None
        };
        // An explicit `width`/`height` in a stylesheet overrides the element's
        // presentation-hint attributes; leaving them undeclared lets the hint
        // act as the used size, which is how `<img width=512 height=323>` is
        // 512x323 without any CSS.
        let hint_ratio = match (attr_w, attr_h) {
            (Some(aw), Some(ah)) if aw > 0.0 && ah > 0.0 && tag != "svg" => Some((aw, ah)),
            _ => None,
        };
        let attr_w = if style.size_declared & 1 != 0 { None } else { attr_w };
        let attr_h = if style.size_declared & 2 != 0 { None } else { attr_h };
        let w_spec = w.or(attr_w);
        let h_spec = h.or(attr_h);
        // An iframe has a 300x150 intrinsic size but no intrinsic aspect
        // ratio: a width alone leaves the other axis at its default (150),
        // unlike an image where the explicit width re-derives the height.
        // `width`/`height` attributes are presentation hints, overridden by
        // CSS; percentages resolve against the containing block.
        if tag == "iframe" {
            let fw = w_spec.unwrap_or(iw).max(0.0);
            let fh = h_spec.unwrap_or(ih).max(0.0);
            return (fw, fh);
        }
        let Some((vw, vh)) = view_box else {
            // Replaced elements keep their aspect ratio on the axis that is
            // `auto`, and a `max-height` that clamps the definite axis feeds
            // into that transfer: `width:auto;height:auto;max-height:128px` on
            // a 512x323 image is 202.9px wide. A definite width never
            // re-derives the height, matching Chromium's 512x128 for
            // `<img width=512 height=323 style="max-height:128px">`.
            let max_h = style
                .max_height
                .resolve(content_w)
                .filter(|_| !matches!(style.max_height, Length::Auto))
                .unwrap_or(f32::INFINITY);
            // `<img width height>` maps to `aspect-ratio: auto w / h`: the
            // natural ratio wins once the image has loaded, and the
            // attributes' ratio holds until then (or for good, if it never
            // loads). Falling back to the 300x150 placeholder's 2:1 made
            // MDN's not-yet-decoded 728x90 footer banner 364px tall.
            let attr_ratio = hint_ratio;
            let ratio = match intrinsic {
                Some(s) if s.w > 0.0 && s.h > 0.0 => Some((s.w, s.h)),
                _ => intrinsic_ratio
                    .map(|r| (r, 1.0))
                    .or(attr_ratio)
                    .or(if iw > 0.0 && ih > 0.0 { Some((iw, ih)) } else { None }),
            };
            let transfer_w = |h: f32| ratio.map(|(rw, rh)| h * rw / rh).unwrap_or(iw);
            let (mut fw, mut fh) = match (w_spec, h_spec) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, ratio.map(|(rw, rh)| w * rh / rw).unwrap_or(ih)),
                (None, Some(h)) => {
                    let h = h.min(max_h);
                    (transfer_w(h), h)
                }
                (None, None) => {
                    if ratio_only {
                        let mut w = content_w.max(0.0);
                        if let Some((rw, rh)) = ratio {
                            let h = (w * rh / rw).min(max_h);
                            if h < w * rh / rw {
                                w = h * rw / rh;
                            }
                            (w, h)
                        } else {
                            (w, 0.0)
                        }
                    } else {
                        let h = ih.min(max_h);
                        (transfer_w(h), h)
                    }
                }
            };
            // With `height: auto`, min/max-width limit the width first and the
            // height follows through the ratio (CSS 2.1 10.4): a 512px image
            // under `max-width: 96px` is 96x96, not 96x512. Responsive pages
            // put `max-width: 100%` on nearly every image.
            if h_spec.is_none() {
                if let Some((rw, rh)) = ratio {
                    let edges = if style.box_sizing == BoxSizing::BorderBox {
                        style.padding.to_edges(content_w).horizontal() + style.border_edges_width().horizontal()
                    } else {
                        0.0
                    };
                    let limit = |l: &Length| -> Option<f32> {
                        if matches!(l, Length::Auto) {
                            None
                        } else {
                            l.resolve(content_w).map(|v| (v - edges).max(0.0))
                        }
                    };
                    let mut cw = fw;
                    if let Some(mx) = limit(&style.max_width) {
                        cw = cw.min(mx);
                    }
                    if let Some(mn) = limit(&style.min_width) {
                        cw = cw.max(mn);
                    }
                    if (cw - fw).abs() > 0.01 && rw > 0.0 {
                        fw = cw;
                        fh = (cw * rh / rw).min(max_h);
                    }
                }
            }
            if fh <= 0.0 && ih > 0.0 {
                fh = ih;
            }
            if fw <= 0.0 {
                fw = iw;
            }
            return (fw.max(0.0), fh.max(0.0));
        };
        // An inline `<svg>` takes its ratio from `viewBox` rather than from an
        // intrinsic size. The attributes of the tag are that element's own
        // width/height hint, so an undeclared CSS size falls back to them.
        let mut fw = w_spec.unwrap_or(0.0).max(0.0);
        let mut fh = h_spec.unwrap_or(0.0).max(0.0);
        let width_auto = w.is_none() && attr_w.is_none();
        let height_auto = h.is_none() && attr_h.is_none();
        if width_auto && height_auto {
            fh = if fw <= 0.0 {
                0.0
            } else if vw > 0.0 {
                fw * vh / vw
            } else {
                fw
            };
        } else if width_auto && !height_auto {
            fw = (fh * vw / vh).max(0.0);
        } else if height_auto && !width_auto {
            fh = (fw * vh / vw).max(0.0);
        }
        (fw, fh)
    }

    /// 0-based index of `node` among its parent's list items, built once per
    /// parent per layout pass. Guarded by the document's child epoch; the
    /// style engine is immutable for the pass, so a cached map cannot be stale.
    fn marker_index(&self, parent: NodeId, node: NodeId) -> usize {
        let epoch = self.doc.child_epoch();
        if self.marker_cache_epoch.get() != epoch {
            self.marker_index_cache.borrow_mut().clear();
            self.marker_cache_epoch.set(epoch);
        }
        if let Some(map) = self.marker_index_cache.borrow().get(&parent) {
            return map.get(&node).copied().unwrap_or(0);
        }
        let mut map: HashMap<NodeId, usize> = HashMap::new();
        let mut index = 0usize;
        for s in self.doc.children(parent) {
            if self.doc.is_element(*s) && self.style_of(*s).display == Display::ListItem {
                map.insert(*s, index);
                index += 1;
            }
        }
        let map = Rc::new(map);
        let out = map.get(&node).copied().unwrap_or(0);
        self.marker_index_cache.borrow_mut().insert(parent, map);
        out
    }

    /// Width of Chromium's generated symbol box for disc/circle/square
    /// markers: integer font ascent arithmetic from Blink's `WidthOfSymbol`.
    fn marker_symbol_width(&self, font: &FontSpec) -> f32 {
        let ascent = self.fonts.metrics(font).ascent.round() as i32;
        ((ascent * 2 / 3 + 1) / 2 + 2) as f32
    }

    /// Inline space an inside list marker takes before the item's content.
    fn inside_marker_advance(&self, node: NodeId, style: &ComputedStyle) -> f32 {
        if style.display != Display::ListItem
            || style.list_style_position != ListStylePosition::Inside
            || style.list_style_type == ListStyleType::None
        {
            return 0.0;
        }
        match style.list_style_type {
            ListStyleType::DisclosureClosed | ListStyleType::DisclosureOpen => {
                style.font_size * 1.06
            }
            ListStyleType::Disc | ListStyleType::Circle | ListStyleType::Square => {
                let font = FontSpec::from_style(style);
                (self.marker_symbol_width(&font) + style.font_size - 1.0).max(0.0)
            }
            _ => {
                let index = self
                    .doc
                    .parent(node)
                    .map(|p| self.marker_index(p, node))
                    .unwrap_or(0);
                let text = style.list_style_type.marker(index);
                if text.is_empty() {
                    return 0.0;
                }
                let font = FontSpec::from_style(style);
                self.fonts.measure(&text, &font) + self.fonts.measure(" ", &font)
            }
        }
    }

    fn add_marker(&mut self, box_: &mut LayoutBox) {
        let style = box_.style.clone();
        let kind = style.list_style_type;
        if kind == ListStyleType::None {
            return;
        }
        let node = box_.node.unwrap();
        let font = FontSpec::from_style(&style);
        let line_height = self.line_height(&style);
        let baseline = box_.content.y + text_extents(&self.fonts.metrics(&font), line_height).0;
        let inside = style.list_style_position == ListStylePosition::Inside;
        if kind.is_disclosure() {
            // Blink's disclosure marker: a 0.66em square with its bottom on
            // the baseline, painted as a right arrow (closed) or down arrow
            // (open), and a 0.4em inline-end margin when inside.
            let s = style.font_size * 0.66;
            let x = if inside {
                box_.content.x
            } else {
                box_.content.x - s - 8.0
            };
            if self.measuring == 0 {
                self.push_text(TextFragment {
                    text: String::new(),
                    rect: Rect::new(x, baseline - s, s, s),
                    baseline,
                    font,
                    color: style.color,
                    decoration: TextDecoration::None,
                    decoration_color: None,
                    node: box_.node,
                    owner: box_.node,
                    opacity: style.opacity,
                    is_marker: true,
                    marker_shape: Some(if kind == ListStyleType::DisclosureOpen {
                        MarkerShape::DisclosureOpen
                    } else {
                        MarkerShape::DisclosureClosed
                    }),
                    rtl: false,
                    deco_lead: 0.0,
                });
            }
            return;
        }
        let index = self
            .doc
            .parent(node)
            .map(|p| self.marker_index(p, node))
            .unwrap_or(0);
        let text = kind.marker(index);
        if text.is_empty() {
            return;
        }
        let width = self.fonts.measure(&text, &font);
        let x = if inside {
            match kind {
                ListStyleType::Disc | ListStyleType::Circle | ListStyleType::Square => {
                    let sw = self.marker_symbol_width(&font);
                    box_.content.x - 1.0 + ((sw - width).max(0.0) / 2.0)
                }
                _ => box_.content.x,
            }
        } else {
            box_.content.x - width - 7.0
        };
        if self.measuring == 0 {
            self.push_text(TextFragment {
                text,
                rect: Rect::new(x, box_.content.y, width, line_height),
                baseline,
                font,
                color: style.color,
                decoration: TextDecoration::None,
                decoration_color: None,
                node: box_.node,
                owner: box_.node,
                opacity: style.opacity,
                is_marker: true,
                marker_shape: None,
                rtl: false,
                deco_lead: 0.0,
            });
        }
    }

    /// Whitespace-only inline runs between blocks do not create a line box and
    /// must not stop the surrounding margins from collapsing.
    fn inline_is_blank(&self, items: &[NodeId], style: &ComputedStyle) -> bool {
        if style.white_space.preserves_newlines() || style.white_space == WhiteSpace::BreakSpaces {
            return false;
        }
        items.iter().all(|n| {
            matches!(self.doc.node(*n).map(|x| x.node_type.clone()),
                Some(NodeType::Text(t)) if t.trim().is_empty())
        })
    }

    fn layout_flow(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        content: Rect,
        cb_height: Option<f32>,
        depth: u32,
        allow_top_escape: bool,
        allow_bottom_escape: bool,
        bfc: bool,
    ) -> (Vec<LayoutBox>, f32, f32, f32) {
        let mut children = Vec::new();
        let mut inline_items: Vec<NodeId> = Vec::new();
        // Bottom edge of the last in-flow border box.
        let mut y = content.y;
        // Margins pending between `y` and the next border box.
        let mut strut = MarginStrut::zero();
        let mut first_block = true;
        let mut last_was_inline = false;
        // A split inline box (an inline holding block children) keeps its
        // margins inside the parent: Chrome reports a 226px figure for a
        // 200px image carrying a 26px bottom margin. Letting that margin
        // escape made Grid by Example's cards 26px short.
        let mut last_was_split_inline = false;
        let mut float_bottom = content.y;
        let mut floats: Vec<(Rect, Float)> = Vec::new();
        // Self-collapsing boxes are positioned once the next margin is known:
        // their own margins collapse with the following sibling's.
        let mut deferred: Vec<usize> = Vec::new();
        // Set once the trailing inline content has produced a line, so generated
        // content joins that line instead of adding a second one.
        let mut laid_line = false;
        let mut escaped_top = 0.0f32;
        let bottom_edge = style.padding.to_edges(0.0).bottom + style.border_edges_width().bottom;
        // Only the block's own first line box uses its `text-indent`.
        self.pending_indent = style.text_indent;
        // Floats shorten the lines of every block that overlaps them, so they
        // stay active for nested content until this flow finishes.
        let saved_floats = self.active_floats.clone();
        if bfc {
            self.bfc_float_bottoms.push(content.y);
        }

        // `display: contents` boxes generate no box of their own: their
        // children take their place in this formatting context. Without this
        // they got an empty box and their contents collapsed to zero (MDN's
        // `mdn-dropdown` menu buttons never rendered).
        let doc = self.doc;
        let rendered = doc.rendered_children_slice(node);
        let mut flat_buf: Vec<NodeId> = Vec::new();
        let kids: &[NodeId] = if rendered
            .iter()
            .any(|c| doc.is_element(*c) && self.style_of(*c).display == Display::Contents)
        {
            self.flatten_contents(node, &mut flat_buf, 0);
            &flat_buf
        } else {
            rendered
        };
        // A closed `<details>` shows only its first summary. Chromium keeps
        // laying out the hidden children but excludes them from the details'
        // height; laying them out in flow made Dawn's closed accordion 34px
        // too tall and pushed everything below it down.
        let mut summary_buf = [NodeId(0); 1];
        let kids: &[NodeId] = if self.doc.tag_name(node) == "details"
            && self.doc.attr(node, "open").is_none()
        {
            if let Some(summary) = kids.iter().copied().find(|k| self.doc.tag_name(*k) == "summary") {
                summary_buf[0] = summary;
                &summary_buf[..1]
            } else {
                &[]
            }
        } else {
            kids
        };
        // Whether any child contributes to the flow. An element with none but
        // with generated content (an icon-only button) still has a line box.
        let mut has_in_flow = false;
        for c in kids.iter() {
            match self.doc.node(*c).map(|n| n.node_type.clone()) {
                Some(NodeType::Text(t)) => {
                    if !t.trim().is_empty() {
                        has_in_flow = true;
                    }
                }
                Some(NodeType::Element(_)) => {
                    let cs = self.style_of(*c);
                    if cs.display != Display::None && !cs.position.is_out_of_flow() {
                        has_in_flow = true;
                    }
                }
                _ => {}
            }
        }
        // Block-level generated ::before/::after boxes take part in the
        // normal block flow (CSS 2.1 12.1). YouTube sizes each search
        // thumbnail with `::before { padding-top: 56.11% }`; skipping block
        // pseudos collapsed the thumbnail and its row to 0/162px.
        if let Some(ps) = self.styles.pseudo_style_rc(node, PseudoElement::Before) {
            if ps.content.is_some()
                && ps.display != Display::None
                && !ps.display.is_inline_level()
                && !ps.position.is_out_of_flow()
            {
                let kind = kind_for(&ps, "");
                let provisional_y = y + strut.value();
                let mut b = self.layout_element(
                    node,
                    Some(PseudoElement::Before),
                    content.x,
                    provisional_y,
                    content.w,
                    cb_height,
                    None,
                    None,
                    kind,
                    depth + 1,
                );
                let m = b.margin;
                let lead = strut.add(m.top).add_strut(MarginStrut::new(b.collapsed_top));
                let top = if first_block && allow_top_escape {
                    escaped_top = lead.value();
                    content.y
                } else {
                    y + lead.value()
                };
                let dy = top - b.rect.y;
                if dy.abs() > 0.01 {
                    let text_start = self.texts.len();
                    let image_start = self.images_out.len();
                    self.translate_subtree(&mut b, 0.0, dy, text_start, image_start);
                }
                y = top + b.rect.h;
                strut = MarginStrut::new(m.bottom).add_strut(MarginStrut::new(b.collapsed_bottom));
                first_block = false;
                last_was_inline = false;
                children.push(b);
            }
        }
        for child in kids.iter().copied() {
            match self.doc.node(child).map(|n| n.node_type.clone()) {
                Some(NodeType::Text(_)) => inline_items.push(child),
                Some(NodeType::Element(_)) => {
                    if matches!(
                        self.doc.tag_name(child),
                        "style" | "script" | "template" | "head" | "title" | "meta" | "link"
                            | "noscript" | "base"
                    ) {
                        continue;
                    }
                    let cs = self.style_of(child);
                    if cs.display == Display::None {
                        continue;
                    }
                    if cs.position.is_out_of_flow() {
                        // Out-of-flow boxes do not interrupt a line box. The
                        // hidden radios between Dawn's variant labels are
                        // absolutely positioned; flushing here put every label
                        // on its own line and stacked the pills.
                        let cb = self.containing_block();
                        let mut static_y = y + strut.value();
                        let b = self.layout_absolute(child, None, &cs, cb, &mut static_y, content, depth);
                        children.push(b);
                        continue;
                    }
                    if cs.display.is_inline_level() && cs.float == Float::None {
                        // An inline box that contains block-level children is
                        // split by browsers: the blocks belong to the block
                        // container and take its full width. Veyra cannot split
                        // inline boxes yet, so lay such boxes out as blocks
                        // rather than measuring the whole subtree
                        // shrink-to-fit.
                        if cs.display != Display::Inline || !self.inline_holds_block(child) {
                            inline_items.push(child);
                            continue;
                        }
                    }
                    self.flush_inline_if_any(
                        &mut inline_items,
                        &mut children,
                        content,
                        style,
                        node,
                        &mut y,
                        &mut strut,
                        &mut last_was_inline,
                        &mut deferred,
                        &mut first_block,
                        depth,
                    );
                    let m = self.resolve_margins(&cs, content.w);
                    if cs.clear != Clear::None {
                        // Clearance stops margin collapsing with the float and
                        // prevents the cleared block from collapsing out of its
                        // parent: it has to sit below the float.
                        y = y.max(float_bottom);
                        strut = MarginStrut::zero();
                        first_block = false;
                    }
                    if cs.float != Float::None {
                        // A float with a width uses it (border box here);
                        // only `width: auto` shrinks to fit. GOV.UK's
                        // `width: 66.6667%` columns came out as wide as
                        // their text.
                        let mut w = match cs.width.resolve(content.w) {
                            Some(sw) if !cs.width.is_intrinsic() => {
                                let edges = cs.padding.to_edges(content.w).horizontal()
                                    + cs.border_edges_width().horizontal();
                                if cs.box_sizing == BoxSizing::BorderBox {
                                    sw.max(edges)
                                } else {
                                    sw + edges
                                }
                            }
                            _ => {
                                let w = self.shrink_to_fit(child, &cs, content.w);
                                w.min(content.w)
                            }
                        };
                        w = w.max(0.0);
                        let outer_w = w + m.left + m.right;
                        // CSS 2.1 9.5.1: a float goes as high as it can, never
                        // above an earlier float, and beside the floats already
                        // there when it fits, else below them. Every left float
                        // went to the content edge, so float-based menus
                        // (SQLite's, `li{float:left}`) piled onto one spot.
                        let mut fy = y + strut.value();
                        for (r, _) in &floats {
                            fy = fy.max(r.y);
                        }
                        let mut fx = None;
                        for _ in 0..64 {
                            let (li, ri) = float_insets(&self.active_floats, fy, 1.0, content);
                            if outer_w <= content.w - li - ri + 0.01 || (li <= 0.0 && ri <= 0.0) {
                                fx = Some(if cs.float == Float::Right {
                                    content.right() - ri - outer_w
                                } else {
                                    content.x + li
                                });
                                break;
                            }
                            let next = self
                                .active_floats
                                .iter()
                                .filter(|(r, _)| r.y <= fy + 0.5 && r.bottom() > fy + 0.5)
                                .map(|(r, _)| r.bottom())
                                .fold(f32::INFINITY, f32::min);
                            if !next.is_finite() {
                                break;
                            }
                            fy = next;
                        }
                        let fx = fx.unwrap_or(if cs.float == Float::Right {
                            content.right() - outer_w
                        } else {
                            content.x
                        });
                        let b = self.layout_element(
                            child, None, fx, fy, content.w, cb_height, Some(w), None,
                            kind_for(&cs, self.doc.tag_name(child)), depth + 1,
                        );
                        // Floats are avoided by their margin boxes.
                        let outer = Rect::new(
                            b.rect.x - b.margin.left,
                            b.rect.y - b.margin.top,
                            b.rect.w + b.margin.horizontal(),
                            b.rect.h + b.margin.vertical(),
                        );
                        float_bottom = float_bottom.max(outer.bottom());
                        for bottom in &mut self.bfc_float_bottoms {
                            *bottom = bottom.max(outer.bottom());
                        }
                        floats.push((outer, cs.float));
                        self.active_floats.push((outer, cs.float));
                        children.push(b);
                        continue;
                    }
                    // Lay the block out where its own margins put it, then fold
                    // every adjoining margin (previous sibling's, its own, and
                    // any that escaped its children) into one strut.
                    let provisional_y = y + strut.value();
                    // An inline box that holds block-level children is split
                    // around them by browsers; the piece we lay out must be a
                    // block container, or its margins never reach the parent.
                    // Grid by Example wraps each card image in `<a>` and gives
                    // every `*` a 26px bottom margin: as an inline box the
                    // anchor swallowed that margin and every card was 26px
                    // short against Chromium.
                    let blockified_inline = cs.display == Display::Inline
                        && self.inline_holds_block(child);
                    let kind = if blockified_inline {
                        LayoutKind::Block
                    } else {
                        kind_for(&cs, self.doc.tag_name(child))
                    };
                    let mut b = self.layout_element(
                        child, None, content.x, provisional_y, content.w, cb_height, None, None,
                        kind, depth + 1,
                    );
                    let lead = strut.add(m.top).add_strut(MarginStrut::new(b.collapsed_top));
                    let top = if first_block && allow_top_escape {
                        escaped_top = lead.value();
                        content.y
                    } else {
                        y + lead.value()
                    };
                    let dy = top - b.rect.y;
                    // `<center>` resolves to `text-align: -webkit-center`, which
                    // centres block-level children as well as inline content.
                    // Auto margins were already resolved inside `layout_element`,
                    // so only the space they left over is split here.
                    let mut dx = 0.0;
                    if style.text_align.resolve(style.direction == Direction::Rtl)
                        == TextAlign::WebkitCenter
                    {
                        let free = content.w - b.margin.left - b.rect.w - b.margin.right;
                        if free > 0.01 {
                            dx = free / 2.0;
                        }
                    }
                    if dx.abs() > 0.01 || dy.abs() > 0.01 {
                        let text_start = self.texts.len();
                        let image_start = self.images_out.len();
                        self.translate_subtree(&mut b, dx, dy, text_start, image_start);
                    }
                    let self_collapsing = b.rect.h <= 0.5
                        && b.padding.vertical() <= 0.0
                        && b.border.vertical() <= 0.0
                        && !last_was_inline;
                    if self_collapsing {
                        // Its top and bottom margins collapse through it and
                        // stay pending for the next sibling.
                        strut = lead
                            .add(m.bottom)
                            .add_strut(MarginStrut::new(b.collapsed_bottom));
                        deferred.push(children.len());
                        children.push(b);
                        continue;
                    }
                    if cs.position == Position::Relative {
                        let dx = cs.left.resolve(content.w).unwrap_or(0.0)
                            - cs.right.resolve(content.w).unwrap_or(0.0);
                        let dyr = cs.top.resolve(0.0).unwrap_or(0.0)
                            - cs.bottom.resolve(0.0).unwrap_or(0.0);
                        if dx != 0.0 || dyr != 0.0 {
                            let text_start = self.texts.len();
                            let image_start = self.images_out.len();
                            self.translate_subtree(&mut b, dx, dyr, text_start, image_start);
                        }
                    }
                    // Self-collapsing blocks sit at the next border edge, which
                    // is where their collapsed-through margins end up.
                    self.place_deferred(&mut children, &mut deferred, top);
                    // Relative offsets move the box's paint position but not
                    // the flow position of its siblings.
                    y = top + b.rect.h;
                    strut =
                        MarginStrut::new(m.bottom).add_strut(MarginStrut::new(b.collapsed_bottom));
                    first_block = false;
                    last_was_inline = false;
                    last_was_split_inline = blockified_inline;
                    children.push(b);
                }
                _ => {}
            }
        }

        if !inline_items.is_empty() && !self.inline_is_blank(&inline_items, style) {
            let at = y + strut.value();
            self.place_deferred(&mut children, &mut deferred, at);
            let mut cursor = at;
            laid_line = true;
            self.flush_inline(
                &mut inline_items,
                &mut children,
                content,
                style,
                node,
                &mut cursor,
                depth,
            );
            y = cursor;
            strut = MarginStrut::zero();
            last_was_inline = true;
            first_block = false;
        }
        // Generated content with nothing around it still makes a line box:
        // `<button>::before { content: "\\f101" }` is how icon fonts work, and
        // it used to lay out nothing at all (height 0 against Chromium's 19px).
        if !has_in_flow && !laid_line && self.inline_pseudo_has_content(node) {
            let at = y + strut.value();
            self.place_deferred(&mut children, &mut deferred, at);
            let (boxes, h) = self.layout_inline_group(&[], content, style, node, at, depth);
            // A text-only line produces fragments, not boxes, so the height is
            // the signal that a line exists.
            children.extend(boxes);
            if h > 0.0 {
                y = at + h;
                strut = MarginStrut::zero();
                last_was_inline = true;
                first_block = false;
            }
        }
        if let Some(ps) = self.styles.pseudo_style_rc(node, PseudoElement::After) {
            if ps.content.is_some()
                && ps.display != Display::None
                && !ps.display.is_inline_level()
                && !ps.position.is_out_of_flow()
            {
                let kind = kind_for(&ps, "");
                let provisional_y = y + strut.value();
                let mut b = self.layout_element(
                    node,
                    Some(PseudoElement::After),
                    content.x,
                    provisional_y,
                    content.w,
                    cb_height,
                    None,
                    None,
                    kind,
                    depth + 1,
                );
                let m = b.margin;
                let lead = strut.add(m.top).add_strut(MarginStrut::new(b.collapsed_top));
                let top = if first_block && allow_top_escape {
                    escaped_top = lead.value();
                    content.y
                } else {
                    y + lead.value()
                };
                let dy = top - b.rect.y;
                if dy.abs() > 0.01 {
                    let text_start = self.texts.len();
                    let image_start = self.images_out.len();
                    self.translate_subtree(&mut b, 0.0, dy, text_start, image_start);
                }
                y = top + b.rect.h;
                strut = MarginStrut::new(m.bottom).add_strut(MarginStrut::new(b.collapsed_bottom));
                first_block = false;
                last_was_inline = false;
                children.push(b);
            }
        }
        // The clearfix: a block-level `::after { content: ""; clear: both }`
        // sits below the floats before it, so its parent grows around them.
        // GOV.UK's `.govuk-grid-row` and Bootstrap 3's `.row` are built on
        // it; ignoring the clearance collapsed every such row to 0px.
        if let Some(after) = self.styles.pseudo_style_rc(node, PseudoElement::After) {
            if after.content.is_some()
                && after.clear != Clear::None
                && !after.display.is_inline_level()
                && after.display != Display::None
                && !after.position.is_out_of_flow()
                && float_bottom > y
            {
                let at = y + strut.value();
                self.place_deferred(&mut children, &mut deferred, at);
                y = at.max(float_bottom);
                strut = MarginStrut::zero();
            }
        }
        if !deferred.is_empty() {
            let at = y + strut.value();
            self.place_deferred(&mut children, &mut deferred, at);
        }

        let trailing = strut.value();
        let escapes_bottom =
            allow_bottom_escape && !last_was_inline && !last_was_split_inline && bottom_edge <= 0.0;
        let mut height = y - content.y;
        let mut escaped_bottom = 0.0;
        if escapes_bottom {
            // The last child's bottom margin collapses out of this box; the
            // parent folds it into the gap before its next sibling.
            escaped_bottom = trailing;
        } else {
            height += trailing;
        }
        // A box with no in-flow content still reports the margin that
        // collapses through it, so an empty wrapper does not swallow it.
        if first_block && allow_top_escape && escaped_top == 0.0 {
            escaped_top = trailing;
        }
        if bfc {
            // Only a block formatting context contains its floats; elsewhere
            // the float may overflow the box without growing it. Floats
            // registered while laying out descendants are included too.
            let bottom = self.bfc_float_bottoms.pop().unwrap_or(float_bottom);
            height = height.max(bottom - content.y);
        }
        // A positioned `::before`/`::after` box of a block container has no DOM
        // node, so no child loop above can reach it: give it its own absolute
        // pass against the containing block, as flex and grid already do.
        // Without this a block's `::after` icon was excluded from the flow but
        // never laid out, so it did not paint at all.
        for p in [PseudoElement::Before, PseudoElement::After] {
            if !self.pseudo_out_of_flow(node, p) {
                continue;
            }
            let Some(ps) = self.styles.pseudo_style_rc(node, p) else {
                continue;
            };
            let cb = self.containing_block();
            let mut static_y = y;
            children.push(self.layout_absolute(
                node,
                Some(p),
                &ps,
                cb,
                &mut static_y,
                content,
                depth,
            ));
        }
        self.active_floats = saved_floats;
        (children, height.max(0.0), escaped_top, escaped_bottom)
    }

    /// Flushes pending inline content before a block-level sibling. A line box
    /// does not collapse with margins, so it starts after the pending strut.
    #[allow(clippy::too_many_arguments)]
    fn flush_inline_if_any(
        &mut self,
        items: &mut Vec<NodeId>,
        children: &mut Vec<LayoutBox>,
        content: Rect,
        style: &ComputedStyle,
        node: NodeId,
        y: &mut f32,
        strut: &mut MarginStrut,
        last_was_inline: &mut bool,
        deferred: &mut Vec<usize>,
        first_block: &mut bool,
        depth: u32,
    ) {
        if items.is_empty() {
            return;
        }
        if self.inline_is_blank(items, style) {
            items.clear();
            return;
        }
        let at = *y + strut.value();
        self.place_deferred(children, deferred, at);
        let mut cursor = at;
        self.flush_inline(items, children, content, style, node, &mut cursor, depth);
        *y = cursor;
        *strut = MarginStrut::zero();
        *last_was_inline = true;
        // A line box has already been laid out, so the next block is no longer
        // the first in-flow child: letting it escape its top margin put every
        // block that follows bare inline content (an image, a text run) at the
        // parent's top edge instead of below that line.
        *first_block = false;
    }

    fn place_deferred(&mut self, children: &mut [LayoutBox], deferred: &mut Vec<usize>, at: f32) {
        for index in deferred.drain(..) {
            let dy = at - children[index].rect.y;
            if dy.abs() > 0.01 {
                self.shift_owned(&mut children[index], 0, 0, 0.0, dy);
            }
        }
    }

    fn flush_inline(
        &mut self,
        items: &mut Vec<NodeId>,
        children: &mut Vec<LayoutBox>,
        content: Rect,
        parent_style: &ComputedStyle,
        parent_node: NodeId,
        cursor: &mut f32,
        depth: u32,
    ) {
        if items.is_empty() {
            return;
        }
        if self.inline_is_blank(items, parent_style) {
            items.clear();
            return;
        }
        let group = std::mem::take(items);
        let (boxes, h) = self.layout_inline_group(&group, content, parent_style, parent_node, *cursor, depth);
        children.extend(boxes);
        *cursor += h;
    }

    fn containing_block(&self) -> Rect {
        self.cb_stack
            .last()
            .copied()
            .unwrap_or_else(|| Rect::new(0.0, 0.0, self.icb_w, self.viewport.h))
    }

    fn layout_absolute(
        &mut self,
        node: NodeId,
        pseudo: Option<PseudoElement>,
        style: &ComputedStyle,
        cb: Rect,
        cursor: &mut f32,
        content: Rect,
        depth: u32,
    ) -> LayoutBox {
        let cb = if style.position == Position::Fixed {
            // Fixed boxes are positioned against the initial containing block:
            // the viewport minus the classic scrollbar strip the root reserves
            // (`scrollbar-gutter: stable`, which docs sites set on `html`).
            Rect::new(0.0, 0.0, self.icb_w, self.viewport.h)
        } else {
            cb
        };
        let base_style = style;
        let anchor_style_rc = self.anchored_style(base_style, cb);
        let style = anchor_style_rc.as_deref().unwrap_or(base_style);
        let m = self.resolve_margins(style, cb.w);
        let left = style.left.resolve(cb.w);
        let right = style.right.resolve(cb.w);
        let top = style.top.resolve(cb.h);
        let bottom = style.bottom.resolve(cb.h);
        let height = style.height.resolve(cb.h);
        let width = style
            .width
            .resolve(cb.w)
            // `aspect-ratio` with a definite height gives an `auto` width
            // (CSS sizing 4.1), and it comes before shrink-to-fit: Wikipedia's
            // play icon is `width:auto; height:min(50px,70%);
            // aspect-ratio:1/1` with no content, so shrink-to-fit is 0 while
            // Chromium lays it at 50. The 0-width box then let `margin:auto`
            // push 125px of empty margin past the video frame.
            .or_else(|| {
                let (rw, rh) = style.aspect_ratio?;
                let h = height.filter(|h| *h > 0.0)?;
                if rw > 0.0 && rh > 0.0 {
                    Some(h * rw / rh)
                } else {
                    None
                }
            })
            .or_else(|| self.intrinsic_content_width(node, style, cb.w));
        // An absolutely positioned box with `width: auto` is shrink-to-fit,
        // not stretch-to-fill (CSS 2.1 §10.3.7).
        let natural_w = self.shrink_to_fit(node, style, cb.w);
        // `layout_element` takes every forced size as a border-box size, so a
        // specified (content-box) width gains its padding on the way in.
        let pad_h = style.padding.to_edges(cb.w).horizontal()
            + style.border_edges_width().horizontal();
        let to_border = |w: f32| {
            if style.box_sizing == BoxSizing::BorderBox {
                w
            } else {
                w + pad_h
            }
        };
        let auto_w = if width.is_none() { Some(natural_w) } else { None };
        let auto_forced = auto_w;

        let (mx, forced_w) = match (left, right, width) {
            (Some(l), Some(r), None) => (cb.x + l, Some((cb.w - l - r).max(0.0))),
            (Some(l), _, Some(w)) => (cb.x + l, Some(to_border(w))),
            (None, Some(r), Some(w)) => (cb.right() - r - w - m.left - m.right, Some(to_border(w))),
            (None, Some(r), None) => {
                let w = auto_w.unwrap_or(natural_w);
                (cb.right() - r - w - m.left - m.right, auto_forced)
            }
            (Some(l), None, None) => (cb.x + l, auto_forced),
            // No offsets: the box keeps its static position, which `content`
            // already carries in page coordinates. Adding `cb.x` as well put
            // every `left: auto` box at its parent's offset twice: GOV.UK's
            // hidden search label landed at x=1882 instead of x=931, and the
            // same shape widened the document on The Guardian, Dawn and
            // rust-lang.org.
            _ => (content.x.max(0.0), auto_forced),
        };
        let (my, forced_h) = match (top, bottom, height) {
            (Some(t), Some(b), None) => (cb.y + t, Some((cb.h - t - b).max(0.0))),
            (Some(t), _, Some(h)) => (cb.y + t, Some(h)),
            (None, Some(b), Some(h)) => (cb.bottom() - b - h - m.top - m.bottom, Some(h)),
            _ => {
                // A lone `top` with an auto height still moves the box (an
                // off-screen skip link is `position: absolute; top: -320px`),
                // while a bottom-only box is placed after its height is known.
                let y = match top {
                    Some(t) => cb.y + t,
                    None if bottom.is_none() => *cursor,
                    None => cb.y,
                };
                (y, height)
            }
        };
        // Auto horizontal margins on an absolutely positioned box resolve to
        // 0 unless `left`, `width` and `right` are all definite, in which case
        // they take the free space between them (CSS Position 3 / CSS 2.1
        // 10.3.7). The generic block pass assumes the second case; here the
        // first would move the box by a margin it never had. Chromium keeps
        // Wikipedia's icon at left:50% + 0 margin, and keeps 125px margins on
        // a `left:0; right:0; width:0` box.
        let all_offsets_definite = left.is_some() && right.is_some() && width.is_some();
        self.suppress_auto_margins = !all_offsets_definite;
        self.cb_stack.push(Rect::new(cb.x, cb.y, cb.w, cb.h));
        self.style_override = anchor_style_rc.clone();
        let mut b = self.layout_element(
            node, pseudo, mx, my, cb.w, Some(cb.h), forced_w, forced_h,
            kind_for(style, self.doc.tag_name(node)), depth + 1,
        );
        self.style_override = None;
        b.abs_cb = Some(cb);
        self.cb_stack.pop();
        // With an auto height the box had to be laid out before its height was
        // known, so apply a bottom-only offset afterwards.
        if top.is_none() && height.is_none() {
            if let Some(bottom) = bottom {
                let target = cb.bottom() - bottom - b.rect.h - m.bottom;
                let dy = target - b.rect.y;
                if dy.abs() > 0.01 {
                    let text_start = self.texts.len();
                    let image_start = self.images_out.len();
                    self.translate_subtree(&mut b, 0.0, dy, text_start, image_start);
                }
            }
        }
        if base_style.has_anchor_positioning() && pseudo.is_none() {
            let candidates = self.anchor_candidates(base_style, cb);
            let mut chosen: Option<(f32, f32)> = None;
            let mut last: Option<(f32, f32)> = None;
            for cand in &candidates {
                let Some((ox, oy, cm)) = self.place_anchored(cand, cb, b.rect.w, b.rect.h)
                else {
                    continue;
                };
                let x = ox.unwrap_or(b.rect.x);
                let y = oy.unwrap_or(b.rect.y);
                last = Some((x, y));
                if self.placement_fits(x, y, b.rect.w, b.rect.h, cm, cb) {
                    chosen = Some((x, y));
                    break;
                }
            }
            if let Some((x, y)) = chosen.or(last) {
                let dx = x - b.rect.x;
                let dy = y - b.rect.y;
                if dx.abs() > 0.01 || dy.abs() > 0.01 {
                    self.translate_subtree(&mut b, dx, dy, 0, 0);
                }
            }
        }
        b
    }

    /// Re-places the out-of-flow boxes under `b` whose containing block was
    /// `old` (laid out before its height was known) for the final `new`:
    /// bottom-anchored boxes move, boxes sized from the block's height
    /// (`top` + `bottom`, a percentage height) grow. Content inside a resized
    /// box keeps its positions; it is laid out from the top either way.
    fn fix_abs_for_height(&mut self, b: &mut LayoutBox, old: Rect, new: Rect) {
        let same = |r: &Rect| {
            (r.x - old.x).abs() < 0.01 && (r.y - old.y).abs() < 0.01 && (r.w - old.w).abs() < 0.01 && (r.h - old.h).abs() < 0.01
        };
        if b.abs_cb.as_ref().is_some_and(same) && b.style.position == Position::Absolute {
            let st = b.style.clone();
            let top = |h: f32| st.top.resolve(h);
            let bottom = |h: f32| st.bottom.resolve(h);
            let height = |h: f32| st.height.resolve(h);
            let (t0, t1) = (top(old.h), top(new.h));
            let (b0, b1) = (bottom(old.h), bottom(new.h));
            let (h0, h1) = (height(old.h), height(new.h));
            let mut dy = 0.0;
            let mut dh = 0.0;
            match (t0, b0, h0) {
                (Some(_), Some(_), None) => {
                    let (t0, t1, b0, b1) = (t0.unwrap(), t1.unwrap_or(0.0), b0.unwrap(), b1.unwrap_or(0.0));
                    dy = t1 - t0;
                    dh = (new.h - t1 - b1).max(0.0) - (old.h - t0 - b0).max(0.0);
                }
                (Some(_), _, Some(_)) => {
                    dy = t1.unwrap_or(0.0) - t0.unwrap_or(0.0);
                    dh = h1.unwrap_or(0.0) - h0.unwrap_or(0.0);
                }
                (None, Some(_), _) => {
                    dh = h1.unwrap_or(0.0) - h0.unwrap_or(0.0);
                    dy = (new.bottom() - b1.unwrap_or(0.0)) - (old.bottom() - b0.unwrap_or(0.0)) - dh;
                }
                (Some(_), None, None) => dy = t1.unwrap_or(0.0) - t0.unwrap_or(0.0),
                (None, None, Some(_)) => dh = h1.unwrap_or(0.0) - h0.unwrap_or(0.0),
                (None, None, None) => {}
            }
            if dh.abs() > 0.01 {
                let dh = dh.max(-b.content.h);
                b.rect.h += dh;
                b.content.h += dh;
                b.scroll_size.h = b.scroll_size.h.max(b.content.h);
            }
            if dy.abs() > 0.01 {
                self.shift_owned(b, 0, 0, 0.0, dy);
            }
            b.abs_cb = Some(new);
        }
        for c in &mut b.children {
            self.fix_abs_for_height(c, old, new);
        }
    }

    fn translate_subtree(&mut self, b: &mut LayoutBox, dx: f32, dy: f32, _text_start: usize, _image_start: usize) {
        // Grid and flex placement can move a box after its inline content has
        // already produced fragments, so match fragments by node ownership
        // instead of relying on a positional watermark.
        self.shift_owned(b, 0, 0, dx, dy);
    }

    fn push_text(&mut self, f: TextFragment) {
        let k = self.texts.len() as u32;
        if let Some(n) = f.node {
            self.text_index.entry(n).or_default().push(k);
        }
        if let Some(o) = f.owner.filter(|o| Some(*o) != f.node) {
            self.text_index.entry(o).or_default().push(k);
        }
        self.texts.push(Rc::new(f));
    }

    /// Moves a laid-out subtree together with the text fragments and images
    /// its nodes own (from index `min_text`/`min_image` on). Used when a
    /// collapsed margin, flex/grid placement or table row moves a box after
    /// its content produced fragments.
    ///
    /// Fragments are found through `text_index`, not by scanning the list: a
    /// scan per placed table cell or flex item was quadratic in table size
    /// and 47% of IANA's whole load (40.9 of 86.2 G instructions).
    fn shift_owned(&mut self, b: &mut LayoutBox, min_text: usize, min_image: usize, dx: f32, dy: f32) {
        let mut nodes = Vec::new();
        collect_box_nodes(b, &mut nodes);
        translate_box(b, dx, dy);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let mut hits: Vec<u32> = Vec::new();
        for n in &nodes {
            if let Some(list) = self.text_index.get(n) {
                // Indices grow along each list, so skip below `min_text`.
                let from = list.partition_point(|&k| (k as usize) < min_text);
                hits.extend_from_slice(&list[from..]);
            }
        }
        // A fragment is indexed under its text node and its owner; both can
        // be in the subtree, and it must move once.
        hits.sort_unstable();
        hits.dedup();
        for k in hits {
            let t = make_text_mut(&mut self.texts[k as usize]);
            t.rect.x += dx;
            t.rect.y += dy;
            t.baseline += dy;
        }
        if self.images_out.len() > min_image {
            let set: veyra_dom::NodeSet = nodes.iter().copied().collect();
            for i in &mut self.images_out[min_image..] {
                if set.contains(&i.node) {
                    i.rect.x += dx;
                    i.rect.y += dy;
                }
            }
        }
    }

    // ---- inline layout ---------------------------------------------------

    /// Vertical extent of an inline element's border box on a line whose
    /// baseline is `baseline`. Chromium's inline box is its font's content
    /// area (ascent and descent, each rounded to whole pixels) plus vertical
    /// padding and border, independent of `line-height`: a link on a 24px
    /// line in 16px Inter measures 20px tall, not 24.
    fn inline_extent(
        &mut self,
        node: NodeId,
        baseline: f32,
        cache: &mut NodeMap<(f32, f32)>,
    ) -> (f32, f32) {
        let (up, down) = match cache.get(&node) {
            Some(v) => *v,
            None => {
                let st = self.style_of(node);
                let m = self.fonts.metrics(&FontSpec::from_style(&st));
                let pad = st.padding.to_edges(0.0);
                let border = st.border_edges_width();
                let v = (m.ascent.round() + pad.top + border.top, m.descent.round() + pad.bottom + border.bottom);
                cache.insert(node, v);
                v
            }
        };
        (baseline - up, baseline + down)
    }

    fn layout_inline_group(
        &mut self,
        items: &[NodeId],
        content: Rect,
        parent_style: &ComputedStyle,
        parent_node: NodeId,
        start_y: f32,
        depth: u32,
    ) -> (Vec<LayoutBox>, f32) {
        self.layout_inline_group_with(items, content, parent_style, parent_node, start_y, depth, true)
    }

    /// `with_pseudos: false` lays out `items` alone, for an anonymous box
    /// whose container's `::before`/`::after` are boxes of their own (a flex
    /// container's generated items).
    #[allow(clippy::too_many_arguments)]
    fn layout_inline_group_with(
        &mut self,
        items: &[NodeId],
        content: Rect,
        parent_style: &ComputedStyle,
        parent_node: NodeId,
        start_y: f32,
        depth: u32,
        with_pseudos: bool,
    ) -> (Vec<LayoutBox>, f32) {
        let mut tokens: Vec<InlineToken> = Vec::new();
        let before_style = if with_pseudos { self.styles.pseudo_style_rc(parent_node, PseudoElement::Before) } else { None };
        if let Some(before) = before_style {
            // Positioned pseudo boxes are out of flow and take no room on the
            // line.
            if before.content.is_some()
                && before.display != Display::None
                && !before.position.is_out_of_flow()
            {
                self.push_pseudo_token(&before, None, &mut tokens);
            }
        }
        let mut ancestors = Vec::new();
        let context_style = Rc::new(parent_style.clone());
        let outer_cb_w = self.inline_cb_w.replace(content.w);
        for item in items {
            self.collect_inline(*item, &mut ancestors, &context_style, &mut tokens);
        }
        self.inline_cb_w = outer_cb_w;
        let after_style = if with_pseudos { self.styles.pseudo_style_rc(parent_node, PseudoElement::After) } else { None };
        if let Some(after) = after_style {
            if after.content.is_some()
                && after.display != Display::None
                && !after.position.is_out_of_flow()
            {
                self.push_pseudo_token(&after, None, &mut tokens);
            }
        }
        if tokens.is_empty() {
            return (Vec::new(), 0.0);
        }
        let base_level = crate::bidi::base_level(parent_style.direction);
        assign_levels(&mut tokens, base_level);

        // The line box is exactly `line-height` tall, even when that is
        // smaller than the font: clamping it up to the font size made a 56px
        // run with `line-height: 20px` one 56px line instead of Chromium's 20.
        let line_height = self.line_height(parent_style);
        let mut lines: Vec<Vec<PlacedToken>> = Vec::new();
        let mut current: Vec<PlacedToken> = Vec::new();
        let mut x = 0.0f32;
        let mut pending_space: Option<f32> = None;
        let max_w = content.w.max(0.0);
        let mut line_insets: Vec<(f32, f32)> = Vec::new();
        let mut line_top = start_y;
        let mut cur_inset = float_insets(&self.active_floats, line_top, line_height, content);

        let plain_key = line_plan_key(
            items,
            self.doc,
            parent_style,
            &tokens,
            max_w,
            self.active_floats.is_empty(),
            base_level,
        );
        let hit_widths: Vec<u32> = if plain_key.is_some() {
            tokens.iter().map(|t| t.width.to_bits()).collect()
        } else {
            Vec::new()
        };
        let mut hit_cached = false;
        if let Some(key) = &plain_key {
            DBG_LINE_ELIGIBLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.line_cache_on {
                if let Some(plan) = self.line_cache.get(key) {
                    let widths_match = plan.widths.len() == hit_widths.len()
                        && plan.widths.iter().zip(hit_widths.iter()).all(|(a, b)| a == b);
                    if widths_match {
                        let mut cached = Vec::with_capacity(plan.lines.len());
                        let mut valid = true;
                        for plan_line in &plan.lines {
                            let mut line = Vec::with_capacity(plan_line.len());
                            for p in plan_line {
                                if let Some(tok) = tokens.get(p.token) {
                                    line.push(PlacedToken {
                                        token: tok.clone(),
                                        x: p.x,
                                        w: p.w,
                                        space_before: p.space_before,
                                        src_index: Some(p.token),
                                    });
                                } else {
                                    valid = false;
                                    break;
                                }
                            }
                            if !valid {
                                break;
                            }
                            cached.push(line);
                        }
                        if valid {
                            DBG_LINE_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            lines = cached;
                            hit_cached = true;
                        }
                    }
                }
            }
        }

        let flush = |current: &mut Vec<PlacedToken>, lines: &mut Vec<Vec<PlacedToken>>, x: &mut f32| {
            if !current.is_empty() {
                lines.push(std::mem::take(current));
                *x = 0.0;
            }
        };

        // Element boxes the tokens imply (a `<br>`'s zero-width line box, an
        // inline element's generated icon). Filled while lines are built
        // because those boxes belong to the line the token landed on.
        let mut unions: NodeMap<Rect> = NodeMap::default();
        // Per inline element: rounded ascent + top padding/border, rounded
        // descent + bottom padding/border (see `inline_extent`).
        let mut extents: NodeMap<(f32, f32)> = NodeMap::default();

        if !hit_cached {
        if plain_key.is_some() {
            DBG_LINE_MISSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        for (token_index, token) in tokens.into_iter().enumerate() {
            match &token.kind {
                TokenKind::Newline => {
                    // A `<br>` still has a box: a zero-width inline box on the
                    // line it ends, as tall as that line. Chromium reports one
                    // (0x49px on MDN's homepage) where an element with no box
                    // of its own measured 0x0.
                    if let Some(node) = token.node {
                        // Chromium's `<br>` box is the caret rectangle: zero
                        // wide, as tall as the font (not the line box) and
                        // centred in the line by half-leading.
                        let m = self.fonts.metrics(&token.font);
                        let fh = m.ascent.round() + m.descent.round();
                        let top = line_top + text_extents(&m, line_height).0 - m.ascent.round();
                        let rect = Rect::new(content.x + x, top, 0.0, fh.max(0.0));
                        unions
                            .entry(node)
                            .and_modify(|r| *r = r.union(&rect))
                            .or_insert(rect);
                    }
                    if current.is_empty() {
                        // A break on an empty line still ends a line box:
                        // `x<br><br>y` is three lines. Collapsing them hid
                        // the blank line under Dan Luu's "Patreon posts".
                        line_insets.push(cur_inset);
                        lines.push(Vec::new());
                    } else {
                        flush(&mut current, &mut lines, &mut x);
                    }
                    line_top += line_height;
                    cur_inset = float_insets(&self.active_floats, line_top, line_height, content);
                    pending_space = None;
                }
                TokenKind::Space { width } => {
                    // Collapsing keeps the first space of a run, so
                    // `x </span> <b> y` takes the regular space's width, not
                    // the wider bold one that comes last.
                    if !current.is_empty() && pending_space.is_none() {
                        pending_space = Some(*width);
                    }
                }
                TokenKind::Text { .. } | TokenKind::Atomic { .. } | TokenKind::Box { .. } => {
                    let (mut tw, th) = match &token.kind {
                        TokenKind::Text { .. } => (token.width, token.line_height.max(line_height)),
                        TokenKind::Atomic { .. } => (token.width, token.height),
                        TokenKind::Box { height, .. } => (token.width, *height),
                        _ => unreachable!(),
                    };
                    let space = pending_space.take().unwrap_or(0.0);
                    // `white-space: nowrap`/`pre` never break at soft
                    // opportunities, the line just overflows. MDN's "Web APIs"
                    // tab label wrapped into three lines inside a 20px-taller
                    // button without this guard.
                    let no_wrap = matches!(
                        token.style.white_space,
                        WhiteSpace::Nowrap | WhiteSpace::Pre
                    );
                    let mut avail = (max_w - cur_inset.0 - cur_inset.1).max(0.0);
                    let mut extra_space = space;
                    // A soft wrap opportunity exists where whitespace collapsed
                    // (or anywhere, with `overflow-wrap: anywhere`). An inline
                    // element boundary is not one: `word<span>XXXX</span>` has
                    // to stay on its line and overflow, not wrap before the
                    // span, which every narrow column of text with a link or an
                    // icon was doing.
                    let after_hyphen = current
                        .last()
                        .is_some_and(|p| p.token.kind.is_text() && p.token.text.ends_with('-'));
                    let after_angle = current.last().is_some_and(|p| {
                        p.token.kind.is_text() && p.token.text.ends_with('>')
                    });
                    // An atomic inline (inline-block, inline-flex/grid, a
                    // replaced element, a form control) is a word of its own
                    // for line breaking: Chromium wraps between two adjacent
                    // ones even when no whitespace separates them. Wikipedia's
                    // catlinks list is a run of inline-block <li> with no
                    // spaces, so with no break opportunity the whole list was
                    // one 4,323px line instead of five wrapped rows.
                    let is_atomic = |k: &TokenKind| matches!(k, TokenKind::Atomic { .. });
                    let mut can_break = space > 0.0
                        || after_hyphen
                        || after_angle
                        || token.style.overflow_wrap == OverflowWrap::Anywhere
                        || is_atomic(&token.kind)
                        || current.last().is_some_and(|p| is_atomic(&p.token.kind));
                    // The tokenizer splits a hyphenated word into separate
                    // tokens, so shaping each token loses the kerning across
                    // the hyphen and their widths can add up a pixel wider
                    // than the word's max-content width. A flex item sized to
                    // that width then broke at the hyphen and grew a second
                    // line (Dan Luu's "SWE-Bench" row came out 38px tall
                    // instead of 19). If the two tokens fit when shaped as
                    // the joined word Chromium sees, keep them together.
                    if after_hyphen && can_break && !current.is_empty() {
                        if let (Some(prev), TokenKind::Text { text }) =
                            (current.last(), &token.kind)
                        {
                            if let TokenKind::Text { text: before } = &prev.token.kind {
                                let mut joined = before.clone();
                                joined.push_str(text);
                                let joined_w = self.fonts.measure(&joined, &token.font);
                                if prev.x + joined_w <= avail {
                                    can_break = false;
                                }
                            }
                        }
                    }
                    if !no_wrap && can_break && x + space + tw > avail && !current.is_empty() {
                        flush(&mut current, &mut lines, &mut x);
                        line_top += line_height;
                        cur_inset = float_insets(&self.active_floats, line_top, line_height, content);
                        avail = (max_w - cur_inset.0 - cur_inset.1).max(0.0);
                        // The space that offered the break hangs at the end of
                        // the previous line; browsers do not carry it over, so
                        // the new line does not start with a stray space.
                        extra_space = 0.0;
                    } else if !no_wrap
                        && !can_break
                        && x + space + tw > avail
                        && !current.is_empty()
                    {
                        // This token glues to the preceding one (an NBSP, for
                        // instance). If it does not fit, the whole unbreakable
                        // run has to move to the next line, not overflow the
                        // current one. Move back to the last soft opportunity
                        // instead of dropping the token.
                        if let Some(start) = current
                            .iter()
                            .rposition(|p| p.space_before > 0.0)
                            .filter(|start| *start > 0)
                        {
                            let moved = current.split_off(start);
                            flush(&mut current, &mut lines, &mut x);
                            line_top += line_height;
                            cur_inset = float_insets(&self.active_floats, line_top, line_height, content);
                            avail = (max_w - cur_inset.0 - cur_inset.1).max(0.0);
                            if !moved.is_empty() {
                                line_insets.push(cur_inset);
                            }
                            x = 0.0;
                            for (i, mut p) in moved.into_iter().enumerate() {
                                let gap = if i == 0 { 0.0 } else { p.space_before };
                                p.space_before = gap;
                                p.x = x + gap;
                                x = p.x + p.w;
                                current.push(p);
                            }
                            extra_space = 0.0;
                        }
                    }
                    if !no_wrap && x + space + tw > avail && current.is_empty() && tw > avail {
                        // Break very long words into chunks when allowed.
                        let breakable = token.style.overflow_wrap != OverflowWrap::Normal
                            || token.style.word_break == WordBreak::BreakAll
                            || token.style.word_break == WordBreak::BreakWord;
                        if breakable {
                            let mut chunk = String::new();
                            let mut cw = 0.0;
                            for ch in token.text.chars() {
                                let cwidth = self.fonts.measure(&ch.to_string(), &token.font);
                                if x + cw + cwidth > avail && !chunk.is_empty() {
                                    let mut t = token.clone();
                                    if let TokenKind::Text { text } = &mut t.kind {
                                        *text = std::mem::take(&mut chunk);
                                    }
                                    t.width = cw;
                                    if current.is_empty() {
                                        line_insets.push(cur_inset);
                                    }
                                    current.push(PlacedToken { token: t, x, w: cw, space_before: extra_space, src_index: Some(token_index) });
                                    x += cw;
                                    flush(&mut current, &mut lines, &mut x);
                                    line_top += line_height;
                                    cur_inset = float_insets(&self.active_floats, line_top, line_height, content);
                                    avail = (max_w - cur_inset.0 - cur_inset.1).max(0.0);
                                    cw = 0.0;
                                    extra_space = 0.0;
                                }
                                chunk.push(ch);
                                cw += cwidth;
                            }
                            if !chunk.is_empty() {
                                tw = cw;
                                let mut t = token.clone();
                                if let TokenKind::Text { text } = &mut t.kind {
                                    *text = chunk;
                                }
                                t.width = cw;
                                if current.is_empty() {
                                    line_insets.push(cur_inset);
                                }
                                current.push(PlacedToken { token: t, x: x + extra_space, w: tw, space_before: extra_space, src_index: Some(token_index) });
                                x += extra_space + tw;
                            }
                            continue;
                        }
                    }
                    let tx = x + extra_space;
                    if current.is_empty() {
                        line_insets.push(cur_inset);
                    }
                    current.push(PlacedToken { token, x: tx, w: tw, space_before: extra_space, src_index: Some(token_index) });
                    x = tx + tw;
                    let _ = th;
                }
            }
        }
        flush(&mut current, &mut lines, &mut x);
        }

        // Rule L2 of the bidirectional algorithm: a line is laid out in visual
        // order. A run of one level is reversed when its level is odd, and the
        // runs themselves are reordered, so Arabic starts at the line's right
        // edge while an embedded Latin word keeps its own order.
        for line in lines.iter_mut() {
            reorder_visual(line);
        }
        if let Some(key) = plain_key {
            if !hit_cached && self.line_cache_on {
                let mut plan: Vec<Vec<PlannedToken>> = Vec::with_capacity(lines.len());
                let mut ok = true;
                for line in &lines {
                    let mut planned_line = Vec::with_capacity(line.len());
                    for p in line {
                        match p.src_index {
                            Some(index) => planned_line.push(PlannedToken { token: index, x: p.x, w: p.w, space_before: p.space_before }),
                            None => { ok = false; break; }
                        }
                    }
                    if !ok {
                        break;
                    }
                    plan.push(planned_line);
                }
                if ok {
                    if self.line_cache.len() >= 4096 {
                        self.line_cache.clear();
                    }
                    self.line_cache.insert(key, LinePlan { lines: plan, widths: hit_widths });
                }
            }
        }

        let mut y = start_y;
        let mut boxes: Vec<LayoutBox> = Vec::new();
        let mut total_h = 0.0f32;

        for (line_index, line) in lines.iter().enumerate() {
            let (inset_left, inset_right) = line_insets
                .get(line_index)
                .copied()
                .unwrap_or((0.0, 0.0));
            // The strut (the block's own font and line-height) always
            // participates in the line box, so an inline-block taller than the
            // text still leaves room for the text's descent.
            let strut_font = FontSpec::from_style(parent_style);
            let strut_m = self.fonts.metrics(&strut_font);
            // Half-leading is allowed to be negative: the inline box is always
            // exactly `line-height` tall, and a font whose ascent+descent is
            // taller than that overflows the line instead of growing it. With
            // the negative value clamped away, every line of a 56px/61.6px
            // heading was 78.96px tall and GitHub's two-line h1 measured 158px
            // instead of Chromium's 123px.
            let (mut max_ascent, mut max_descent) = text_extents(&strut_m, line_height);
            // Quirks mode's line height calculation quirk (HTML §quirks): an
            // inline box without text, the block's own root inline box
            // included, counts as `line-height: 0`. So the strut only applies
            // when the line has text directly in the block; a line of images
            // is exactly as tall as the images, and a line whose text sits in
            // a `<font size=2>` is as tall as that text (Paul Graham's essay
            // list: 5px spacer rows and 15px title rows, not 19px each).
            let quirk_no_strut = self.doc.quirks_mode
                && !line.iter().any(|p| {
                    p.token.ancestors.is_empty()
                        && matches!(&p.token.kind, TokenKind::Text { text } if !text.trim().is_empty())
                });
            if quirk_no_strut {
                max_ascent = 0.0;
                max_descent = 0.0;
            }
            let mut box_h = 0.0f32;
            for placed in line {
                let (a, d) = match &placed.token.kind {
                    // A replaced or form-control atomic sits on its bottom
                    // margin edge (CSS 2.1 10.8.1), but an inline-block with
                    // content is aligned on the baseline of its last line box.
                    // Treating those as bottom-aligned made every line that
                    // held one 9px too tall: GitHub's per-word `<span>`s in the
                    // hero h1 turned 61.6px lines into 70.8px ones.
                    // The extent above and below the baseline follows the
                    // same `vertical-align` that `aligned_top` places the box
                    // with. Counting a `middle` logo as sitting on the
                    // baseline made rust-lang.org's 80px header logo line
                    // 96px tall and pushed the page down 16px.
                    TokenKind::Atomic { .. } => {
                        let t = &placed.token;
                        let size = t.font.size;
                        let h = t.height;
                        match t.style.vertical_align {
                            VerticalAlign::Baseline => self.atomic_baseline(t, max_w),
                            VerticalAlign::Middle => {
                                let up = size * 0.25 + h / 2.0;
                                (up, h - up)
                            }
                            VerticalAlign::Sub => (h - size * 0.2, size * 0.2),
                            VerticalAlign::Super => (h + size * 0.35, -size * 0.35),
                            VerticalAlign::Length(v) => (h + v, -v),
                            // Aligned to the line box itself: the line only
                            // has to be tall enough to hold it.
                            _ => {
                                box_h = box_h.max(h);
                                (0.0, 0.0)
                            }
                        }
                    }
                    // A generated block box inside an inline does not sit on
                    // the baseline: it grows the line to its own height and
                    // nothing more. Adding it as an ascent on top of the
                    // strut's descent made MDN's 24px footer icons 30.2px
                    // tall.
                    TokenKind::Box { height, .. } => {
                        box_h = box_h.max(*height);
                        (0.0, 0.0)
                    }
                    TokenKind::Text { .. } => {
                        let m = self.fonts.metrics(&placed.token.font);
                        text_extents(&m, placed.token.line_height)
                    }
                    _ => (0.0, 0.0),
                };
                if std::env::var_os("VEYRA_LINE_DEBUG").is_some() {
                    eprintln!(
                        "VEYRA-TOKEN {:?} node={:?} float={:?} a={a:.2} d={d:.2}",
                        match &placed.token.kind {
                            TokenKind::Text { text } => format!("text {text:?}"),
                            TokenKind::Atomic { .. } => "atomic".into(),
                            TokenKind::Box { .. } => "box".into(),
                            TokenKind::Space { .. } => "space".into(),
                            TokenKind::Newline => "newline".into(),
                        },
                        placed.token.node,
                        placed.token.style.float
                    );
                }
                max_ascent = max_ascent.max(a);
                max_descent = max_descent.max(d);
            }
            let floor = if quirk_no_strut && !line.is_empty() { 0.0 } else { line_height };
            let line_h = (max_ascent + max_descent).max(floor).max(box_h);
            if std::env::var_os("VEYRA_LINE_DEBUG").is_some() {
                eprintln!(
                    "VEYRA-LINE lh={line_height:.3} ascent={:.3} descent={:.3} max_ascent={max_ascent:.3} max_descent={max_descent:.3} box_h={box_h:.3} line_h={line_h:.3}",
                    strut_m.ascent, strut_m.descent
                );
            }
            if line.is_empty() {
                y += line_h;
                total_h += line_h;
                continue;
            }
            let line_w = line.last().map(|p| p.x + p.w).unwrap_or(0.0);
            let free = (max_w - inset_left - inset_right - line_w).max(0.0);
            let align = parent_style.text_align.resolve(parent_style.direction == Direction::Rtl);
            let is_last = std::ptr::eq(line, lines.last().unwrap());
            let mut shift = match align {
                TextAlign::Center | TextAlign::WebkitCenter => free / 2.0,
                TextAlign::Right => free,
                _ => 0.0,
            };
            let justify = align == TextAlign::Justify && !is_last;
            let spaces = line.iter().filter(|p| p.token.kind.is_text()).count();
            let extra_per_space = if justify && spaces > 1 {
                free / (spaces as f32 - 1.0)
            } else {
                0.0
            };
            let baseline = y + max_ascent;
            // `text-indent` applies to the first line box of the block.
            let indent = if line_index == 0 {
                std::mem::take(&mut self.pending_indent)
            } else {
                0.0
            };

            let mut prev_text: Option<(Option<NodeId>, f32)> = None;
            for placed in line {
                let mut px = content.x + inset_left + placed.x + shift + indent;
                if extra_per_space > 0.0 {
                    px += placed.space_before / placed.token.font.size.max(1.0) * 0.0;
                    // Apply justification by pushing following words.
                }
                let rect = Rect::new(px, y, placed.w, line_h);
                match &placed.token.kind {
                    TokenKind::Text { text } => {
                        let deco_lead = match prev_text {
                            Some((node, right))
                                if node.is_some()
                                    && node == placed.token.node
                                    && placed.token.style.text_decoration != TextDecoration::None
                                    && px > right =>
                            {
                                px - right
                            }
                            _ => 0.0,
                        };
                        if self.measuring == 0 {
                            self.push_text(TextFragment {
                                text: text.clone(),
                                rect,
                                baseline,
                                font: placed.token.font.clone(),
                                color: placed.token.style.color,
                                decoration: placed.token.style.text_decoration,
                                decoration_color: placed.token.style.text_decoration_color,
                                node: placed.token.node,
                                owner: placed
                                    .token
                                    .ancestors
                                    .last()
                                    .copied()
                                    .or(Some(parent_node)),
                                opacity: placed.token.style.opacity,
                                is_marker: false,
                                marker_shape: None,
                                rtl: placed.token.level % 2 == 1,
                                deco_lead,
                            });
                            prev_text = Some((placed.token.node, px + placed.w));
                        }
                        for a in &placed.token.ancestors {
                            let (top, bottom) = self.inline_extent(*a, baseline, &mut extents);
                            let r = Rect::new(px, top, placed.w, bottom - top);
                            unions.entry(*a).and_modify(|u| *u = u.union(&r)).or_insert(r);
                        }
                        if extra_per_space > 0.0 {
                            shift += extra_per_space;
                        }
                    }
                    TokenKind::Atomic { node } => {
                        let node = *node;
                        let st = self.style_of(node);
                        let ay = match &placed.token.kind {
                            // `aligned_top` puts an atomic on its bottom edge;
                            // an inline-block with content sits on the baseline
                            // of its own last line box instead, the same ascent
                            // the line-height pass used above.
                            TokenKind::Atomic { .. }
                                if placed.token.style.vertical_align == VerticalAlign::Baseline =>
                            {
                                baseline - self.atomic_baseline(&placed.token, max_w).0
                            }
                            _ => aligned_top(&placed.token, baseline, y, line_h),
                        };
                        let start_texts = self.texts.len();
                        let start_images = self.images_out.len();
                        let margins = self.resolve_margins(&st, max_w);
                        // `placed.w` is the margin-box width: subtract the
                        // side margins before handing layout a border-box
                        // width. `layout_element` adds the margins to x/y itself.
                        let forced_w = (placed.w - margins.left - margins.right).max(0.0);
                        let mut b = self.layout_element(
                            node,
                            None,
                            px,
                            ay,
                            max_w,
                            None,
                            Some(forced_w),
                            None,
                            kind_for(&st, self.doc.tag_name(node)),
                            depth + 1,
                        );
                        // `ay` is the margin-box top; `layout_element` has
                        // already added margin-top to the border box.
                        let dy = ay + margins.top - b.rect.y;
                        if dy.abs() > 0.01 {
                            self.translate_subtree(&mut b, 0.0, dy, start_texts, start_images);
                        }
                        for a in &placed.token.ancestors {
                            unions
                                .entry(*a)
                                .and_modify(|r| *r = r.union(&b.rect))
                                .or_insert(b.rect);
                        }
                        boxes.push(b);
                        if extra_per_space > 0.0 {
                            shift += extra_per_space;
                        }
                    }
                    TokenKind::Box { height, skip_start, skip_end, .. } => {
                        // A generated box of definite size (an `::before` icon)
                        // belongs to its host's rect, and it sits on the line
                        // like an inline-block lying on the baseline.
                        if *height > 0.0 {
                            if let Some(node) = placed.token.node {
                                let rect = Rect::new(px, y, placed.w, *height);
                                unions
                                    .entry(node)
                                    .and_modify(|r| *r = r.union(&rect))
                                    .or_insert(rect);
                            }
                        } else if let Some(node) = placed.token.node {
                            // An inline's start or end padding and border are
                            // part of its border box (and of every enclosing
                            // inline's); its margin is not. MDN's external
                            // links reserve 18px of `padding-right` for their
                            // icon, and Chromium's rect includes it.
                            let x0 = px + skip_start;
                            let w = (placed.w - skip_start - skip_end).max(0.0);
                            if w > 0.0 {
                                let owners: Vec<NodeId> = placed
                                    .token
                                    .ancestors
                                    .iter()
                                    .copied()
                                    .chain(std::iter::once(node))
                                    .collect();
                                for a in owners {
                                    let (top, bottom) = self.inline_extent(a, baseline, &mut extents);
                                    let r = Rect::new(x0, top, w, bottom - top);
                                    unions.entry(a).and_modify(|u| *u = u.union(&r)).or_insert(r);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                let _ = px;
            }
            y += line_h;
            total_h += line_h;
        }

        // Ancestors before descendants, then document order: a HashMap's
        // order changed from one layout to the next, so a link's background
        // sometimes painted over the bold text inside it.
        let mut unions: Vec<(NodeId, Rect)> = unions.into_iter().collect();
        unions.sort_by_key(|(node, _)| {
            let mut depth = 0usize;
            let mut cur = self.doc.parent(*node);
            while let Some(p) = cur {
                depth += 1;
                cur = self.doc.parent(p);
            }
            (depth, node.0)
        });
        for (node, rect) in unions {
            let st = self.style_of(node);
            boxes.push(LayoutBox {
                node: Some(node),
                pseudo: None,
                tag: self.doc.tag_name(node).to_string(),
                style: st.clone(),
                kind: LayoutKind::Inline,
                rect,
                content: rect,
                border: Edges::ZERO,
                padding: Edges::ZERO,
                margin: Edges::ZERO,
                children: Vec::new(),
                clip: false,
                collapsed_edges: Vec::new(),
                paint_border: true,
                form: None,
                image: None,
                svg: None,
                scroll_size: rect.size(),
                paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                collapsed_top: 0.0,
                collapsed_bottom: 0.0,
                abs_cb: None,
                grid_tracks: None,
            });
        }
        (boxes, total_h.max(0.0))
    }

    fn push_pseudo_token(
        &mut self,
        style: &Rc<ComputedStyle>,
        owner: Option<NodeId>,
        out: &mut Vec<InlineToken>,
    ) {
        // A generated string renders as one run (`"a" "b"` is `ab`) and
        // `open-quote` renders a quotation mark; `url()` and `counter()` admit
        // no text token of their own.
        if let Some(text) = style.content.as_deref().and_then(veyra_css::style::content_text) {
            if text.is_empty() {
                // `content: ""` with a definite size is how an icon is drawn
                // (MDN's footer social links are inline `<a>`s whose whole box
                // is `::before { content: ""; display: block; width: 24px;
                // height: 24px }`). Chromium measures the anchor as that box;
                // with no token of its own the anchor had no line box and
                // measured 0x0.
                if let Some(node) = owner {
                    let w = style.width.resolve(0.0).unwrap_or(0.0);
                    let h = style.height.resolve(0.0).unwrap_or(0.0);
                    if w > 0.0 && h > 0.0 {
                        out.push(InlineToken {
                            kind: TokenKind::Box { width: w, height: h, skip_start: 0.0, skip_end: 0.0 },
                            text: String::new(),
                            width: w,
                            font: FontSpec::from_style(style),
                            line_height: self.line_height(&style),
                            height: h,
                            style: style.clone(),
                            node: Some(node),
                            ancestors: Vec::new(),
                            level: crate::bidi::base_level(style.direction),
                        });
                    }
                }
                return;
            }
            let font = FontSpec::from_style(style);
            let text = self.fonts.shape(&text, &font);
            let width = self.fonts.measure(&text, &font);
            let level = crate::bidi::level_of_text(&text, crate::bidi::base_level(style.direction));
            out.push(InlineToken {
                kind: TokenKind::Text { text: text.clone() },
                text,
                width,
                font,
                line_height: self.line_height(&style),
                height: self.line_height(&style),
                style: style.clone(),
                node: None,
                ancestors: Vec::new(),
                level,
            });
        }
    }

    fn style_rc_from(&self, style: &ComputedStyle) -> Rc<ComputedStyle> {
        Rc::new(style.clone())
    }

    fn collect_inline(
        &mut self,
        node: NodeId,
        ancestors: &mut Vec<NodeId>,
        context_style: &Rc<ComputedStyle>,
        out: &mut Vec<InlineToken>,
    ) {
        match self.doc.node(node).map(|n| n.node_type.clone()) {
            Some(NodeType::Text(text)) => {
                self.tokenize_text(&text, context_style, Some(node), ancestors, out);
            }
            Some(NodeType::Element(_)) => {
                let style = self.style_of(node);
                if style.display == Display::None {
                    return;
                }
                let tag = self.doc.tag_name(node).to_string();
                if let Some(before) = self.styles.pseudo_style_rc(node, PseudoElement::Before) {
                    if before.content.is_some()
                && before.display != Display::None
                && !before.position.is_out_of_flow()
            {
                        self.push_pseudo_token(&before, Some(node), out);
                    }
                }
                if tag == "br" {
                    out.push(InlineToken {
                        kind: TokenKind::Newline,
                        text: String::new(),
                        width: 0.0,
                        font: FontSpec::from_style(&style),
                        line_height: self.line_height(&style),
                        height: 0.0,
                        style: style.clone(),
                        node: Some(node),
                        ancestors: ancestors.clone(),
                        level: crate::bidi::base_level(style.direction),
                    });
                } else if matches!(tag.as_str(), "img" | "svg" | "video" | "canvas" | "iframe" | "input" | "select" | "textarea" | "button")
                    || style.display == Display::InlineBlock
                    || style.display == Display::InlineFlex
                    || style.display == Display::InlineGrid
                {
                    let cb_w = self.inline_cb_w.unwrap_or_else(|| self.containing_block().w);
                    let (w, h) = self.measure_atomic(node, &style, cb_w);
                    // Vertical and horizontal margins of an inline-block are
                    // part of the line box: Dawn's pill labels are 36px tall
                    // with 7px top and 2px bottom margins, so each row is 45px.
                    // Leaving them out stacked the three rows 36px apart.
                    let margins = self.resolve_margins(&style, cb_w);
                    out.push(InlineToken {
                        kind: TokenKind::Atomic { node },
                        text: String::new(),
                        width: w + margins.left + margins.right,
                        font: FontSpec::from_style(&style),
                        line_height: self.line_height(&style),
                        height: h + margins.top + margins.bottom,
                        style: style.clone(),
                        node: Some(node),
                        ancestors: ancestors.clone(),
                        level: crate::bidi::base_level(style.direction),
                    });
                } else if style.display.is_inline_level() {
                    // Padding, borders and margins of inline boxes widen the
                    // line: they take space even though the box is not atomic.
                    let pad = style.padding.to_edges(0.0);
                    let border = style.border_edges_width();
                    let m = self.resolve_margins(&style, 0.0);
                    let lead = m.left + border.left + pad.left;
                    let trail = pad.right + border.right + m.right;
                    if lead > 0.0 {
                        push_box_token(&style, self.line_height(&style), lead, m.left.max(0.0).min(lead), 0.0, node, ancestors, out);
                    }
                    ancestors.push(node);
                    let child_style = style.clone();
                    for child in layout_children(self.doc, node) {
                        self.collect_inline(child, ancestors, &child_style, out);
                    }
                    ancestors.pop();
                    if trail > 0.0 {
                        push_box_token(&style, self.line_height(&style), trail, 0.0, m.right.max(0.0).min(trail), node, ancestors, out);
                    }
                } else {
                    let (w, h) = self.measure_atomic(node, &style, self.containing_block().w);
                    out.push(InlineToken {
                        kind: TokenKind::Atomic { node },
                        text: String::new(),
                        width: w,
                        font: FontSpec::from_style(&style),
                        line_height: self.line_height(&style),
                        height: h,
                        style: style.clone(),
                        node: Some(node),
                        ancestors: ancestors.clone(),
                        level: crate::bidi::base_level(style.direction),
                    });
                }
                if let Some(after) = self.styles.pseudo_style_rc(node, PseudoElement::After) {
                    if after.content.is_some()
                && after.display != Display::None
                && !after.position.is_out_of_flow()
            {
                        self.push_pseudo_token(&after, Some(node), out);
                    }
                }
            }
            _ => {}
        }
    }

    fn tokenize_text(
        &mut self,
        text: &str,
        style: &Rc<ComputedStyle>,
        node: Option<NodeId>,
        ancestors: &[NodeId],
        out: &mut Vec<InlineToken>,
    ) {
        let transformed = apply_text_transform(text, style.text_transform);
        let font = FontSpec::from_style(style);
        let ws = style.white_space;
        // Paragraph level from the block's own `direction`, as CSS defines it.
        let base = crate::bidi::base_level(style.direction);
        // A hyphenated word is split into one token per hyphen chunk so the
        // line can break after each hyphen, but a browser shapes the whole
        // word: kerning across the hyphen and rounding happen once. Each chunk
        // therefore gets the width the whole word gains from it, so the
        // chunks add up to exactly the word's max-content width. Measured on
        // their own they came out a pixel wider, and a flex item sized to the
        // word's width wrapped (Dan Luu's "Senior SWE-Bench" row was 38px
        // tall instead of 19).
        let mut hy_prefix = String::new();
        let mut hy_width = 0.0f32;
        let mut push_text = |s: &str, out: &mut Vec<InlineToken>, word_ends: bool| {
            if s.is_empty() {
                return;
            }
            // A browser shapes a run before measuring it: Arabic letters take
            // their joined forms, which are narrower than the isolated ones and
            // decide where the line wraps.
            let text = self.fonts.shape(s, &font);
            let w = if hy_prefix.is_empty() && word_ends {
                self.fonts.measure(&text, &font)
            } else {
                hy_prefix.push_str(s);
                let whole = self.fonts.shape(&hy_prefix, &font);
                let w = (self.fonts.measure(&whole, &font) - hy_width).max(0.0);
                hy_width += w;
                if word_ends {
                    hy_prefix.clear();
                    hy_width = 0.0;
                }
                w
            };
            let level = crate::bidi::level_of_text(&text, base);
            out.push(InlineToken {
                kind: TokenKind::Text { text: text.clone() },
                text,
                width: w,
                font: font.clone(),
                line_height: self.line_height(&style),
                height: self.line_height(&style),
                style: style.clone(),
                node,
                ancestors: ancestors.to_vec(),
                level,
            });
        };
        let push_space = |out: &mut Vec<InlineToken>| {
            let w = self.fonts.measure(" ", &font) + style.word_spacing;
            out.push(InlineToken {
                kind: TokenKind::Space { width: w },
                text: " ".into(),
                width: w,
                font: font.clone(),
                line_height: self.line_height(&style),
                height: self.line_height(&style),
                style: style.clone(),
                node,
                ancestors: ancestors.to_vec(),
                level: base,
            });
        };
        let whitespace = '\u{20}' as u32;

        if ws == WhiteSpace::Pre || ws == WhiteSpace::PreWrap || ws == WhiteSpace::BreakSpaces {
            let mut buf = String::new();
            for ch in transformed.chars() {
                if ch == '\n' {
                    push_text(&buf, out, true);
                    buf.clear();
                    out.push(InlineToken {
                        kind: TokenKind::Newline,
                        text: String::new(),
                        width: 0.0,
                        font: font.clone(),
                        line_height: self.line_height(&style),
                        height: 0.0,
                        style: style.clone(),
                        node,
                        ancestors: ancestors.to_vec(),
                        level: base,
                    });
                } else if ch == '\t' {
                    buf.push_str("    ");
                } else {
                    buf.push(ch);
                }
            }
            push_text(&buf, out, true);
            return;
        }

        let mut word = String::new();
        // Start as if the previous character was not whitespace so a leading
        // space in this text node still separates it from the previous inline
        // node. The line layout ignores a pending space at the start of a line.
        let mut prev_space = false;
        let mut chars = transformed.chars().peekable();
        while let Some(ch) = chars.next() {
            let is_ws = ch as u32 == whitespace || ch == '\t' || ch == '\r';
            if ch == '\n' {
                if ws.preserves_newlines() {
                    push_text(&word, out, true);
                    word.clear();
                    out.push(InlineToken {
                        kind: TokenKind::Newline,
                        text: String::new(),
                        width: 0.0,
                        font: font.clone(),
                        line_height: self.line_height(&style),
                        height: 0.0,
                        style: style.clone(),
                        node,
                        ancestors: ancestors.to_vec(),
                        level: base,
                    });
                    prev_space = true;
                } else if !prev_space {
                    push_text(&word, out, true);
                    word.clear();
                    push_space(out);
                    prev_space = true;
                }
                continue;
            }
            if is_ws {
                if !prev_space {
                    push_text(&word, out, true);
                    word.clear();
                    push_space(out);
                    prev_space = true;
                }
            } else {
                word.push(ch);
                // A hyphen offers a line break after it. Keep the hyphen on
                // the preceding chunk so that chunk's measured width includes
                // it; the line breaker treats a following text token as a
                // soft opportunity (see `can_break`).
                let next_is_space = chars
                    .peek()
                    .is_none_or(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{000C}'));
                // Chromium breaks after `>` in displayed markup
                // (`<em><strong>very</strong>` wraps inside a 245px table
                // column), but not after `<`; keeping the bracket on the
                // preceding chunk gives a break opportunity without changing
                // measured widths.
                if matches!(ch, '-' | '>') && !next_is_space {
                    push_text(&word, out, false);
                    word.clear();
                }
                prev_space = false;
            }
        }
        push_text(&word, out, true);
    }

    fn measure_atomic(&mut self, node: NodeId, style: &ComputedStyle, cb_width: f32) -> (f32, f32) {
        self.measure_atomic_in(node, style, cb_width, None)
    }

    /// `forced_avail`, when given, is the border-box width the box will really
    /// get from its parent (a stretched flex item), instead of a
    /// shrink-to-fit width. Measuring the height of such a box at its
    /// shrink-to-fit width made GitHub's footer grid 460px tall inside a 685px
    /// grid: the column-flex item was probed at the 148px max-content width of
    /// its widest link.
    /// `measure_atomic_in_uncached`, memoised for the layout pass. Nested
    /// flex and grid containers measure their items, and those items measure
    /// theirs, at every level; without the cache that work grows
    /// exponentially with nesting depth (cloudflare.com spent two minutes in
    /// layout).
    fn measure_atomic_in(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        cb_width: f32,
        forced_avail: Option<f32>,
    ) -> (f32, f32) {
        let own = std::ptr::eq(style, &*self.style_of(node));
        let key = (node, cb_width.to_bits(), forced_avail.map(|v| v.to_bits()));
        if own {
            if let Some(v) = self.atomic_cache.get(&key) {
                return *v;
            }
        }
        let v = self.measure_atomic_in_uncached(node, style, cb_width, forced_avail);
        if own {
            self.atomic_cache.insert(key, v);
        }
        v
    }

    fn measure_atomic_in_uncached(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        cb_width: f32,
        forced_avail: Option<f32>,
    ) -> (f32, f32) {
        let tag = self.doc.tag_name(node).to_string();
        if is_replaced_tag(&tag) {
            // Percentages resolve against the containing block, not the
            // viewport (`<svg style="width:50%">` in a 500px column is 250px).
            // The token is a border box: an iframe's 300x150 content plus its
            // 2px UA border is 304x154, not 300x150.
            let (iw, ih) = self.replaced_size(node, style, &tag, cb_width, None);
            let pad = style.padding.to_edges(cb_width);
            let border = style.border_edges_width();
            let border_box = style.box_sizing == BoxSizing::BorderBox;
            let w_declared = style.width.resolve(cb_width).is_some();
            let h_declared = style.height.resolve(cb_width).is_some();
            let w = if border_box && w_declared {
                iw
            } else {
                iw + pad.horizontal() + border.horizontal()
            };
            let h = if border_box && h_declared {
                ih
            } else {
                ih + pad.vertical() + border.vertical()
            };
            return (w, h);
        }
        if is_form_control(&tag) && tag != "button" {
            // Returns the border box. A specified size is converted from the
            // control's box-sizing (text fields are content-box); an auto
            // size is the control's content size plus padding and border.
            let form = self.form_info(node, style, &tag);
            let pad = style.padding.to_edges(cb_width);
            let border = style.border_edges_width();
            let (eh, ev) = (pad.horizontal() + border.horizontal(), pad.vertical() + border.vertical());
            let border_box = style.box_sizing == BoxSizing::BorderBox;
            let width = match style.width.resolve(cb_width) {
                Some(w) => if border_box { w } else { w + eh },
                None => match form.kind {
                    FormControlKind::Button | FormControlKind::Submit => {
                        let default = match self.doc.attr(node, "type").map(|t| t.to_ascii_lowercase()) {
                            Some(t) if t == "reset" => "Reset",
                            Some(t) if t == "button" => "",
                            _ => "Submit",
                        };
                        let label = if form.value.is_empty() { default.to_string() } else { form.value.clone() };
                        self.fonts.measure(&label, &FontSpec::from_style(style)) + eh
                    }
                    FormControlKind::Checkbox | FormControlKind::Radio => 13.0,
                    // As wide as its widest option, plus the arrow.
                    FormControlKind::Select => {
                        let spec = FontSpec::from_style(style);
                        let widest = form.options.iter().map(|o| self.fonts.measure(o, &spec)).fold(0.0, f32::max);
                        // `appearance: none` drops the arrow and the room
                        // Chromium's menulist keeps for it.
                        let arrow = if style.appearance_none { 0.0 } else { 20.0 };
                        widest + arrow + eh
                    }
                    FormControlKind::Listbox => {
                        let spec = FontSpec::from_style(style);
                        let widest = form.options.iter().map(|o| self.fonts.measure(o, &spec)).fold(0.0, f32::max);
                        widest + 4.0 + eh
                    }
                    // Chromium's fixed-size pickers at the default 13.33px.
                    FormControlKind::Date | FormControlKind::Time => {
                        let spec = FontSpec::from_style(style);
                        let sample = if form.kind == FormControlKind::Date { "mm/dd/yyyy" } else { "--:-- --" };
                        self.fonts.measure(sample, &spec) + 36.3 + eh
                    }
                    FormControlKind::Color => 44.0 + eh,
                    FormControlKind::File => 272.0 * style.font_size / 13.333 + eh,
                    // `cols=20`: Chromium's default textarea content width.
                    FormControlKind::Textarea => 176.0 + eh,
                    // Text fields size to their `size` attribute in average
                    // characters (20 when absent). Chromium's default is 171px
                    // at 13.33px; a fixed 171 ignored `size=14` and made
                    // Debian's search field 50px wider than Chromium's.
                    _ => {
                        let size = self
                            .doc
                            .attr(node, "size")
                            .and_then(|v| v.trim().parse::<u32>().ok())
                            .filter(|v| *v > 0)
                            .unwrap_or(20);
                        let spec = FontSpec::from_style(style);
                        // Chromium: the rounded average character width per
                        // character, plus the rounded maximum character
                        // width minus one average (46px at `size=1`, +7px
                        // per character in 13.33px DejaVu Sans).
                        match self.fonts.char_widths(&spec) {
                            Some((avg, max)) => {
                                let (avg, max) = (avg.round(), max.round());
                                avg * size as f32 + (max - avg).max(0.0) + eh
                            }
                            None => self.fonts.measure("0", &spec) * size as f32 + eh,
                        }
                    }
                },
            };
            let height = match style.height.resolve(100.0) {
                Some(h) => if border_box { h } else { h + ev },
                None => self.control_height(&form, style, width) + ev,
            };
            let width = self.clamp_width(style, width, cb_width);
            return (width, height);
        }
        // inline-block: measure by laying out with suppressed side effects.
        // `avail` is a border-box width (shrink-to-fit already includes this
        // box's padding), while `layout_element` falls back to a content width
        // for `box-sizing: content-box`; handing it the border width added the
        // padding twice.
        // `cb_width` is the width this box can actually use: the line width for
        // an inline atomic, or the flex container's content width for a flex
        // item. Reading the ambient containing block instead measured nested
        // items against the page width (a `width: 100%` panel with
        // `aspect-ratio: 16/15` came out 1200px tall instead of 384).
        // `Length::resolve` and `intrinsic_content_width` give a content-box
        // width for `box-sizing: content-box`; `layout_element` wants a border
        // box. Mixing the two made `display:inline-block;width:100px;
        // padding:10px` measure 100px instead of 122px.
        let pad_h = style.padding.to_edges(cb_width).horizontal()
            + style.border_edges_width().horizontal();
        let to_border = |w: f32| if style.box_sizing == BoxSizing::BorderBox { w } else { w + pad_h };
        let avail = forced_avail
            .or_else(|| style.width.resolve(cb_width).map(to_border))
            .or_else(|| self.intrinsic_content_width(node, style, cb_width).map(to_border))
            .unwrap_or_else(|| self.shrink_to_fit(node, style, cb_width));
        let forced_w = avail.max(0.0);
        self.measuring += 1;
        let b = self.layout_element(
            node,
            None,
            0.0,
            0.0,
                        cb_width,
            None,
            Some(forced_w),
            None,
            kind_for(style, &tag),
            0,
        );
        self.measuring -= 1;
        if matches!(style.display, Display::InlineFlex | Display::InlineGrid) {
            if let Some(v) = self.first_item_baseline(&b) {
                self.flex_baselines.insert(node, v);
            }
        }
        (b.rect.w.max(avail).min(cb_width.max(avail)), b.rect.h)
    }

    /// A flex or grid container's first baseline comes from its first in-flow
    /// item. An item with no text has no baseline, so one is synthesized
    /// from its bottom border edge: IANA's status labels (`inline-flex`,
    /// a centred 16px icon first) sit on the icon's bottom, which made each
    /// of its 1,600 table rows 2px taller in Chromium than in Veyra.
    fn first_item_baseline(&self, b: &LayoutBox) -> Option<f32> {
        let item = b.children.iter().find(|c| !c.style.position.is_out_of_flow())?;
        let has_text = match item.node {
            Some(n) if item.tag == "#text" => self.doc.node(n).is_some_and(|d| matches!(&d.node_type, NodeType::Text(t) if !t.trim().is_empty())),
            Some(n) => self.subtree_has_baseline(n, 0),
            None => true,
        };
        let top = item.rect.y - b.rect.y;
        if !has_text {
            return Some(top + item.rect.h);
        }
        let m = self.fonts.metrics(&FontSpec::from_style(&item.style));
        let edges = item.border.top + item.padding.top;
        Some(top + edges + text_extents(&m, self.line_height(&item.style)).0)
    }

    fn subtree_has_baseline(&self, node: NodeId, depth: u32) -> bool {
        if depth > 32 {
            return true;
        }
        let tag = self.doc.tag_name(node);
        if matches!(tag, "input" | "select" | "textarea" | "button") {
            return true;
        }
        if is_replaced_tag(tag) {
            return false;
        }
        layout_children(self.doc, node).any(|c| match self.doc.node(c).map(|n| &n.node_type) {
            Some(NodeType::Text(t)) => !t.trim().is_empty(),
            Some(NodeType::Element(_)) => {
                let st = self.style_of(c);
                st.display.generates_box() && !st.position.is_out_of_flow() && self.subtree_has_baseline(c, depth + 1)
            }
            _ => false,
        })
    }

    /// Whether `node` (an inline box) has a block-level child in normal flow.
    /// Browsers split the inline around such a child; Veyra treats the inline
    /// as a block container so the child still spans the enclosing width.
    fn inline_holds_block(&self, node: NodeId) -> bool {
        layout_children(self.doc, node).any(|child| {
            let cs = self.style_of(child);
            cs.display.generates_box()
                && cs.display.is_block_level()
                && !cs.position.is_out_of_flow()
                && cs.float == Float::None
        })
    }

    /// The used content width of a box whose `width` is `max-content`,
    /// `min-content` or `fit-content`, in the same convention as
    /// `Length::resolve` (border-box width for `border-box` boxes).
    fn intrinsic_content_width(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        available: f32,
    ) -> Option<f32> {
        if !style.width.is_intrinsic() {
            return None;
        }
        let extra = style.padding.to_edges(0.0).horizontal()
            + style.border_edges_width().horizontal();
        let border_w = match style.width {
            Length::MaxContent => self.max_content_width(node, style, 0),
            Length::MinContent => self.min_content_width(node, style, 0),
            _ => {
                let maxc = self.max_content_width(node, style, 0);
                let minc = self.min_content_width(node, style, 0);
                maxc.min(available.max(minc)).max(minc)
            }
        };
        Some(if style.box_sizing == BoxSizing::BorderBox {
            border_w.max(0.0)
        } else {
            (border_w - extra).max(0.0)
        })
    }

    fn shrink_to_fit(&mut self, node: NodeId, style: &ComputedStyle, available: f32) -> f32 {
        let maxc = self.max_content_width(node, style, 0);
        let minc = self.min_content_width(node, style, 0);
        maxc.min(available.max(minc)).max(minc.min(available))
    }

    /// Max-content width, memoised per layout pass (see `measure_atomic_in`).
    fn max_content_width(&mut self, node: NodeId, style: &ComputedStyle, depth: u32) -> f32 {
        let own = depth < 24 && std::ptr::eq(style, &*self.style_of(node));
        if own {
            if let Some(v) = self.max_content_cache.get(&node) {
                return *v;
            }
        }
        let v = self.max_content_width_uncached(node, style, depth);
        if own {
            self.max_content_cache.insert(node, v);
        }
        v
    }

    fn max_content_width_uncached(&mut self, node: NodeId, style: &ComputedStyle, depth: u32) -> f32 {
        if depth > 30 {
            return 0.0;
        }
        let extra = style.padding.to_edges(0.0).horizontal() + style.border_edges_width().horizontal();
        // Percentages are indefinite during intrinsic sizing; resolving them
        // against a zero basis made `width:100%` children measure as zero and
        // collapsed their flex/grid ancestors (Discord's hero column).
        let definite = match style.width {
            Length::Px(w) => Some(w),
            Length::Calc { px, pct } if pct == 0.0 => Some(px),
            Length::Clamped { pct: 0.0, .. } => style.width.resolve(0.0),
            _ => None,
        };
        if let Some(w) = definite {
            return if style.box_sizing == BoxSizing::BorderBox {
                w
            } else {
                w + extra
            };
        }
        // A `display: table` wrapper around a replaced element (MediaWiki
        // thumbnails are `<figure>` tables) is as wide as its image; captions
        // wrap inside that width instead of widening the table.
        if style.display == Display::Table {
            let img_w = self.max_replaced_width(node, 0);
            if img_w > 0.0 {
                return img_w + extra;
            }
        }
        let tag = self.doc.tag_name(node);
        if is_replaced_tag(tag) {
            // A percentage-sized inline SVG contributes nothing to a
            // max-content width, as in Chromium.
            let probe = if tag == "svg" { 0.0 } else { 1000.0 };
            let (w, _) = self.replaced_size(node, style, tag, probe, None);
            return w + extra;
        }
        // A flex container's max-content width is the sum of its items along
        // the main axis, not the widest child. Taking the maximum collapsed
        // the whole box to its widest tab (MediaWiki's `#left-navigation ul`
        // measured 72px instead of 132px, overlapping the tabs).
        if matches!(style.display, Display::Flex | Display::InlineFlex) {
            let row = style.flex_direction.is_row();
            let mut total = 0.0f32;
            let mut widest = 0.0f32;
            let mut count = 0usize;
            for child in layout_children(self.doc, node) {
                // Bare text in a flex container is an anonymous item, so it
                // contributes its own width; skipping non-elements measured a
                // text+icon row as wide as the icon alone (GitHub's nav items
                // came out 20px narrow and wrapped the last one onto a second
                // line).
                if !self.doc.is_element(child) {
                    if let Some(NodeType::Text(t)) = self.doc.node(child).map(|n| n.node_type.clone()) {
                        if t.trim().is_empty() {
                            continue;
                        }
                        // A bare text run in a flex container becomes one
                        // anonymous item: the whitespace around it is not
                        // rendered, so it does not widen the item.
                        let w = self.max_content_text_width(
                            t.trim(),
                            &FontSpec::from_style(style),
                            style.text_transform,
                            style.word_spacing,
                        );
                        if row {
                            total += w;
                        } else {
                            widest = widest.max(w);
                        }
                        count += 1;
                    }
                    continue;
                }
                let cs = self.style_of(child);
                if cs.display == Display::None || cs.position.is_out_of_flow() {
                    continue;
                }
                let m = self.resolve_margins(&cs, 0.0);
                // A definite flex-basis wins over the item's content width.
                let w = match cs.flex_basis.resolve(0.0) {
                    Some(basis) => {
                        basis
                            + if cs.box_sizing == BoxSizing::BorderBox {
                                0.0
                            } else {
                                cs.padding.to_edges(0.0).horizontal()
                                    + cs.border_edges_width().horizontal()
                            }
                    }
                    None => self.max_content_width(child, &cs, depth + 1),
                };
                if row {
                    total += w + m.horizontal();
                } else {
                    widest = widest.max(w + m.horizontal());
                }
                count += 1;
            }
            // Generated `::before`/`::after` boxes are flex items too.
            for p in [PseudoElement::Before, PseudoElement::After] {
                if !self.pseudo_generates_box(node, p) {
                    continue;
                }
                let Some(ps) = self.styles.pseudo_style_rc(node, p) else {
                    continue;
                };
                let m = self.resolve_margins(&ps, 0.0);
                let w = self.pseudo_outer_width(&ps, 0.0) + m.horizontal();
                if row {
                    total += w;
                } else {
                    widest = widest.max(w);
                }
                count += 1;
            }
            let gap = if row {
                style.column_gap.resolve(0.0)
            } else {
                style.row_gap.resolve(0.0)
            }
            .unwrap_or(0.0);
            let inner = if row {
                total + gap * count.saturating_sub(1) as f32
            } else {
                widest
            };
            return self.clamp_intrinsic(style, inner + extra);
        }
        // A grid container's max-content width is the sum of its columns, not
        // the width of its widest item. Taking the maximum measured GitHub's
        // four-column footer grid at the 148px of its longest link.
        if matches!(style.display, Display::Grid | Display::InlineGrid) {
            // Fixed repeats are already expanded by the parser. An
            // `auto-fill`/`auto-fit` track has an indefinite repetition count
            // during intrinsic sizing, which is one repetition of its inner
            // track list.
            let mut col_tracks: Vec<GridTrack> = Vec::new();
            for t in &style.grid_columns {
                match t {
                    GridTrack::AutoRepeat { tracks, .. } => {
                        col_tracks.extend(tracks.iter().cloned());
                    }
                    other => col_tracks.push(other.clone()),
                }
            }
            if col_tracks.is_empty() {
                col_tracks.push(GridTrack::Auto);
            }
            let mut ncols = col_tracks.len().max(1);
            let mut cols = vec![0.0f32; ncols];
            for (i, t) in col_tracks.iter().enumerate() {
                cols[i] = t.fixed_min(0.0);
            }
            let mut spans: Vec<(usize, usize, f32)> = Vec::new();
            // `grid-auto-flow: column` fills a row before moving to the next
            // column, so with no explicit columns every item opens its own and
            // the container's max-content is the sum of all of them.
            let flow_column = matches!(
                style.grid_auto_flow,
                GridAutoFlow::Column | GridAutoFlow::ColumnDense
            );
            let track_limit = |col_tracks: &Vec<GridTrack>, i: usize| -> f32 {
                match col_tracks.get(i) {
                    Some(GridTrack::Px(v)) => *v,
                    Some(GridTrack::MinMax(min, max)) if max.is_finite() => max.max(*min),
                    Some(GridTrack::MinMaxPct { min_px, max_px, max_pct, .. })
                        if *max_pct == 0.0 =>
                    {
                        max_px.max(*min_px)
                    }
                    _ => f32::INFINITY,
                }
            };
            let mut auto_pos = 0usize;
            for child in layout_children(self.doc, node) {
                let Some(NodeType::Text(t)) = self.doc.node(child).map(|n| n.node_type.clone())
                else {
                    if !self.doc.is_element(child) {
                        continue;
                    }
                    let cs = self.style_of(child);
                    if cs.display == Display::None || cs.position.is_out_of_flow() {
                        continue;
                    }
                    let m = self.resolve_margins(&cs, 0.0);
                    let wants_min = matches!(
                        &cs.grid_column_start,
                        GridPlacement::Line(l) if col_tracks
                            .get(((*l).max(1) as usize - 1).min(4095))
                            .and_then(|t| t.max_keyword())
                            == Some(TrackKeyword::MinContent)
                    );
                    let w = if wants_min {
                        self.min_content_width(child, &cs, depth + 1)
                    } else {
                        self.max_content_width(child, &cs, depth + 1)
                    } + m.horizontal();
                    let start = match &cs.grid_column_start {
                        GridPlacement::Line(l) => ((*l).max(1) as usize - 1).min(4095),
                        _ => {
                            let c = if flow_column { auto_pos } else { auto_pos % ncols };
                            auto_pos += 1;
                            c
                        }
                    };
                    let mut span = match cs.grid_column_start {
                        GridPlacement::Span(n) => n as usize,
                        _ => 1,
                    };
                    if let GridPlacement::Span(n) = &cs.grid_column_end {
                        span = span.max(*n as usize);
                    }
                    if let Some(e) = column_line(
                        &cs.grid_column_end,
                        &style.grid_column_lines,
                        ncols + 1,
                        LineKind::End,
                    ) {
                        if e > start {
                            span = span.max(e - start);
                        }
                    }
                    let span = span.max(1);
                    let end = start + span;
                    if end > cols.len() {
                        cols.resize(end, 0.0);
                        ncols = end;
                    }
                    if span == 1 {
                        let limit = track_limit(&col_tracks, start);
                        if cols[start].is_finite() {
                            cols[start] = cols[start].max(w.min(limit));
                        }
                    } else {
                        spans.push((start, span, w));
                    }
                    continue;
                };
                if t.trim().is_empty() {
                    continue;
                }
                let w = self.max_content_text_width(
                    t.trim(),
                    &FontSpec::from_style(style),
                    style.text_transform,
                    style.word_spacing,
                );
                let c = if flow_column { auto_pos } else { auto_pos % ncols };
                auto_pos += 1;
                if c >= cols.len() {
                    cols.resize(c + 1, 0.0);
                    ncols = c + 1;
                }
                let limit = track_limit(&col_tracks, c);
                if limit > 0.0 {
                    cols[c] = cols[c].max(w.min(limit));
                } else if limit.is_infinite() {
                    cols[c] = cols[c].max(w);
                }
            }
            let gap = style.column_gap.resolve(0.0).unwrap_or(0.0);
            let limits: Vec<f32> = (0..cols.len())
                .map(|i| match col_tracks.get(i) {
                    Some(t) if !t.receives_span() => cols[i],
                    Some(GridTrack::MinContent) => cols[i],
                    _ => f32::INFINITY,
                })
                .collect();
            distribute_intrinsic_spans(&mut cols, &limits, &mut spans, gap);
            // In max-content sizing flexible tracks use the largest
            // max-content contribution per flex factor as the flex fraction,
            // so `minmax(100px, 2fr) 1fr` around 200px and 100px items gives
            // 200px and 100px tracks, not equal halves.
            let mut fr_size = 0.0f32;
            for i in 0..ncols {
                if let Some(f) = col_tracks.get(i).and_then(|t| t.flex_factor()) {
                    if f > 0.0 {
                        fr_size = fr_size.max(cols[i] / f);
                    }
                }
            }
            let mut widths = vec![0.0f32; cols.len()];
            for i in 0..cols.len() {
                let track = col_tracks.get(i);
                widths[i] = match track {
                    Some(GridTrack::Px(v)) => *v,
                    Some(GridTrack::MinMax(min, max)) if max.is_finite() => {
                        (*max).max(*min)
                    }
                    Some(GridTrack::MinMaxFlex { min_px, flex, .. }) => {
                        (fr_size * *flex).max(*min_px)
                    }
                    Some(GridTrack::MinMaxIntrinsic { .. }) => {
                        cols[i].max(track.map_or(0.0, |t| t.fixed_min(0.0)))
                    }
                    Some(GridTrack::MinMaxPct { min_px, max_px, max_pct, .. }) => {
                        let base = cols[i].max(*min_px);
                        if *max_pct == 0.0 {
                            base.max((*max_px).max(*min_px))
                        } else {
                            base
                        }
                    }
                    Some(GridTrack::Fr(f)) => fr_size * *f,
                    Some(GridTrack::MinMax(min, _)) => fr_size.max(*min),
                    Some(GridTrack::AutoRepeat { .. }) => cols[i],
                    _ => cols[i],
                };
            }
            let inner: f32 = widths.iter().sum::<f32>()
                + gap * (widths.len().saturating_sub(1)) as f32;
            return self.clamp_intrinsic(style, inner + extra);
        }
        if is_form_control(tag) && tag != "button" {
            // A percentage width is indefinite while measuring intrinsic
            // sizes, so the control contributes its natural width. Resolving
            // Dawn's `.select__select { width: 100% }` against the current
            // containing block made the sort `<select>` 680px instead of
            // Chromium's 132px and swallowed the filter bar's `1fr` column.
            let pct = |l: &Length| match l {
                Length::Percent(_) => true,
                Length::Calc { pct, .. } | Length::Clamped { pct, .. } => *pct != 0.0,
                _ => false,
            };
            if pct(&style.width) || pct(&style.max_width) {
                let mut auto = style.clone();
                if pct(&auto.width) {
                    auto.width = Length::Auto;
                }
                if pct(&auto.max_width) {
                    auto.max_width = Length::Auto;
                }
                let (w, _) = self.measure_atomic(node, &auto, self.containing_block().w);
                return w;
            }
            let (w, _) = self.measure_atomic(node, style, self.containing_block().w);
            return w;
        }
        let mut line = MaxContentLine::default();
        self.max_content_inline(node, style, depth, &mut line);
        line.break_line();
        self.clamp_intrinsic(style, line.widest + extra)
    }

    /// Feeds the inline content of `node` into `line`, the way the line
    /// breaker would place it on one unbroken line.
    ///
    /// Inline elements are walked in the same stream as their parent's text,
    /// because white-space collapsing ignores inline box boundaries: a space
    /// only takes room when content sits on both sides of it on the line.
    /// Measuring each inline child on its own and adding a space for every
    /// whitespace edge counted the collapsible spaces around
    /// `<td>\n  <code>…</code>\n</td>` (10px at 16px), so Markdown Guide's
    /// code columns came out too wide and their tables wrapped differently.
    /// A block-level child ends the current line, as its anonymous block
    /// boxes do in layout.
    fn max_content_inline(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        depth: u32,
        line: &mut MaxContentLine,
    ) {
        if depth > 30 {
            return;
        }
        self.max_content_pseudo(node, PseudoElement::Before, line);
        let font = FontSpec::from_style(style);
        let space_w = self.fonts.measure(" ", &font) + style.word_spacing;
        for child in layout_children(self.doc, node) {
            match self.doc.node(child).map(|n| n.node_type.clone()) {
                Some(NodeType::Text(t)) => match style.white_space {
                    WhiteSpace::Normal | WhiteSpace::Nowrap => {
                        self.max_content_collapsible(&t, style, &font, space_w, line)
                    }
                    WhiteSpace::PreLine => {
                        for (i, seg) in t.split('\n').enumerate() {
                            if i > 0 {
                                line.break_line();
                            }
                            self.max_content_collapsible(seg, style, &font, space_w, line);
                        }
                    }
                    WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => {
                        // Preserved white space: every segment breaks at its
                        // newline and keeps its own spaces and tabs.
                        let tab = "        ";
                        for (i, seg) in t.split('\n').enumerate() {
                            if i > 0 {
                                line.break_line();
                            }
                            let seg = seg.trim_end_matches('\r');
                            if seg.is_empty() {
                                continue;
                            }
                            let seg = apply_text_transform(&seg.replace('\t', tab), style.text_transform);
                            let w = self.fonts.measure(&seg, &font);
                            line.push(w);
                        }
                    }
                },
                Some(NodeType::Element(_)) => {
                    let cs = self.style_of(child);
                    if cs.display == Display::None || cs.position.is_out_of_flow() {
                        continue;
                    }
                    let tag = self.doc.tag_name(child);
                    // A `<br>` ends the line, so max-content is the widest
                    // segment, not the sum of both (MDN's hero heading).
                    if tag == "br" {
                        line.break_line();
                        continue;
                    }
                    if cs.display == Display::Contents {
                        self.max_content_inline(child, &cs, depth + 1, line);
                        continue;
                    }
                    // Margins are part of a child's contribution: a checkbox's
                    // 3px side margins were left out, so a flex item
                    // `<label><input type=checkbox> HTML</label>` came out
                    // 6px too narrow and wrapped its text.
                    let m = self.resolve_margins(&cs, 0.0);
                    if cs.display == Display::Inline && !is_replaced_tag(tag) && !is_form_control(tag) {
                        let pad = cs.padding.to_edges(0.0);
                        let border = cs.border_edges_width();
                        line.total += m.left + border.left + pad.left;
                        self.max_content_inline(child, &cs, depth + 1, line);
                        line.total += m.right + border.right + pad.right;
                        continue;
                    }
                    let w = self.max_content_width(child, &cs, depth + 1) + m.horizontal();
                    if cs.display.is_inline_level() || is_replaced_tag(tag) && cs.display == Display::Inline {
                        line.push(w);
                    } else if cs.float != Float::None {
                        line.widest = line.widest.max(w);
                    } else {
                        line.break_line();
                        line.widest = line.widest.max(w);
                    }
                }
                _ => {}
            }
        }
        self.max_content_pseudo(node, PseudoElement::After, line);
    }

    /// One collapsible text run: its words and inner spaces, plus at most one
    /// space on either edge, which only takes room once content follows it.
    fn max_content_collapsible(
        &mut self,
        t: &str,
        style: &ComputedStyle,
        font: &FontSpec,
        space_w: f32,
        line: &mut MaxContentLine,
    ) {
        let lead = t.starts_with(is_css_space);
        let trail = t.ends_with(is_css_space);
        if !t.split(is_css_space).any(|w| !w.is_empty()) {
            if !t.is_empty() {
                line.space(space_w);
            }
            return;
        }
        if lead {
            line.space(space_w);
        }
        let w = self.max_content_text_width(t, font, style.text_transform, style.word_spacing);
        line.push(w);
        if trail {
            line.space(space_w);
        }
    }

    /// An in-flow `::before`/`::after` box of `node` on the current line.
    fn max_content_pseudo(&mut self, node: NodeId, p: PseudoElement, line: &mut MaxContentLine) {
        if !self.pseudo_generates_box(node, p) {
            return;
        }
        let Some(ps) = self.styles.pseudo_style_rc(node, p) else {
            return;
        };
        let m = self.resolve_margins(&ps, 0.0);
        let w = self.pseudo_outer_width(&ps, 0.0) + m.horizontal();
        if ps.display.is_inline_level() {
            line.push(w);
        } else if ps.float != Float::None {
            line.widest = line.widest.max(w);
        } else {
            line.break_line();
            line.widest = line.widest.max(w);
        }
    }

    /// Applies the box's own definite `min-width`/`max-width` to an intrinsic
    /// width. Without this a sidebar with `min-width: 200px` collapsed to its
    /// longest word inside a `min-content` grid track (Wikipedia's Vector 2022
    /// main menu measured 81px instead of 196px).
    /// Max-content width of a text run, measured the way the line breaker
    /// measures it: one advance per word plus the spaces between them.
    ///
    /// Shaping the whole run in one call applies kerning across the spaces and
    /// comes out a fraction of a pixel narrower than the sum of the words the
    /// breaker places, so a box sized to its own max-content width wrapped its
    /// last word onto a second line (the GitHub eyebrow banner's 46px pill laid
    /// out 66px tall because of that one pixel).
    fn max_content_text_width(
        &mut self,
        text: &str,
        font: &FontSpec,
        transform: TextTransform,
        word_spacing: f32,
    ) -> f32 {
        let text = apply_text_transform(text, transform);
        let mut total = 0.0f32;
        let mut first = true;
        // Only ASCII whitespace separates words for line breaking. `split_whitespace`
        // also treats NBSP as a separator, which made `foo\u{a0}bar` measure as
        // two short words instead of one unbreakable one.
        for word in text.split(is_css_space).filter(|w| !w.is_empty()) {
            if !first {
                total += self.fonts.measure(" ", font) + word_spacing;
            }
            total += self.fonts.measure(word, font);
            first = false;
        }
        total
    }

    fn clamp_intrinsic(&self, style: &ComputedStyle, width: f32) -> f32 {
        // `width` is a border-box width. `min-width`/`max-width` bound the
        // content box unless the box is `border-box`; clamping the border box
        // made Wikipedia's `max-width: 200px; padding: 16px` dropdown 32px too
        // narrow (its content became 168px instead of 200px).
        let extra = style.padding.to_edges(0.0).horizontal()
            + style.border_edges_width().horizontal();
        let pad = if style.box_sizing == BoxSizing::BorderBox {
            0.0
        } else {
            extra
        };
        let mut w = (width - pad).max(0.0);
        if let Length::Px(min) = style.min_width {
            w = w.max(min);
        }
        match style.max_width {
            Length::Px(max) => w = w.min(max),
            Length::Calc { px, pct } if pct == 0.0 => w = w.min(px),
            Length::Clamped { pct: 0.0, .. } => {
                if let Some(max) = style.max_width.resolve(0.0) {
                    w = w.min(max);
                }
            }
            _ => {}
        }
        (w + pad).max(0.0)
    }

    /// Widest rendered replaced element inside `node` (0 when none).
    fn max_replaced_width(&mut self, node: NodeId, depth: u32) -> f32 {
        if depth > 30 {
            return 0.0;
        }
        let tag = self.doc.tag_name(node).to_string();
        let style = self.style_of(node);
        if tag == "img" || tag == "video" || tag == "canvas" {
            let (w, _) = self.replaced_size(node, &style, &tag, 1000.0, None);
            return w + style.padding.to_edges(0.0).horizontal()
                + style.border_edges_width().horizontal();
        }
        let mut best = 0.0f32;
        for child in layout_children(self.doc, node) {
            if !self.doc.is_element(child) {
                continue;
            }
            let cs = self.style_of(child);
            if cs.display == Display::None || cs.position.is_out_of_flow() {
                continue;
            }
            best = best.max(self.max_replaced_width(child, depth + 1));
        }
        best
    }

    /// Min-content width ignoring the element's own `width`. Flexbox's
    /// automatic minimum size uses the content size suggestion, not the
    /// preferred width, so a `width: 200px` item can still shrink.
    fn intrinsic_min_width(&mut self, node: NodeId, style: &ComputedStyle, depth: u32) -> f32 {
        let saved = style.width;
        let mut bare = style.clone();
        bare.width = Length::Auto;
        let w = self.min_content_width(node, &bare, depth);
        let _ = saved;
        w
    }

    /// Min-content width, memoised per layout pass (see `measure_atomic_in`).
    fn min_content_width(&mut self, node: NodeId, style: &ComputedStyle, depth: u32) -> f32 {
        self.min_content_width_mode(node, style, depth, true)
    }

    /// `respect_break_all == false` measures text by its longest word even when
    /// `word-break: break-all` is set; that is the preferred width Chromium
    /// gives such a column, while the true minimum is one character.
    fn min_content_width_mode(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        depth: u32,
        respect_break_all: bool,
    ) -> f32 {
        let own = depth < 24 && std::ptr::eq(style, &*self.style_of(node));
        if own && respect_break_all {
            if let Some(v) = self.min_content_cache.get(&node) {
                return *v;
            }
        }
        let v = self.min_content_width_uncached_mode(node, style, depth, respect_break_all);
        if own && respect_break_all {
            self.min_content_cache.insert(node, v);
        }
        v
    }

    fn min_content_width_uncached(&mut self, node: NodeId, style: &ComputedStyle, depth: u32) -> f32 {
        self.min_content_width_uncached_mode(node, style, depth, true)
    }

    fn min_content_width_uncached_mode(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        depth: u32,
        respect_break_all: bool,
    ) -> f32 {
        if depth > 30 {
            return 0.0;
        }
        let extra = style.padding.to_edges(0.0).horizontal() + style.border_edges_width().horizontal();
        if let Some(w) = style.width.resolve(0.0) {
            return w + if style.box_sizing == BoxSizing::BorderBox { 0.0 } else { extra };
        }
        let tag = self.doc.tag_name(node);
        if is_replaced_tag(tag) {
            // A replaced element whose `max-width` is a percentage is
            // "compressible" (CSS Sizing 3 §5.2.2): for its min-content
            // contribution the percentage resolves against zero. Debian's
            // community logos (`max-width: 96%`) let their flex column
            // shrink to 121px in Chromium; counting the logo's full width
            // made the column 301px and pushed the text beside it down.
            let pct_max = match style.max_width {
                Length::Percent(_) => true,
                Length::Calc { pct, .. } | Length::Clamped { pct, .. } => pct != 0.0,
                _ => false,
            };
            if pct_max {
                let floor = style.max_width.resolve(0.0).unwrap_or(0.0).max(0.0);
                let (w, _) = self.replaced_size(node, style, tag, 1000.0, None);
                return w.min(floor) + extra;
            }
            let (w, _) = self.replaced_size(node, style, tag, 1000.0, None);
            return w + extra;
        }
        if matches!(style.display, Display::Grid | Display::InlineGrid) {
            // Min-content width of a grid is the sum of its column minimums,
            // with each `auto-fill`/`auto-fit` repeat contributing one
            // repetition of its inner tracks in an indefinite container.
            let mut col_tracks: Vec<GridTrack> = Vec::new();
            for t in &style.grid_columns {
                match t {
                    GridTrack::AutoRepeat { tracks, .. } => {
                        col_tracks.extend(tracks.iter().cloned());
                    }
                    other => col_tracks.push(other.clone()),
                }
            }
            if col_tracks.is_empty() {
                col_tracks.push(GridTrack::Auto);
            }
            let mut ncols = col_tracks.len().max(1);
            let mut cols = vec![0.0f32; ncols];
            for (i, t) in col_tracks.iter().enumerate() {
                cols[i] = t.fixed_min(0.0);
            }
            let mut spans: Vec<(usize, usize, f32)> = Vec::new();
            let flow_column = matches!(
                style.grid_auto_flow,
                GridAutoFlow::Column | GridAutoFlow::ColumnDense
            );
            let font = FontSpec::from_style(style);
            let track_limit = |col_tracks: &Vec<GridTrack>, i: usize| -> f32 {
                match col_tracks.get(i) {
                    Some(GridTrack::Px(v)) => *v,
                    Some(GridTrack::MinMax(min, max)) if max.is_finite() => max.max(*min),
                    Some(GridTrack::MinMaxPct { min_px, max_px, max_pct, .. })
                        if *max_pct == 0.0 =>
                    {
                        max_px.max(*min_px)
                    }
                    _ => f32::INFINITY,
                }
            };
            let mut auto_pos = 0usize;
            for child in layout_children(self.doc, node) {
                let Some(NodeType::Text(t)) = self.doc.node(child).map(|n| n.node_type.clone())
                else {
                    if !self.doc.is_element(child) {
                        continue;
                    }
                    let cs = self.style_of(child);
                    if cs.display == Display::None || cs.position.is_out_of_flow() {
                        continue;
                    }
                    let w = self.grid_item_auto_min(child, &cs, depth + 1);
                    let start = match &cs.grid_column_start {
                        GridPlacement::Line(l) => ((*l).max(1) as usize - 1).min(4095),
                        _ => {
                            let c = if flow_column { auto_pos } else { auto_pos % ncols };
                            auto_pos += 1;
                            c
                        }
                    };
                    let mut span = match cs.grid_column_start {
                        GridPlacement::Span(n) => n as usize,
                        _ => 1,
                    };
                    if let GridPlacement::Span(n) = &cs.grid_column_end {
                        span = span.max(*n as usize);
                    }
                    if let Some(e) = column_line(
                        &cs.grid_column_end,
                        &style.grid_column_lines,
                        ncols + 1,
                        LineKind::End,
                    ) {
                        if e > start {
                            span = span.max(e - start);
                        }
                    }
                    let span = span.max(1);
                    let end = start + span;
                    if end > cols.len() {
                        cols.resize(end, 0.0);
                        ncols = end;
                    }
                    if span == 1 {
                        let limit = track_limit(&col_tracks, start);
                        if limit.is_infinite() {
                            cols[start] = cols[start].max(w);
                        } else {
                            cols[start] = cols[start].max(w.min(limit));
                        }
                    } else {
                        spans.push((start, span, w));
                    }
                    continue;
                };
                if t.trim().is_empty() {
                    continue;
                }
                let text = apply_text_transform(&t, style.text_transform);
                let mut longest = 0.0f32;
                for word in text.split(is_css_space).filter(|w| !w.is_empty()) {
                    if respect_break_all
                        && (style.word_break == WordBreak::BreakAll
                            || style.overflow_wrap == OverflowWrap::Anywhere)
                    {
                        for ch in word.chars() {
                            let mut buf = [0u8; 4];
                            longest = longest.max(self.fonts.measure(ch.encode_utf8(&mut buf), &font));
                        }
                    } else {
                        let mut start = 0usize;
                        for (i, ch) in word.char_indices() {
                            if matches!(ch, '-' | '>') && i + 1 < word.len() {
                                longest = longest.max(self.fonts.measure(&word[start..=i], &font));
                                start = i + 1;
                            }
                        }
                        if start < word.len() {
                            longest = longest.max(self.fonts.measure(&word[start..], &font));
                        }
                    }
                }
                let c = if flow_column { auto_pos } else { auto_pos % ncols };
                auto_pos += 1;
                if c >= cols.len() {
                    cols.resize(c + 1, 0.0);
                    ncols = c + 1;
                }
                let limit = track_limit(&col_tracks, c);
                if limit.is_infinite() {
                    cols[c] = cols[c].max(longest);
                } else {
                    cols[c] = cols[c].max(longest.min(limit));
                }
            }
            let gap = style.column_gap.resolve(0.0).unwrap_or(0.0);
            let limits: Vec<f32> = (0..cols.len())
                .map(|i| match col_tracks.get(i) {
                    Some(t) if !t.receives_span() => cols[i],
                    Some(GridTrack::MinContent) => cols[i],
                    _ => f32::INFINITY,
                })
                .collect();
            distribute_intrinsic_spans(&mut cols, &limits, &mut spans, gap);
            let mut widths = vec![0.0f32; cols.len()];
            for i in 0..cols.len() {
                widths[i] = match col_tracks.get(i) {
                    Some(GridTrack::Px(v)) => *v,
                    Some(GridTrack::MinMax(min, _)) => *min,
                    Some(GridTrack::MinMaxFlex { min_px, .. }) => *min_px,
                    Some(GridTrack::MinMaxIntrinsic { .. }) => {
                        cols[i].max(col_tracks.get(i).map_or(0.0, |t| t.fixed_min(0.0)))
                    }
                    Some(GridTrack::MinMaxPct { min_px, max_px, max_pct, .. }) => {
                        let base = cols[i].max(*min_px);
                        if *max_pct == 0.0 {
                            base.min((*max_px).max(*min_px))
                        } else {
                            base
                        }
                    }
                    _ => cols[i],
                };
            }
            let inner: f32 = widths.iter().sum::<f32>()
                + gap * (widths.len().saturating_sub(1)) as f32;
            return self.clamp_intrinsic(style, inner + extra);
        }
        let font = FontSpec::from_style(style);
        let mut widest = 0.0f32;
        for child in layout_children(self.doc, node) {
            match self.doc.node(child).map(|n| n.node_type.clone()) {
                Some(NodeType::Text(t)) => {
                    let text = apply_text_transform(&t, style.text_transform);
                    if respect_break_all
                        && (style.word_break == WordBreak::BreakAll
                            || style.overflow_wrap == OverflowWrap::Anywhere)
                    {
                        // Every character can start a line, so the longest
                        // unbreakable run is one character.
                        for ch in text.chars().filter(|c| !c.is_whitespace()) {
                            let mut buf = [0u8; 4];
                            widest = widest.max(self.fonts.measure(ch.encode_utf8(&mut buf), &font));
                        }
                    } else if style.white_space == WhiteSpace::Nowrap {
                        // Newlines collapse to spaces like any other white
                        // space; the run has no wrap opportunity.
                        let words: Vec<&str> = text.split(is_css_space).filter(|w| !w.is_empty()).collect();
                        widest = widest.max(self.fonts.measure(&words.join(" "), &font));
                    } else if style.white_space == WhiteSpace::Pre {
                        // Each preserved line is unbreakable on its own; a
                        // `<pre>` is as wide as its longest line, not as all of
                        // them joined.
                        for seg in text.split('\n') {
                            let seg = seg.trim_end_matches('\r').replace('\t', "        ");
                            widest = widest.max(self.fonts.measure(&seg, &font));
                        }
                    } else {
                        for word in text.split(is_css_space).filter(|w| !w.is_empty()) {
                            // A hyphen is a soft wrap opportunity: the
                            // min-content width of `background-attachment` is
                            // its longest hyphen chunk, not the whole
                            // identifier. Measuring whole property names made
                            // CSS2's property-index table 113px wider than its
                            // container.
                            let mut start = 0usize;
                            for (i, ch) in word.char_indices() {
                                if matches!(ch, '-' | '>') && i + 1 < word.len() {
                                    widest = widest.max(self.fonts.measure(&word[start..=i], &font));
                                    start = i + 1;
                                }
                            }
                            if start < word.len() {
                                widest = widest.max(self.fonts.measure(&word[start..], &font));
                            }
                        }
                    }
                }
                Some(NodeType::Element(_)) => {
                    let cs = self.style_of(child);
                    if cs.display == Display::None || cs.position.is_out_of_flow() {
                        continue;
                    }
                    widest = widest.max(self.min_content_width_mode(
                        child,
                        &cs,
                        depth + 1,
                        respect_break_all,
                    ));
                }
                _ => {}
            }
        }
        for p in [PseudoElement::Before, PseudoElement::After] {
            if !self.pseudo_generates_box(node, p) {
                continue;
            }
            if let Some(ps) = self.styles.pseudo_style_rc(node, p) {
                widest = widest.max(self.pseudo_outer_width(&ps, 0.0));
            }
        }
        self.clamp_intrinsic(style, widest + extra)
    }

    // ---- flexbox ---------------------------------------------------------

    fn flex_text(&self, node: NodeId) -> String {
        match self.doc.node(node).map(|n| n.node_type.clone()) {
            Some(NodeType::Text(t)) => t
                .split(is_css_space)
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            _ => String::new(),
        }
    }

    /// Lay out a bare text run that is a direct child of a flex container as a
    /// single anonymous flex item.
    fn layout_flex_text(
        &mut self,
        node: NodeId,
        parent_style: &ComputedStyle,
        x: f32,
        y: f32,
        forced_w: Option<f32>,
        forced_h: Option<f32>,
    ) -> LayoutBox {
        let font = FontSpec::from_style(parent_style);
        let text = self.fonts.shape(&self.flex_text(node), &font);
        let rtl = crate::bidi::level_of_text(&text, crate::bidi::base_level(parent_style.direction)) % 2 == 1;
        let measured = self.fonts.measure(&text, &font);
        let w = forced_w.unwrap_or(measured).max(0.0);
        // A run narrower than its item is one line. One that is not wraps:
        // the anonymous flex item is a block box with an inline formatting
        // context of its own (CSS Flexbox §4), so MDN's spotlight quote is
        // five lines at its 533px item width, not one 557px line.
        let nowrap = matches!(parent_style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre);
        if measured > w + 0.5 && !nowrap {
            let anon = anonymous_text_style(parent_style);
            let host = self.doc.parent(node).unwrap_or(node);
            let floats = std::mem::take(&mut self.active_floats);
            let (children, inline_h) = self.layout_inline_group_with(
                &[node],
                Rect::new(x, y, w, f32::INFINITY),
                &anon,
                host,
                y,
                0,
                false,
            );
            self.active_floats = floats;
            let h = forced_h.unwrap_or(inline_h).max(0.0);
            let rect = Rect::new(x, y, w, h);
            return LayoutBox {
                node: Some(node),
                pseudo: None,
                tag: "#text".to_string(),
                style: self.style_rc_from(&anon),
                kind: LayoutKind::Block,
                rect,
                content: rect,
                border: Edges::ZERO,
                padding: Edges::ZERO,
                margin: Edges::ZERO,
                children: children.into_iter().map(ChildBox::new).collect(),
                clip: false,
                collapsed_edges: Vec::new(),
                paint_border: true,
                form: None,
                image: None,
                svg: None,
                scroll_size: Size::new(w, inline_h),
                paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                collapsed_top: 0.0,
                collapsed_bottom: 0.0,
                abs_cb: None,
                grid_tracks: None,
            };
        }
        let h = forced_h.unwrap_or_else(|| self.line_height(parent_style)).max(0.0);
        let rect = Rect::new(x, y, w, h);
        let baseline = y + text_extents(&self.fonts.metrics(&font), h).0;
        if self.measuring == 0 && !text.is_empty() {
            self.push_text(TextFragment {
                text,
                rect,
                baseline,
                font,
                color: parent_style.color,
                decoration: parent_style.text_decoration,
                decoration_color: parent_style.text_decoration_color,
                node: Some(node),
                owner: Some(node),
                opacity: parent_style.opacity,
                is_marker: false,
                marker_shape: None,
                rtl,
                deco_lead: 0.0,
            });
        }
        LayoutBox {
            node: Some(node),
            pseudo: None,
            tag: "#text".to_string(),
            style: self.style_rc_from(parent_style),
            kind: LayoutKind::Inline,
            rect,
            content: rect,
            border: Edges::ZERO,
            padding: Edges::ZERO,
            margin: Edges::ZERO,
            children: Vec::new(),
            clip: false,
            collapsed_edges: Vec::new(),
            paint_border: true,
            form: None,
            image: None,
            svg: None,
            scroll_size: rect.size(),
            paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
            collapsed_top: 0.0,
            collapsed_bottom: 0.0,
            abs_cb: None,
            grid_tracks: None,
        }
    }

    /// Collects children that participate in a flex/grid formatting context,
    /// descending through `display: contents` wrappers so their children are
    /// placed as if they were direct children.
    /// Children of `node` with `display: contents` wrappers replaced by their
    /// own children, so they share the parent's formatting context.
    fn flatten_contents(&self, node: NodeId, out: &mut Vec<NodeId>, depth: u32) {
        if depth > 16 {
            return;
        }
        for child in layout_children(self.doc, node) {
            if self.doc.is_element(child) && self.style_of(child).display == Display::Contents {
                self.flatten_contents(child, out, depth + 1);
            } else {
                out.push(child);
            }
        }
    }

    /// Whether `::before`/`::after` of `node` generates a box at all. An empty
    /// `content:""` still generates one: that is how icon chevrons and
    /// underlines are built, and dropping them made every MDN dropdown tab
    /// 20px narrower than Chromium's.
    fn pseudo_generates_box(&self, node: NodeId, p: PseudoElement) -> bool {
        match self.styles.pseudo_style_rc(node, p) {
            // An absolutely or fixed positioned pseudo box is out of flow: it
            // must not become a flex item or an inline token. Counting it put
            // every GitHub footer link's `::after` arrow into the flex line and
            // wrapped the label onto a second line.
            Some(ps) => {
                ps.content.is_some() && ps.display != Display::None && !ps.position.is_out_of_flow()
            }
            None => false,
        }
    }

    /// Pseudo boxes that are positioned out of flow and therefore need their
    /// own absolute layout pass instead of a place in the flow.
    /// Whether `node` generates in-flow `::before`/`::after` content, which
    /// makes a line box even when the element has no children of its own.
    fn inline_pseudo_has_content(&self, node: NodeId) -> bool {
        [PseudoElement::Before, PseudoElement::After]
            .into_iter()
            .any(|p| {
                self.styles
                    .pseudo_style_rc(node, p)
                    .map(|s| {
                        s.display != Display::None
                            && !s.position.is_out_of_flow()
                            && s.content
                                .as_deref()
                                .and_then(veyra_css::style::content_text)
                                .is_some_and(|t| !t.is_empty())
                    })
                    .unwrap_or(false)
            })
    }

    fn pseudo_out_of_flow(&self, node: NodeId, p: PseudoElement) -> bool {
        match self.styles.pseudo_style_rc(node, p) {
            Some(ps) => {
                ps.content.is_some() && ps.display != Display::None && ps.position.is_out_of_flow()
            }
            None => false,
        }
    }

    fn collect_flow_items(
        &mut self,
        node: NodeId,
        out: &mut Vec<FlexItem>,
        depth: u32,
        pseudos: bool,
    ) {
        if depth > 16 {
            return;
        }
        let mut items: Vec<FlexItem> = Vec::new();
        for child in layout_children(self.doc, node) {
            match self.doc.node(child).map(|n| n.node_type.clone()) {
                Some(NodeType::Text(t)) => {
                    if !t.trim().is_empty() {
                        items.push(FlexItem::Text(child));
                    }
                }
                Some(NodeType::Element(_)) => {
                    let cs = self.style_of(child);
                    if cs.display == Display::None || cs.position.is_out_of_flow() {
                        continue;
                    }
                    if cs.display == Display::Contents {
                        self.collect_flow_items(child, &mut items, depth + 1, pseudos);
                    } else {
                        items.push(FlexItem::Node(child));
                    }
                }
                _ => {}
            }
        }
        if pseudos {
            if self.pseudo_generates_box(node, PseudoElement::Before) {
                items.insert(0, FlexItem::Pseudo(node, PseudoElement::Before));
            }
            if self.pseudo_generates_box(node, PseudoElement::After) {
                items.push(FlexItem::Pseudo(node, PseudoElement::After));
            }
        }
        out.extend(items);
    }

    /// Style of a flex item, including generated pseudo boxes.
    fn flex_item_style(&self, item: FlexItem, fallback: &ComputedStyle) -> Rc<ComputedStyle> {

        match item {
            FlexItem::Node(n) => self.style_of(n),
            FlexItem::Pseudo(h, p) => self
                .styles
                .pseudo_style_rc(h, p)
                .unwrap_or_else(|| self.style_of(h)),
            // A run of bare text becomes an anonymous block box (CSS Flexbox 1
            // §4). It inherits the container's text properties but has no
            // margin, border, padding or size of its own, and its flex
            // properties are the initial ones. Borrowing the container's style
            // wholesale leaked the container's `margin` (an `h3`'s 14px
            // margins made a 21px line 49px tall) and its `padding` onto the
            // text.
            FlexItem::Text(_) => self.style_rc_from(&anonymous_text_style(fallback)),
        }
    }

    /// Content-box size of a generated pseudo box.
    fn pseudo_intrinsic_size(&mut self, ps: &ComputedStyle, cb_w: f32, cb_h: Option<f32>) -> (f32, f32) {
        // `content` holds the CSS value (`"\25b3"`, quotes and escapes
        // included); measuring it raw made every generated flex item two
        // quote marks too wide (Lobsters' upvote arrows: 36px, not 20).
        let text = ps
            .content
            .as_deref()
            .and_then(veyra_css::style::content_text)
            .map(|t| apply_text_transform(&t, ps.text_transform))
            .unwrap_or_default();
        let measured_w = if text.is_empty() {
            0.0
        } else {
            let font = FontSpec::from_style(ps);
            self.fonts.measure(&text, &font)
        };
        let extra_w = ps.padding.to_edges(cb_w).horizontal() + ps.border_edges_width().horizontal();
        let extra_h = ps.padding.to_edges(cb_w).vertical() + ps.border_edges_width().vertical();
        let to_content = |v: f32, extra: f32| {
            if ps.box_sizing == BoxSizing::BorderBox {
                (v - extra).max(0.0)
            } else {
                v.max(0.0)
            }
        };
        let w = match ps.width.resolve(cb_w) {
            Some(v) => to_content(v, extra_w),
            None => measured_w,
        };
        let h = match ps.height.resolve(cb_h.unwrap_or(0.0)) {
            Some(v) => to_content(v, extra_h),
            None if text.is_empty() => 0.0,
            None => self.line_height(ps),
        };
        (w, h)
    }

    /// Border-box width of a generated pseudo box, margins excluded.
    fn pseudo_outer_width(&mut self, ps: &ComputedStyle, cb_w: f32) -> f32 {
        let (w, _) = self.pseudo_intrinsic_size(ps, cb_w, None);
        w + ps.padding.to_edges(cb_w).horizontal() + ps.border_edges_width().horizontal()
    }

    fn layout_flex(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        content: Rect,
        cb_height: Option<f32>,
        depth: u32,
    ) -> (Vec<LayoutBox>, f32) {
        let row = style.flex_direction.is_row();
        let reversed = style.flex_direction.reversed();
        let mut items: Vec<FlexItem> = Vec::new();
        self.collect_flow_items(node, &mut items, 0, true);
        items.sort_by_key(|item| match item {
            FlexItem::Node(n) => self.style_of(*n).order,
            FlexItem::Pseudo(h, p) => self
                .styles
                .pseudo_style_rc(*h, *p)
                .map(|s| s.order)
                .unwrap_or(0),
            FlexItem::Text(_) => 0,
        });
        if items.is_empty() {
            // An out-of-flow child (or a positioned `::before` icon) still
            // generates a box inside an otherwise empty flex container; it used
            // to vanish because this returned before the pass at the end.
            let mut children = Vec::new();
            self.layout_out_of_flow_children(node, content, depth, &mut children);
            return (children, 0.0);
        }
        let gap = if row {
            style.column_gap.resolve_or(content.w, 0.0)
        } else {
            style.row_gap.resolve_or(content.w, 0.0)
        };
        // A percentage block size against an indefinite containing block is
        // `auto` (CSS 2.1 10.5). Resolving `height: 100%` against 0 made every
        // such column container zero tall and shrank all of its items to 0.
        let resolve_block = |len: &veyra_css::values::Length| -> Option<f32> {
            if cb_height.is_none() && len.needs_block_base() {
                None
            } else {
                len.resolve(cb_height.unwrap_or(0.0))
            }
        };
        let main_avail = if row {
            content.w
        } else {
            resolve_block(&style.height).unwrap_or(f32::INFINITY)
        };

        // Base sizes along the main axis.
        let mut base: Vec<f32> = Vec::with_capacity(items.len());
        // Per item: its max main size as margin-box, for clamping growth.
        let mut caps: Vec<f32> = vec![f32::INFINITY; items.len()];
        for (i, item) in items.iter().enumerate() {
            if let FlexItem::Text(t) = item {
                let font = FontSpec::from_style(style);
                let text = self.flex_text(*t);
                let tw = self.fonts.measure(&text, &font);
                base.push(if row { tw } else { self.line_height(style) });
                continue;
            }
            if let FlexItem::Pseudo(_, _) = item {
                let ps = self.flex_item_style(*item, style);
                let m = self.resolve_margins(&ps, content.w);
                let extra = if row {
                    ps.padding.to_edges(content.w).horizontal()
                        + ps.border_edges_width().horizontal()
                } else {
                    ps.padding.to_edges(content.w).vertical()
                        + ps.border_edges_width().vertical()
                };
                let (w, h) = self.pseudo_intrinsic_size(&ps, content.w, cb_height);
                let margins = if row { m.horizontal() } else { m.vertical() };
                base.push((if row { w } else { h }).max(0.0) + extra + margins);
                continue;
            }
            let cs = self.style_of(item.node());
            let m = self.resolve_margins(&cs, content.w);
            let extra = if row {
                cs.padding.to_edges(content.w).horizontal() + cs.border_edges_width().horizontal()
            } else {
                cs.padding.to_edges(content.w).vertical() + cs.border_edges_width().vertical()
            };
            let specified = if row {
                cs.flex_basis
                    .resolve(content.w)
                    .or_else(|| cs.width.resolve(content.w))
            } else {
                resolve_block(&cs.flex_basis).or_else(|| resolve_block(&cs.height))
            };
                            let size = match specified {
                Some(v) => v,
                None => {
                    if row {
                        // `max_content_width` is a border-box width, but the
                        // `extra` padding is added below, so hand back the
                        // content width or every item with padding was padded
                        // twice.
                        (self.max_content_width(item.node(), &cs, 0) - extra)
                            .max(0.0)
                            .min(content.w)
                    } else {
                        let avail = (content.w - m.horizontal()).max(0.0);
                        // A stretched item will be as wide as the container,
                        // so its height has to be measured at that width. The
                        // shrink-to-fit probe made tall grid and flex items
                        // come out far too short and the flex container then
                        // forced that height on them.
                        let align = if cs.align_self != Align::Auto {
                            cs.align_self
                        } else {
                            style.align_items
                        };
                        let cross_auto = matches!(cs.margin.left, Length::Auto)
                            || matches!(cs.margin.right, Length::Auto);
                        let stretch = align == Align::Stretch
                            && !cross_auto
                            && cs.width.resolve(content.w).is_none()
                            && !cs.width.is_intrinsic();
                        let measured = self.measure_atomic_in(
                            item.node(),
                            &cs,
                            avail,
                            if stretch { Some(avail) } else { None },
                        );
                        measured.1
                    }
                }
            };
            let margins = if row { m.horizontal() } else { m.vertical() };
            let decorations = if !row {
                0.0
            } else if specified.is_some() {
                // A definite width is content-box unless the item is
                // `border-box`, where it already includes padding and border.
                if cs.box_sizing == BoxSizing::ContentBox {
                    extra
                } else {
                    0.0
                }
            } else {
                // `max_content_width` returns a border-box width, so `size`
                // above is a content width and the padding and border are
                // always added back, whichever `box-sizing` the item uses.
                extra
            };
            // The hypothetical main size is the base size clamped by the
            // item's min/max main size. Without the clamp a Bootstrap
            // `.container` (`width:100%; max-width:1140px; margin:0 auto`)
            // counted as full-width, left the auto margins no space and sat
            // against the left edge of every navbar.
            let (max_main, min_main) = if row {
                (cs.max_width.resolve(content.w), cs.min_width.resolve(content.w))
            } else {
                // Only absolute limits: a percentage resolves against the
                // container's own height, which `cb_height` is not.
                let abs = |l: &veyra_css::values::Length| {
                    if l.needs_block_base() { None } else { l.resolve(0.0) }
                };
                (abs(&cs.max_height), abs(&cs.min_height))
            };
            // `size + decorations` is a border-box size; a max/min applies to
            // the border box only for `border-box` items.
            let to_border = if cs.box_sizing == BoxSizing::BorderBox { 0.0 } else { extra };
            let mut border_main = size.max(0.0) + decorations;
            if let Some(mx) = max_main {
                border_main = border_main.min(mx + to_border);
            }
            if let Some(mn) = min_main {
                border_main = border_main.max(mn + to_border);
            }
            caps[i] = max_main.map_or(f32::INFINITY, |mx| mx + to_border + margins);
            base.push(border_main + margins);
        }

        // Line breaking along the main axis.
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut line: Vec<usize> = Vec::new();
        let mut line_sum = 0.0f32;
        for (i, b) in base.iter().enumerate() {
            let add = if line.is_empty() { *b } else { *b + gap };
            let wrap = style.flex_wrap != FlexWrap::NoWrap;
            if wrap && !line.is_empty() && line_sum + add > main_avail {
                lines.push(std::mem::take(&mut line));
                line_sum = *b;
                line.push(i);
            } else {
                line_sum += add;
                line.push(i);
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }

        let mut children: Vec<LayoutBox> = Vec::new();
        let mut cross_cursor = content.y;
        let mut used_main = 0.0f32;

        for line in &lines {
            let n = line.len();
            let gaps = gap * (n.saturating_sub(1)) as f32;
            let mut sum: f32 = line.iter().map(|i| base[*i]).sum::<f32>() + gaps;
            // A column flex container with `height: auto` has no definite main
            // size; growing items against infinity gives infinite boxes and
            // NaN positions. In that case the container is sized by its items.
            let free = if main_avail.is_finite() { main_avail - sum } else { 0.0 };
            let mut finals: Vec<f32> = line.iter().map(|i| base[*i]).collect();
            if free > 0.0 {
                let grows: Vec<f32> = line
                    .iter()
                    .map(|i| match items[*i] {
                        FlexItem::Node(n) => self.style_of(n).flex_grow,
                        FlexItem::Pseudo(h, p) => self
                            .styles
                            .pseudo_style_rc(h, p)
                            .map(|s| s.flex_grow)
                            .unwrap_or(0.0),
                        FlexItem::Text(_) => 0.0,
                    })
                    .collect();
                let total_grow: f32 = grows.iter().sum();
                if total_grow > 0.0 {
                    for (k, g) in grows.iter().enumerate() {
                        finals[k] += free * g / total_grow;
                    }
                    // A growing item stops at its max main size; the rest of
                    // the free space stays for auto margins and
                    // `justify-content`.
                    for (k, i) in line.iter().enumerate() {
                        finals[k] = finals[k].min(caps[*i].max(base[*i]));
                    }
                }
            } else if free < 0.0 {
                // The scaled shrink factor is `flex-shrink` times the flex
                // base size, without margins: margins never shrink, and
                // weighting by the margin box made rust-lang.org's middle
                // column (64px side margins) 65px narrower than its siblings.
                let factors: Vec<f32> = line
                    .iter()
                    .map(|i| match items[*i] {
                        FlexItem::Node(n) => {
                            let cs = self.style_of(n);
                            let m = self.resolve_margins(&cs, content.w);
                            let margins = if row { m.horizontal() } else { m.vertical() };
                            cs.flex_shrink * (base[*i] - margins).max(0.0)
                        }
                        FlexItem::Pseudo(h, p) => self
                            .styles
                            .pseudo_style_rc(h, p)
                            .map(|s| s.flex_shrink)
                            .unwrap_or(1.0)
                            * base[*i],
                        FlexItem::Text(_) => base[*i],
                    })
                    .collect();
                let total: f32 = factors.iter().sum();
                if total > 0.0 {
                    for (k, f) in factors.iter().enumerate() {
                        finals[k] += free * f / total;
                    }
                }
            }
            if row {
                // A flex item never shrinks below its automatic minimum size:
                // `min-width: auto` resolves to its min-content width (or its
                // specified width when that is smaller).
                let mut floors = Vec::with_capacity(n);
                for idx in line {
                    let item = items[*idx];
                    // A generated item's `node()` is its host: reading the
                    // host's style and min-content here pinned MDN's 20px
                    // `::after` chevron to the width of the whole menu button.
                    let cs = self.flex_item_style(item, style);
                    let pad_h = cs.padding.to_edges(content.w).horizontal()
                        + cs.border_edges_width().horizontal();
                    let m = self.resolve_margins(&cs, content.w);
                    let mut floor = match cs.min_width.resolve(content.w) {
                        Some(v) => v + pad_h,
                        // `min-width: auto` is zero for an item that clips its
                        // own overflow.
                        None if cs.clips_children() => pad_h,
                        None => match item {
                            FlexItem::Pseudo(..) => self.pseudo_intrinsic_size(&cs, content.w, None).0 + pad_h,
                            _ => self.intrinsic_min_width(item.node(), &cs, depth + 1),
                        },
                    };
                    if let Some(w) = cs.width.resolve(content.w) {
                        floor = floor.min(w + pad_h);
                    }
                    // The maximum size caps the automatic minimum too. A
                    // `flex:0 0 75%;max-width:75%` column whose code lines are
                    // wider than the container has a min-content floor above
                    // its max-width; using that floor placed the next column
                    // past the right edge (Markdown Guide's sidebar at x=1022
                    // in a 960px row).
                    if let Some(w) = cs.max_width.resolve(content.w) {
                        // `max-width` is a border-box limit when the item is
                        // `border-box`, so the padding is already inside it.
                        let cap = if cs.box_sizing == BoxSizing::BorderBox {
                            w
                        } else {
                            w + pad_h
                        };
                        floor = floor.min(cap);
                    }
                    // An item's minimum may exceed the container; it overflows.
                    floors.push(floor + m.horizontal());
                }
                for (k, floor) in floors.iter().enumerate() {
                    finals[k] = finals[k].max(*floor);
                }
                // Items forced above their share push the others down to their
                // own minimum instead of overflowing the container.
                let over = finals.iter().sum::<f32>() + gaps - main_avail;
                if over > 0.0 && main_avail.is_finite() {
                    let slack: Vec<f32> = finals
                        .iter()
                        .zip(&floors)
                        .map(|(f, floor)| (f - floor).max(0.0))
                        .collect();
                    let total_slack: f32 = slack.iter().sum();
                    if total_slack > 0.0 {
                        for (k, s) in slack.iter().enumerate() {
                            finals[k] = (finals[k] - over * s / total_slack).max(floors[k]);
                        }
                    }
                }
            }
            sum = finals.iter().sum::<f32>() + gaps;
            let leftover = if main_avail.is_finite() {
                (main_avail - sum).max(0.0)
            } else {
                0.0
            };

            // Auto margins on the main axis absorb the leftover space before
            // `justify-content` gets any.
            let mut auto_main: Vec<(bool, bool)> = Vec::with_capacity(n);
            for idx in line {
                let cs = self.flex_item_style(items[*idx], style);
                auto_main.push(if row {
                    (matches!(cs.margin.left, Length::Auto), matches!(cs.margin.right, Length::Auto))
                } else {
                    (matches!(cs.margin.top, Length::Auto), matches!(cs.margin.bottom, Length::Auto))
                });
            }
            let auto_count = auto_main.iter().filter(|(l, r)| *l || *r).count();
            // Each auto *margin* takes an equal share, not each item: a single
            // item with `margin: 0 auto` has two auto margins and is centred,
            // where one share per item parked it against the far edge.
            let auto_slots: usize = auto_main
                .iter()
                .map(|(l, r)| *l as usize + *r as usize)
                .sum();
            let auto_share = if auto_slots > 0 {
                leftover / auto_slots as f32
            } else {
                0.0
            };
            // Justify along the main axis.
            let justify = style.justify_content;
            let (mut offset, extra_gap) = if auto_count > 0 {
                (0.0, 0.0)
            } else {
                match justify {
                Align::Center => (leftover / 2.0, 0.0),
                Align::End => (leftover, 0.0),
                Align::SpaceBetween if n > 1 => (0.0, leftover / (n - 1) as f32),
                Align::SpaceAround => (leftover / (2.0 * n as f32), leftover / n as f32),
                    Align::SpaceEvenly => (leftover / (n + 1) as f32, leftover / (n + 1) as f32),
                    _ => (0.0, 0.0),
                }
            };
            if n == 1 && matches!(justify, Align::SpaceBetween) {
                offset = 0.0;
            }

            let mut placed: Vec<LayoutBox> = Vec::new();
            let main_start = if row { content.x } else { content.y };
            let main_cursor_base = if reversed && main_avail.is_finite() {
                main_start + main_avail - offset
            } else {
                main_start + offset
            };
            let mut main_cursor = main_cursor_base;
            let mut line_cross = 0.0f32;
            let mut items_line: Vec<(FlexItem, LayoutBox, f32, f32)> = Vec::new();
            for (k, idx) in line.iter().enumerate() {
                let item = items[*idx];
                let cs = self.flex_item_style(item, style);
                let m = self.resolve_margins(&cs, content.w);
                let pad_h = cs.padding.to_edges(content.w).horizontal() + cs.border_edges_width().horizontal();
                let _pad_v = cs.padding.to_edges(content.w).vertical() + cs.border_edges_width().vertical();
                let main_margins = if row { m.horizontal() } else { m.vertical() };
                if auto_main[k].0 {
                    main_cursor += auto_share;
                }
                // Border-box size along the main axis, as `layout_element`
                // expects for every box-sizing value.
                let main_forced = (finals[k] - main_margins).max(0.0);
                let main_border = main_forced;
                let item_main = if reversed {
                    main_cursor - finals[k]
                } else {
                    main_cursor
                };
                let (x, y, forced_w, forced_h) = if row {
                    (item_main, cross_cursor, Some(main_forced), None)
                } else {
                    // In a column flex container the cross axis is horizontal:
                    // stretch fills the container, an explicit width is kept,
                    // and any other item is shrink-to-fit. Forcing the full
                    // width here made centred pages and 48px icons stretch.
                    let align = if cs.align_self != Align::Auto {
                        cs.align_self
                    } else {
                        style.align_items
                    };
                    // `margin: 0 auto` on the cross axis turns stretch off: the
                    // item is sized to fit its content and the auto margins
                    // absorb the free space (CSS Flexbox 1 §9.5). Stretching it
                    // to the container width ignored the centring entirely.
                    let cross_auto = matches!(cs.margin.left, Length::Auto)
                        || matches!(cs.margin.right, Length::Auto);
                    let cross_forced = if let Some(w) = cs.width.resolve(content.w) {
                        // A content-box width gains its padding on the way to
                        // the border-box size `layout_element` expects.
                        Some(if cs.box_sizing == BoxSizing::BorderBox {
                            w.max(0.0)
                        } else {
                            (w + pad_h).max(0.0)
                        })
                    } else if align == Align::Stretch && !cross_auto {
                        Some((content.w - m.horizontal()).max(0.0))
                    } else {
                        match item {
                            FlexItem::Node(n) => {
                                let avail = (content.w - m.horizontal()).max(0.0);
                                let max = self.max_content_width(n, &cs, depth + 1).min(avail);
                                let min = self.min_content_width(n, &cs, depth + 1).min(max);
                                Some(max.max(min))
                            }
                            FlexItem::Text(_) | FlexItem::Pseudo(_, _) => None,
                        }
                    };
                    (content.x, item_main, cross_forced, Some(main_forced))
                };
                self.suppress_auto_margins =
                    matches!(item, FlexItem::Node(_) | FlexItem::Pseudo(_, _));
                let b = match item {
                    FlexItem::Node(n) => self.layout_element(
                        n,
                        None,
                        x,
                        y,
                        content.w,
                        cb_height,
                        forced_w,
                        forced_h,
                        kind_for(&cs, self.doc.tag_name(n)),
                        depth + 1,
                    ),
                    FlexItem::Pseudo(h, p) => self.layout_element(
                        h,
                        Some(p),
                        x,
                        y,
                        content.w,
                        cb_height,
                        forced_w,
                        forced_h,
                        kind_for(&cs, ""),
                        depth + 1,
                    ),
                    FlexItem::Text(t) => {
                        self.layout_flex_text(t, style, x, y, forced_w, forced_h)
                    }
                };
                let cross = if row {
                    b.rect.h + m.top + m.bottom
                } else {
                    b.rect.w + m.left + m.right
                };
                line_cross = line_cross.max(cross);
                items_line.push((item, b, cross, main_border));
                main_cursor += if reversed { -finals[k] } else { finals[k] };
                if auto_main[k].1 {
                    main_cursor += auto_share;
                }
                if k + 1 < n {
                    main_cursor += if reversed { -(gap + extra_gap) } else { gap + extra_gap };
                }
            }
            // In a single-line flex container the line spans the container on
            // the cross axis, so `align-items: center` can position items.
            if lines.len() == 1 {
                if row {
                    if content.h > 0.0 {
                        line_cross = line_cross.max(content.h);
                    }
                    // A single line is also clamped to the container's own
                    // min/max cross size (Flexbox §9.4 step 8), so a button
                    // with `min-height` and `align-items: center` centres its
                    // label instead of leaving it at the top. Percentages are
                    // left out: their basis is the container's parent.
                    line_cross = self.clamp_height(style, line_cross, None);
                } else {
                    line_cross = line_cross.max(content.w);
                }
            }
            used_main = used_main.max(finals.iter().sum::<f32>() + gaps);

            // Cross-axis alignment. Baseline alignment needs every item's
            // first baseline before any of them can move.
            // Finding a baseline scans every text fragment laid out so far,
            // so skip it for lines with no baseline-aligned item (it was a
            // tenth of IANA's load, for centred labels).
            let wants_baseline = items_line.iter().any(|(item, _, _, _)| {
                let cs = self.flex_item_style(*item, style);
                let a = if cs.align_self != Align::Auto { cs.align_self } else { style.align_items };
                matches!(a, Align::Baseline)
            });
            let baselines: Vec<f32> = if wants_baseline {
                items_line.iter().map(|(_, b, _, _)| self.box_baseline(b)).collect()
            } else {
                vec![0.0; items_line.len()]
            };
            let max_baseline = baselines.iter().copied().fold(0.0f32, f32::max);
            for (k, (item, mut b, cross, main_border)) in items_line.into_iter().enumerate() {
                let cs = self.flex_item_style(item, style);
                let m = self.resolve_margins(&cs, content.w);
                let pad_h = cs.padding.to_edges(content.w).horizontal() + cs.border_edges_width().horizontal();
                let pad_v = cs.padding.to_edges(content.w).vertical() + cs.border_edges_width().vertical();
                // `layout_element` takes forced sizes as border-box sizes, so
                // the border-box value passes through for both box-sizing
                // values.
                let border_adjusted = |border: f32, _extra: f32| border.max(0.0);
                let align = if cs.align_self != Align::Auto { cs.align_self } else { style.align_items };
                let free_cross = if row {
                    line_cross - (b.rect.h + m.top + m.bottom)
                } else {
                    line_cross - (b.rect.w + m.left + m.right)
                };
                let (auto_start, auto_end) = if row {
                    (
                        matches!(cs.margin.top, Length::Auto),
                        matches!(cs.margin.bottom, Length::Auto),
                    )
                } else {
                    (
                        matches!(cs.margin.left, Length::Auto),
                        matches!(cs.margin.right, Length::Auto),
                    )
                };
                let mut delta = 0.0f32;
                if auto_start || auto_end {
                    // Auto cross margins absorb the free space (CSS Flexbox 1
                    // §9.5) and win over `align-self`.
                    delta = match (auto_start, auto_end) {
                        (true, true) => free_cross.max(0.0) / 2.0,
                        // An auto margin on the start side pushes the item
                        // towards the end, and vice versa.
                        (true, false) => free_cross.max(0.0),
                        _ => 0.0,
                    };
                } else {
                match align {
                    Align::Center => delta = free_cross / 2.0,
                    Align::End => delta = free_cross,
                    Align::Baseline if row => delta = max_baseline - baselines[k],
                    Align::Stretch => {
                        if cross < line_cross {
                            let auto_cross = if row {
                                cs.height.resolve(0.0).is_none()
                            } else {
                                cs.width.resolve(0.0).is_none()
                            };
                            if auto_cross && matches!(item, FlexItem::Node(_) | FlexItem::Pseudo(_, _)) {
                                let text_start = self.texts.len();
                                let image_start = self.images_out.len();
                                let (rl_node, rl_pseudo) = match item {
                                    FlexItem::Pseudo(h, p) => (h, Some(p)),
                                    other => (other.node(), None),
                                };
                                // Keep the main-axis size the flex algorithm chose and
                                // only grow the cross axis; using `width:auto` here would
                                // re-expand the item to the container's full width.
                                let (fw, fh) = if row {
                                    (
                                        Some(border_adjusted(main_border, pad_h)),
                                        Some(border_adjusted((line_cross - m.vertical()).max(0.0), pad_v)),
                                    )
                                } else {
                                    (
                                        Some(border_adjusted((line_cross - m.horizontal()).max(0.0), pad_h)),
                                        Some(border_adjusted(main_border, pad_v)),
                                    )
                                };
                                self.suppress_auto_margins = true;
                                let new_b = self.layout_element(
                                    rl_node,
                                    rl_pseudo,
                                    b.rect.x - b.margin.left,
                                    b.rect.y - b.margin.top,
                                    content.w,
                                    cb_height,
                                    fw,
                                    fh,
                                    kind_for(&cs, self.doc.tag_name(rl_node)),
                                    depth + 1,
                                );
                                self.discard_since(text_start, image_start);
                                b = new_b;
                            }
                        }
                    }
                    _ => {}
                }
                }
                if row {
                    let text_start = self.texts.len();
                    let image_start = self.images_out.len();
                    if delta.abs() > 0.01 {
                        self.translate_subtree(&mut b, 0.0, delta, text_start, image_start);
                    }
                } else {
                    let text_start = self.texts.len();
                    let image_start = self.images_out.len();
                    if delta.abs() > 0.01 {
                        self.translate_subtree(&mut b, delta, 0.0, text_start, image_start);
                    }
                }
                placed.push(b);
            }
            children.extend(placed);
            cross_cursor += line_cross + if row {
                style.row_gap.resolve_or(content.w, 0.0)
            } else {
                style.column_gap.resolve_or(content.w, 0.0)
            };
        }
        self.layout_out_of_flow_children(node, content, depth, &mut children);
        // No gap follows the final line/item, so remove the trailing gap the
        // loop added after it.
        let line_count = lines.len();
        let trailing_gap = if line_count == 0 {
            0.0
        } else if row {
            style.row_gap.resolve_or(content.w, 0.0)
        } else {
            style.column_gap.resolve_or(content.w, 0.0)
        };
        // In a row container height comes from the wrapped lines; in a column
        // container the cross cursor tracks widths and must not become height.
        let height = if row {
            // A row accumulates a gap after every item, including the last.
            (cross_cursor - content.y - trailing_gap).max(0.0)
        } else {
            // A column's main size already counts only the gaps *between*
            // items, so subtracting a trailing gap made every column flex
            // container one gap too short (GitHub's footer navs lost 16px).
            used_main
        };
        (children, height)
    }

    /// Ascent and descent of an atomic inline about the line's baseline. A
    /// replaced box, a form control, or an inline-block with no line box of its
    /// own sits on its bottom edge (CSS 2.1 10.8.1); an inline-block with
    /// content is aligned on the baseline of its last line box.
    fn atomic_baseline(&self, token: &InlineToken, max_w: f32) -> (f32, f32) {
        let Some(node) = token.node else {
            return (token.height, 0.0);
        };
        let tag = self.doc.tag_name(node);
        // Chromium aligns a checkbox's or radio's bottom border edge with the
        // baseline; its bottom margin hangs below. Using the margin edge made
        // every line holding one 3px taller.
        if tag == "input"
            && self
                .doc
                .attr(node, "type")
                .is_some_and(|t| t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio"))
        {
            let mb = self.resolve_margins(&token.style, max_w).bottom.max(0.0).min(token.height);
            return (token.height - mb, mb);
        }
        // A text field or select is aligned by the baseline of the text inside
        // it, centred in its content box, not by its bottom edge: a 50px
        // search field beside a button made its line 54px instead of 50.
        let text_like_input = tag == "input"
            && !self.doc.attr(node, "type").is_some_and(|t| {
                matches!(
                    t.to_ascii_lowercase().as_str(),
                    "checkbox" | "radio" | "image" | "range" | "color" | "file" | "hidden"
                )
            });
        if text_like_input || tag == "select" {
            let m = self.fonts.metrics(&token.font);
            let margin = self.resolve_margins(&token.style, max_w);
            let pad = token.style.padding.to_edges(max_w);
            let border = token.style.border_edges_width();
            let inner = token.height - margin.vertical() - pad.vertical() - border.vertical();
            let line = token.line_height;
            let ascent = margin.top + border.top + pad.top + (inner - line) / 2.0 + text_extents(&m, line).0;
            let ascent = ascent.clamp(0.0, token.height);
            return (ascent, token.height - ascent);
        }
        if matches!(token.style.display, Display::InlineFlex | Display::InlineGrid) {
            if let Some(v) = self.flex_baselines.get(&node) {
                let top = self.resolve_margins(&token.style, max_w).top;
                let ascent = (top + v).clamp(0.0, token.height);
                return (ascent, token.height - ascent);
            }
        }
        let has_content = layout_children(self.doc, node).any(|c| {
            match self.doc.node(c).map(|n| n.node_type.clone()) {
                Some(NodeType::Text(t)) => !t.trim().is_empty(),
                Some(NodeType::Element(_)) => true,
                _ => false,
            }
        });
        if !has_content
            || matches!(tag, "img" | "svg" | "video" | "canvas" | "iframe" | "input" | "select" | "textarea")
        {
            return (token.height, 0.0);
        }
        // `contain: layout`/`content` gives the box no baseline of its own, so
        // it sits on its bottom margin edge. Primer's footer links use
        // `contain: content`, which is why every one of their list items is
        // 5px taller in Chromium than the link's own line box.
        if token.style.contain_layout {
            return (token.height, 0.0);
        }
        let m = self.fonts.metrics(&token.font);
        let inner = text_extents(&m, token.line_height).0;
        let margin = self.resolve_margins(&token.style, max_w);
        let top = margin.top
            + token.style.padding.to_edges(max_w).top
            + token.style.border_edges_width().top;
        let ascent = (top + inner).clamp(0.0, token.height);
        (ascent, (token.height - ascent).max(0.0))
    }

    /// Distance from a flex item's border-box top to its first line box's
    /// baseline, or its bottom edge when it has no line boxes.
    fn box_baseline(&self, b: &LayoutBox) -> f32 {
        let mut nodes = Vec::new();
        collect_box_nodes(b, &mut nodes);
        let nodes: veyra_dom::NodeSet = nodes.into_iter().collect();
        let mut best: Option<f32> = None;
        for t in &self.texts {
            let inside = t.node.is_some_and(|n| nodes.contains(&n))
                || t.owner.is_some_and(|n| nodes.contains(&n));
            if inside {
                best = Some(best.map_or(t.baseline, |v: f32| v.min(t.baseline)));
            }
        }
        match best {
            Some(baseline) => baseline - b.rect.y,
            None => b.rect.h,
        }
    }

    fn discard_since(&mut self, text_start: usize, image_start: usize) {
        for k in (text_start..self.texts.len()).rev() {
            let (node, owner) = (self.texts[k].node, self.texts[k].owner);
            for n in [node, owner].into_iter().flatten() {
                if let Some(list) = self.text_index.get_mut(&n) {
                    if list.last() == Some(&(k as u32)) {
                        list.pop();
                    }
                }
            }
        }
        self.texts.truncate(text_start);
        self.images_out.truncate(image_start);
    }

    // ---- grid ------------------------------------------------------------

    /// Automatic minimum contribution of a grid item: its min-content size
    /// (or a definite width), floored by `min-width`, zeroed by clipping when
    /// the width is `auto`, and including horizontal margins.
    fn grid_item_auto_min(&mut self, node: NodeId, style: &ComputedStyle, depth: u32) -> f32 {
        let definite_width = matches!(
            style.width,
            Length::Px(_)
                | Length::Calc { pct: 0.0, .. }
                | Length::Clamped { pct: 0.0, .. }
        );
        let content = if style.clips_children() && !definite_width {
            0.0
        } else if !definite_width && !style.width.is_auto() && !style.width.is_intrinsic() {
            // A percentage width is indefinite for track sizing; measure the
            // content as `width: auto` instead of resolving it against zero.
            let mut auto = style.clone();
            auto.width = Length::Auto;
            self.min_content_width(node, &auto, depth)
        } else {
            self.min_content_width(node, style, depth)
        };
        let boxed = self.clamp_intrinsic(style, content);
        boxed + self.resolve_margins(style, 0.0).horizontal()
    }

    fn layout_grid(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        content: Rect,
        cb_height: Option<f32>,
        depth: u32,
        subgrid: Option<&SubgridCtx>,
    ) -> (Vec<LayoutBox>, f32) {
        // Items are laid out once to learn their natural heights and again at
        // their final grid position. Drop the first pass's text fragments so
        // the page does not paint ghost copies of every label.
        let pass_text_start = self.texts.len();
        let pass_image_start = self.images_out.len();
        let mut flow: Vec<FlexItem> = Vec::new();
        self.collect_flow_items(node, &mut flow, 0, false);
        let items: Vec<NodeId> = flow
            .into_iter()
            .filter_map(|item| match item {
                FlexItem::Node(n) => Some(n),
                FlexItem::Text(_) | FlexItem::Pseudo(_, _) => None,
            })
            .collect();
        let mut gap_x = style.column_gap.resolve_or(content.w, 0.0);
        let mut gap_y = style.row_gap.resolve_or(content.w, 0.0);
        let mut col_names = style.grid_column_lines.clone();
        let mut row_names = style.grid_row_lines.clone();
        let mut shared_col_sizes: Option<Vec<f32>> = None;
        let mut shared_row_sizes: Option<Vec<f32>> = None;
        let mut shared_col_tracks: Option<Vec<GridTrack>> = None;
        let mut shared_row_tracks: Option<Vec<GridTrack>> = None;
        let mut shared_rows_raw = false;
        if let Some(sg) = subgrid {
            if let Some(ax) = &sg.columns {
                gap_x = ax.gap;
                col_names = ax.line_names.clone();
                match &ax.tracks {
                    SubgridTracks::Resolved(sizes) => {
                        shared_col_sizes = Some(sizes.clone());
                        shared_col_tracks =
                            Some(sizes.iter().map(|s| GridTrack::Px(*s)).collect());
                    }
                    SubgridTracks::Raw(tracks) => {
                        shared_col_tracks = Some(tracks.clone());
                    }
                }
            }
            if let Some(ax) = &sg.rows {
                gap_y = ax.gap;
                row_names = ax.line_names.clone();
                match &ax.tracks {
                    SubgridTracks::Resolved(sizes) => {
                        shared_row_sizes = Some(sizes.clone());
                        shared_row_tracks =
                            Some(sizes.iter().map(|s| GridTrack::Px(*s)).collect());
                    }
                    SubgridTracks::Raw(tracks) => {
                        shared_rows_raw = true;
                        shared_row_tracks = Some(tracks.clone());
                    }
                }
            }
        }
        if items.is_empty() {
            let mut children = Vec::new();
            self.layout_out_of_flow_children(node, content, depth, &mut children);
            let used_h = shared_row_sizes
                .as_ref()
                .map(|s| {
                    s.iter().sum::<f32>()
                        + gap_y * s.len().saturating_sub(1) as f32
                })
                .unwrap_or(0.0);
            return (children, used_h);
        }
        let area_cols = style
            .grid_areas
            .iter()
            .map(|row| row.len())
            .max()
            .unwrap_or(0);
        let column_flow = matches!(
            style.grid_auto_flow,
            GridAutoFlow::Column | GridAutoFlow::ColumnDense
        );
        // `repeat(auto-fill|auto-fit, ...)` fills the container with as many
        // repetitions as fit (card grids). The repetition count uses each
        // track's fixed maximum when it has one (`minmax(100px, 200px)` counts
        // 200px tracks), otherwise its minimum (`minmax(100px, 1fr)` counts
        // 100px). Every inner track definition is preserved.
        let base_tracks = if let Some(shared) = &shared_col_tracks {
            if shared.is_empty() {
                vec![GridTrack::Auto]
            } else {
                shared.clone()
            }
        } else if style.grid_columns.is_empty() {
            if column_flow {
                Vec::new()
            } else if area_cols > 0 {
                // Columns implied by `grid-template-areas` are implicit `auto`
                // tracks, not equal `1fr` tracks: each is sized from its
                // items and leftover space is shared between them (MDN's
                // `"copy mandala"` header grid splits 589/412, not 500/500).
                vec![GridTrack::Auto; area_cols]
            } else {
                // No template columns: the implicit column is `auto` (with
                // stretch), so a spanning item can create a second auto column
                // and the free space splits between them like Chromium.
                vec![GridTrack::Auto]
            }
        } else {
            style.grid_columns.clone()
        };
        let mut tracks: Vec<GridTrack> = Vec::new();
        let mut auto_fit_ranges: Vec<(usize, usize)> = Vec::new();
        for t in &base_tracks {
            match t {
                GridTrack::AutoRepeat { tracks: inner, fit } => {
                    if inner.is_empty() {
                        tracks.push(GridTrack::Auto);
                        continue;
                    }
                    let mut per = gap_x * inner.len().saturating_sub(1) as f32;
                    per += inner
                        .iter()
                        .map(|it| {
                            if it.flex_factor().is_some() {
                                it.fixed_min(content.w)
                            } else {
                                it.bounded_max(content.w)
                                    .filter(|_| !matches!(
                                        it,
                                        GridTrack::Auto
                                            | GridTrack::MinContent
                                            | GridTrack::MaxContent
                                    ))
                                    .unwrap_or(0.0)
                            }
                        })
                        .sum::<f32>();
                    let count = if per > 0.5 {
                        (((content.w + gap_x) / (per + gap_x)).floor() as usize).clamp(1, 1000)
                    } else {
                        1
                    };
                    let start = tracks.len();
                    for _ in 0..count {
                        tracks.extend(inner.iter().cloned());
                    }
                    if *fit {
                        auto_fit_ranges.push((start, tracks.len()));
                    }
                }
                other => tracks.push(other.clone()),
            }
        }
        let mut ncols = tracks.len().max(1);
        let fixed: f32 = tracks
            .iter()
            .map(|t| t.fixed_min(content.w))
            .sum();
        // `minmax(X, 1fr)` is flexible too: its minimum is a floor, not a
        // fixed contribution to the track sum.
        let _fr_total: f32 = tracks
            .iter()
            .map(|t| t.flex_factor().unwrap_or(0.0))
            .sum();
        let remaining = (content.w - fixed - gap_x * (ncols.saturating_sub(1)) as f32).max(0.0);

        // Place items: named grid areas first, then explicit grid lines,
        // then row-major auto placement.
        struct Cell {
            item: NodeId,
            row: usize,
            col: usize,
            span: usize,
            row_span: usize,
        }
        let mut cells: Vec<Cell> = Vec::new();
        let mut occupied: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
        // Items with an automatic row: (item, column span, row span, the
        // column it is locked to, if any).
        let mut auto_items: Vec<(NodeId, usize, usize, Option<usize>)> = Vec::new();
        // Resolve every item's placement before placing any: the spec puts all
        // items with a definite row before items that only name a column, so
        // document order alone is wrong (MDN's homepage starts with a
        // column-only banner above a row-locked header).
        struct Staged {
            item: NodeId,
            row: Option<usize>,
            col: Option<usize>,
            span: usize,
            row_span: usize,
        }
        let explicit_rows = match &shared_row_tracks {
            Some(tracks) => tracks.len(),
            None => style.grid_rows.len(),
        }
        .max(1);
        let mut staged: Vec<Staged> = Vec::new();
        for item in &items {
            let cs = self.style_of(*item);
            if let Some(name) = &cs.grid_area {
                if let Some((r0, c0, r1, c1)) = area_bounds(&style.grid_areas, name) {
                    let span = c1 - c0 + 1;
                    let row_span = r1 - r0 + 1;
                    for rr in r0..(r0 + row_span) {
                        for cc in c0..(c0 + span) {
                            occupied.insert((rr, cc));
                        }
                    }
                    cells.push(Cell { item: *item, row: r0, col: c0, span, row_span });
                    continue;
                }
            }
            let start_row = row_line(
                &cs.grid_row_start,
                &row_names,
                explicit_rows,
                LineKind::Start,
            );
            let start_col = match &cs.grid_column_start {
                // A positive line beyond the explicit template still addresses
                // an implicit track, so do not clamp it back into the template.
                GridPlacement::Line(l) if *l > 0 => Some(*l as usize - 1),
                _ => column_line(&cs.grid_column_start, &col_names, ncols, LineKind::Start),
            };
            // The column span comes from the start (`span 2`) and from the end
            // (`2 / span 3`, `1 / -1`, or a named end line such as MDN's
            // `extended-full-end`).
            let mut span = match &cs.grid_column_start {
                GridPlacement::Span(n) => (*n as usize).max(1),
                _ => 1,
            };
            if let GridPlacement::Span(n) = &cs.grid_column_end {
                span = span.max(*n as usize);
            }
            let col0 = start_col.unwrap_or(0);
            if let GridPlacement::Line(l) = &cs.grid_column_end {
                if *l > 0 && (*l as usize - 1) > col0 {
                    span = span.max(*l as usize - 1 - col0);
                }
            } else if let Some(e) = column_line(
                &cs.grid_column_end,
                &col_names,
                ncols + 1,
                LineKind::End,
            ) {
                if e > col0 {
                    span = span.max(e - col0);
                }
            }
            // `grid-column: content` names the whole area: the shorthand's
            // automatic end line is the matching `-end` line, which is how MDN's
            // `grid-column: extended-full` spans the full grid.
            if matches!(cs.grid_column_end, GridPlacement::Auto) {
                if let GridPlacement::Named(name, occurrence) = &cs.grid_column_start {
                    if let Some(e) = named_line_index(
                        &col_names,
                        name,
                        *occurrence,
                        LineKind::End,
                    ) {
                        if e > col0 {
                            span = span.max(e - col0);
                        }
                    }
                }
            }
            let span = span.max(1);
            // Like columns, the row span can come from the start line
            // (`grid-row: span 2`, which leaves the end at `auto`).
            let mut row_span = match &cs.grid_row_start {
                GridPlacement::Span(n) => (*n as usize).max(1),
                _ => 1,
            };
            if let GridPlacement::Span(n) = &cs.grid_row_end {
                row_span = row_span.max(*n as usize);
            }
            if matches!(cs.grid_row_end, GridPlacement::Auto) {
                if let (Some(r), GridPlacement::Named(name, occurrence)) =
                    (start_row, &cs.grid_row_start)
                {
                    if let Some(e) = named_line_index(
                        &row_names,
                        name,
                        *occurrence,
                        LineKind::End,
                    ) {
                        if e > r {
                            row_span = row_span.max(e - r);
                        }
                    }
                }
            }
            if let Some(r) = start_row {
                if let Some(e) = row_line(
                    &cs.grid_row_end,
                    &row_names,
                    explicit_rows + 1,
                    LineKind::End,
                ) {
                    if e > r {
                        row_span = row_span.max(e - r);
                    }
                }
            }
            staged.push(Staged { item: *item, row: start_row, col: start_col, span, row_span });
        }
        // Definite row and column, then row-locked items, then column-locked
        // ones. A row-locked item takes the first free run of columns in its
        // row; column-locked items share one auto-placement cursor that only
        // moves forwards, so a later item never slips into a row an earlier
        // one skipped past.
        let mut cursor_row = 0usize;
        let mut cursor_col = 0usize;
        for phase in 0..3 {
            for s in &staged {
                let has_row = s.row.is_some();
                let has_col = s.col.is_some();
                // In row flow, column-locked items join the auto-placed ones
                // below: CSS Grid 8.5 places both in document order with one
                // cursor. Placing them first put the test page's
                // `.actions{grid-column:2}` buttons in row 1, above the
                // fields they belong to.
                let wanted = match phase {
                    0 => has_row && has_col,
                    1 => has_row && !has_col,
                    _ => !has_row && has_col && column_flow,
                };
                if !wanted {
                    continue;
                }
                let row = match s.row {
                    Some(r) => r,
                    None => {
                        let c0 = s.col.unwrap_or(0);
                        if c0 < cursor_col {
                            cursor_row += 1;
                        }
                        cursor_col = c0;
                        let mut r = cursor_row;
                        while (c0..c0 + s.span).any(|c| occupied.contains(&(r, c))) {
                            r += 1;
                        }
                        cursor_row = r;
                        r
                    }
                };
                let col = match s.col {
                    Some(c) => c,
                    // A row-locked item under `grid-auto-flow: column` takes the
                    // next column that is free in its rows, opening implicit
                    // columns as it goes. Clamping it to the explicit column
                    // count stacked GitHub's marquee cards on top of each other
                    // at x=0: every card is `grid-row: 1 / span 2` with no
                    // column, and the track declares no columns at all.
                    None if column_flow => {
                        let mut c = 0usize;
                        while (row..row + s.row_span)
                            .any(|r| (c..c + s.span).any(|cc| occupied.contains(&(r, cc))))
                        {
                            c += 1;
                        }
                        c
                    }
                    None => {
                        let mut c = 0usize;
                        while c + s.span <= ncols
                            && (c..c + s.span).any(|cc| occupied.contains(&(row, cc)))
                        {
                            c += 1;
                        }
                        c
                    }
                };
                // A full row leaves no room; keep the item inside the grid
                // rather than indexing past the last track. Column flow may
                // open new columns instead, so it keeps the column it found.
                let col = if column_flow {
                    col
                } else {
                    col.min(ncols.saturating_sub(s.span))
                };
                for rr in row..(row + s.row_span) {
                    for cc in col..(col + s.span) {
                        occupied.insert((rr, cc));
                    }
                }
                cells.push(Cell {
                    item: s.item,
                    row,
                    col,
                    span: s.span,
                    row_span: s.row_span,
                });
            }
        }
        for s in &staged {
            if s.row.is_none() && (s.col.is_none() || !column_flow) {
                auto_items.push((s.item, s.span, s.row_span.max(1), s.col));
            }
        }
        // Auto-placement starts at the first cell that is not taken by an
        // explicitly placed item. Without this, items with `col-start-2` and
        // rows skip ahead and their siblings end up crammed into a gutter
        // (Tailwind's homepage is built exactly this way).
        let flow_rows = style.grid_rows.len().max(1);
        let mut cursor_row = 0usize;
        let mut cursor_col = 0usize;
        // Every cell an item covers is taken, rows included: an item with
        // `grid-row-end: span 2` (MDN's footer link columns) keeps both rows,
        // and pushing it as one row lost the span altogether.
        for (item, span, row_span, locked_col) in auto_items {
            let fits = |occupied: &std::collections::HashSet<(usize, usize)>, r: usize, c: usize| {
                (0..row_span).all(|dr| (0..span).all(|dc| !occupied.contains(&(r + dr, c + dc))))
            };
            let take = |occupied: &mut std::collections::HashSet<(usize, usize)>, r: usize, c: usize| {
                for dr in 0..row_span {
                    for dc in 0..span {
                        occupied.insert((r + dr, c + dc));
                    }
                }
            };
            if column_flow {
                loop {
                    if cursor_row + row_span > flow_rows.max(row_span) {
                        cursor_row = 0;
                        cursor_col += 1;
                        continue;
                    }
                    if fits(&occupied, cursor_row, cursor_col) {
                        take(&mut occupied, cursor_row, cursor_col);
                        cells.push(Cell { item, row: cursor_row, col: cursor_col, span, row_span });
                        cursor_row += row_span;
                        if cursor_row >= flow_rows {
                            cursor_row = 0;
                            cursor_col += 1;
                        }
                        break;
                    }
                    cursor_row += 1;
                }
                continue;
            }
            if let Some(c0) = locked_col {
                // The cursor jumps to the item's column, moving to the next
                // row when that is behind it, then down past taken cells.
                if c0 < cursor_col {
                    cursor_row += 1;
                }
                while !fits(&occupied, cursor_row, c0) {
                    cursor_row += 1;
                }
                take(&mut occupied, cursor_row, c0);
                cells.push(Cell { item, row: cursor_row, col: c0, span, row_span });
                cursor_col = c0 + span;
                if cursor_col >= ncols {
                    cursor_col = 0;
                    cursor_row += 1;
                }
                continue;
            }
            loop {
                if cursor_col + span > ncols {
                    cursor_col = 0;
                    cursor_row += 1;
                    continue;
                }
                if fits(&occupied, cursor_row, cursor_col) {
                    take(&mut occupied, cursor_row, cursor_col);
                    cells.push(Cell { item, row: cursor_row, col: cursor_col, span, row_span });
                    cursor_col += span;
                    if cursor_col >= ncols {
                        cursor_col = 0;
                        cursor_row += 1;
                    }
                    break;
                }
                cursor_col += 1;
            }
        }
        if self.debug_grid && items.len() > 4 {
            eprintln!(
                "[grid] {:?} flow={:?} tracks={} cells={} content_w={:.1} cells_at={:?}",
                self.doc.attr(node, "class").unwrap_or(""),
                style.grid_auto_flow,
                tracks.len(),
                cells.len(),
                content.w,
                cells.iter().take(6).map(|c| (c.col, c.row)).collect::<Vec<_>>()
            );
        }
        let nrows = cells
            .iter()
            .map(|c| c.row + c.row_span)
            .max()
            .unwrap_or(style.grid_areas.len())
            .max(style.grid_areas.len())
            .max(style.grid_rows.len())
            .max(1);
        {
            // Items beyond the explicit grid create implicit columns, sized
            // from `grid-auto-columns`: column flow does it as it runs off the
            // end, and so does an item placed on a line past the template in
            // any flow (`grid-column: 3` in a one-column grid). Leaving those
            // out indexed past the track list and panicked on The Guardian.
            let need = cells.iter().map(|c| c.col + c.span).max().unwrap_or(1).max(1);
            // Implicit columns default to `auto`, not `1fr`: they are sized
            // from their items' max-content. `1fr` divided the leftover space
            // between them, so GitHub's marquee track (a `grid-auto-flow:
            // column` grid of 16 cards) laid every card on top of the others
            // at x=0 instead of running them off to the right.
            let auto_cols = if style.grid_auto_columns.is_empty() {
                vec![GridTrack::Auto]
            } else {
                style.grid_auto_columns.clone()
            };
            while tracks.len() < need {
                let extra = tracks.len().saturating_sub(style.grid_columns.len());
                tracks.push(auto_cols[extra % auto_cols.len()].clone());
            }
            ncols = tracks.len();
        }
        // `auto-fit` collapses every empty repeated track to zero. Removing
        // those tracks before track sizing keeps the gaps between the used
        // tracks correct; cells never span a removed track because spanning a
        // track marks it as used.
        if !auto_fit_ranges.is_empty() {
            let mut used = vec![false; tracks.len()];
            for c in &cells {
                for cc in c.col..(c.col + c.span).min(used.len()) {
                    used[cc] = true;
                }
            }
            let mut keep = vec![true; tracks.len()];
            for &(start, end) in &auto_fit_ranges {
                for idx in start..end.min(tracks.len()) {
                    if !used[idx] {
                        keep[idx] = false;
                    }
                }
            }
            if keep.iter().any(|k| !*k) {
                if !keep.iter().any(|k| *k) {
                    keep[0] = true;
                }
                let mut old_to_new = vec![0usize; tracks.len()];
                let mut new_tracks = Vec::with_capacity(tracks.len());
                for i in 0..tracks.len() {
                    if keep[i] {
                        old_to_new[i] = new_tracks.len();
                        new_tracks.push(tracks[i].clone());
                    }
                }
                for c in &mut cells {
                    if c.col < old_to_new.len() {
                        c.col = old_to_new[c.col];
                    }
                }
                tracks = new_tracks;
                ncols = tracks.len().max(1);
            }
        }
        // Re-derive the fixed/flexible totals for any implicit columns.
        let fixed: f32 = tracks
            .iter()
            .map(|t| t.fixed_min(content.w))
            .sum();
        let fr_total: f32 = tracks
            .iter()
            .map(|t| t.flex_factor().unwrap_or(0.0))
            .sum();

        // Track sizing. `min-content`/`auto` tracks take the minimum content
        // width of their items; fixed tracks shrink so those minima fit when
        // the sum exceeds the container (MediaWiki's article + appearance
        // columns rely on this).
        //
        // Keep a base size and a growth limit per track, as CSS Grid §11.4
        // defines them. Single-span items fill both; then spanning items
        // distribute space up to those limits and beyond them, so a max-content
        // column with a 150px item keeps its 150px while an empty max-content
        // sibling takes the rest (Chromium's space-to-tracks order).
        let mut base = vec![0.0f32; ncols];
        // `None` is an infinite growth limit. Intrinsic-max tracks only become
        // finite when a single-span item gives them one; an empty max-content
        // track stays infinite during spanning-item distribution and closes at
        // its base size afterwards.
        let mut growth: Vec<Option<f32>> = vec![None; ncols];
        let mut auto_min = vec![0.0f32; ncols];
        let mut auto_max = vec![0.0f32; ncols];
        for (i, t) in tracks.iter().enumerate() {
            match t {
                GridTrack::Px(v) => {
                    base[i] = *v;
                    growth[i] = Some(*v);
                }
                GridTrack::Percent(p) => {
                    let v = content.w * p / 100.0;
                    base[i] = v;
                    growth[i] = Some(v);
                }
                GridTrack::MinMax(a, b) => {
                    base[i] = *a;
                    growth[i] = Some((*b).max(*a));
                }
                GridTrack::MinMaxPct { .. } => {
                    let lo = t.fixed_min(content.w);
                    base[i] = lo;
                    growth[i] = Some(t.bounded_max(content.w).unwrap_or(lo));
                }
                GridTrack::MinMaxFlex { .. } => {
                    base[i] = t.fixed_min(content.w);
                }
                GridTrack::MinMaxIntrinsic { .. }
                | GridTrack::Auto
                | GridTrack::MinContent
                | GridTrack::MaxContent
                | GridTrack::Fr(_) => {
                    base[i] = t.fixed_min(content.w);
                }
                GridTrack::AutoRepeat { .. } => {}
            }
        }
        for cell in &cells {
            if cell.span != 1 {
                continue;
            }
            let i = cell.col;
            let Some(track) = tracks.get(i) else { continue };
            let is_flex = matches!(track, GridTrack::Fr(f) if *f > 0.0);
            let keyword_max = track.max_keyword();
            if keyword_max.is_none() && !is_flex {
                continue;
            }
            let cs = self.style_of(cell.item);
            // A bare `1fr` and `auto` track has an `auto` minimum, so its
            // base size is the item's automatic minimum contribution
            // (definite width, specified `min-width`, zero when an
            // auto-width item clips its overflow, plus horizontal margins);
            // `minmax(0, 1fr)` uses its explicit zero floor.
            let contribution = self.grid_item_auto_min(cell.item, &cs, depth + 1);
            if is_flex {
                base[i] = base[i].max(contribution);
                continue;
            }
            let kind = keyword_max.unwrap();
            let max_c = self.max_content_width(cell.item, &cs, depth + 1)
                .max(contribution);
            let fixed_min = track.fixed_min(content.w);
            match track {
                GridTrack::MaxContent => base[i] = base[i].max(max_c),
                GridTrack::MinMaxIntrinsic { auto_min: false, .. } => {
                    base[i] = base[i].max(fixed_min);
                }
                GridTrack::MinMaxIntrinsic { auto_min: true, .. } => {
                    base[i] = base[i].max(fixed_min).max(contribution);
                }
                _ => base[i] = base[i].max(contribution),
            }
            let limit = if kind == TrackKeyword::MinContent {
                contribution
            } else {
                max_c
            }
            .max(base[i]);
            growth[i] = Some(growth[i].map_or(limit, |g| g.max(limit)));
        }
        let max_span = cells.iter().map(|c| c.span).max().unwrap_or(1).min(ncols);
        for span_len in 2..=max_span {
            let batch: Vec<GridSpanItem> = cells
                .iter()
                .filter(|c| c.span == span_len)
                .filter_map(|cell| {
                    let end = (cell.col + cell.span).min(ncols);
                    if end <= cell.col + 1 {
                        return None;
                    }
                    // Items crossing a flexible track are handled after
                    // intrinsic sizing; do not grow fixed-side tracks here.
                    if tracks[cell.col..end]
                        .iter()
                        .any(|t| t.flex_factor().is_some())
                    {
                        return None;
                    }
                    let cs = self.style_of(cell.item);
                    let m = self.resolve_margins(&cs, content.w);
                    let contribution = (self.max_content_width(cell.item, &cs, depth + 1)
                        + m.horizontal())
                    .max(self.grid_item_auto_min(cell.item, &cs, depth + 1));
                    Some(GridSpanItem { col: cell.col, end, contribution })
                })
                .collect();
            if batch.is_empty() {
                continue;
            }
            // Intrinsic minimums: grow base sizes of tracks with an intrinsic
            // minimum, freezing at finite growth limits first and then sharing
            // any leftover among tracks with an intrinsic maximum.
            grid_distribute_span_batch(
                &tracks,
                &mut base,
                &mut growth,
                &|t| {
                    matches!(
                        t,
                        GridTrack::Auto
                            | GridTrack::MinContent
                            | GridTrack::MaxContent
                            | GridTrack::MinMaxIntrinsic { auto_min: true, .. }
                    )
                },
                &|t| t.max_keyword().is_some(),
                &batch,
                gap_x,
                false,
            );
            // Intrinsic maximums: grow growth limits of intrinsic-max tracks
            // to the span's max-content contribution. Empty/infinite tracks
            // absorb space first; leftover is shared equally by every
            // affected intrinsic-max track (Chromium also raises min-content
            // maximums here, not only max-content maximums).
            grid_distribute_span_batch(
                &tracks,
                &mut base,
                &mut growth,
                &|t| t.max_keyword().is_some(),
                &|t| t.max_keyword().is_some(),
                &batch,
                gap_x,
                true,
            );
        }
        // Any infinite growth limit closes at the base size (an empty track
        // or one reached only by spanning items).
        for i in 0..ncols {
            let g = growth[i].unwrap_or(base[i]).max(base[i]);
            auto_min[i] = base[i];
            auto_max[i] = g;
        }
        let gaps = gap_x * (ncols.saturating_sub(1)) as f32;
        let available = (content.w - gaps).max(0.0);
        let auto_total: f32 = (0..ncols)
            .filter(|i| tracks[*i].max_keyword().is_some())
            .map(|i| auto_min[i])
            .sum();
        let mut widths = vec![0.0f32; ncols];
        if fr_total > 0.0 {
            // CSS Grid track sizing maximizes the non-flexible tracks up to
            // their growth limits before the flexible (`fr`) tracks expand.
            // Giving a bounded `minmax(0, 48rem)` track its full maximum while
            // also handing the same free space to `fr` tracks double-counts it
            // and overflows the container (MDN's content column was 768px in a
            // 705px space, narrowing the body and losing 3,422px of height).
            for (i, t) in tracks.iter().enumerate() {
                widths[i] = match t {
                    GridTrack::Auto | GridTrack::MaxContent | GridTrack::MinContent => auto_min[i],
                    GridTrack::Fr(_) => auto_min[i],
                    GridTrack::AutoRepeat { .. } => 0.0,
                    GridTrack::MinMaxIntrinsic { .. } => {
                        t.fixed_min(content.w).max(auto_min[i])
                    }
                    other => other.fixed_min(content.w),
                };
            }
            let mut spare = (available - widths.iter().sum::<f32>()).max(0.0);
            // Grow finite minmax and auto tracks towards their maxima with
            // equal shares, freezing each at its limit, before flex tracks.
            while spare > 0.5 {
                let growable: Vec<usize> = tracks
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| match t {
                        GridTrack::Px(_) | GridTrack::Percent(_) | GridTrack::Fr(_) => false,
                        _ if t.bounded_max(content.w).is_some() => {
                            widths[*i] < t.bounded_max(content.w).unwrap() - 0.5
                        }
                        GridTrack::MinMaxIntrinsic { .. } => {
                            widths[*i] < auto_max[*i] - 0.5
                        }
                        GridTrack::Auto | GridTrack::MaxContent => {
                            widths[*i] < auto_max[*i] - 0.5
                        }
                        _ => false,
                    })
                    .map(|(i, _)| i)
                    .collect();
                if growable.is_empty() {
                    break;
                }
                let share = spare / growable.len() as f32;
                let mut added = 0.0f32;
                for i in growable {
                    let limit = tracks[i]
                        .bounded_max(content.w)
                        .unwrap_or(auto_max[i]);
                    let add = (limit - widths[i]).max(0.0).min(share);
                    widths[i] += add;
                    added += add;
                }
                if added <= 0.01 {
                    break;
                }
                spare -= added;
            }
            // Flexible tracks share the remaining space by finding one fr
            // size, not by adding a share on top of their minimum. A floor
            // larger than that fr size freezes the track at its floor and the
            // others are solved again (CSS Grid §12.7.1). Adding the share to
            // `minmax(100px, 1fr)` gave 250/150 instead of Chromium's 200/200;
            // MDN's `minmax(240px, 1fr)` correctly freezes at 240 and leaves
            // the trailing 1fr at 0.
            let flexes: Vec<(usize, f32)> = tracks
                .iter()
                .enumerate()
                .filter_map(|(i, t)| t.flex_factor().map(|f| (i, f)))
                .collect();
            let base: f32 = flexes.iter().map(|(i, _)| widths[*i]).sum();
            let mut remaining = spare + base;
            let mut active = flexes;
            loop {
                let factors: f32 = active.iter().map(|(_, f)| *f).sum();
                if active.is_empty() || factors <= 0.0 {
                    break;
                }
                let fr = remaining / factors;
                let (frozen, keep): (Vec<_>, Vec<_>) = active
                    .into_iter()
                    .partition(|(i, f)| widths[*i] > fr * *f + 0.01);
                if frozen.is_empty() {
                    for (i, f) in &keep {
                        widths[*i] = fr * *f;
                    }
                    break;
                }
                for (i, _) in &frozen {
                    remaining -= widths[*i];
                }
                active = keep;
            }
        } else {
            // Fixed tracks do not shrink on their own in CSS grid. Only a
            // separate auto/min-content column forces the fixed track to give
            // way (MediaWiki's article/appearance split relies on that); with
            // no such column, overflow is the correct behaviour.
            let has_minmax = tracks.iter().any(|t| {
                matches!(
                    t,
                    GridTrack::MinMax(_, _)
                        | GridTrack::MinMaxPct { .. }
                        | GridTrack::MinMaxFlex { .. }
                        | GridTrack::MinMaxIntrinsic { .. }
                )
            });
            let fixed_total = fixed;
            let scale = if !has_minmax && fixed_total > 0.0 && fixed_total + auto_total > available {
                ((available - auto_total).max(0.0)) / fixed_total
            } else {
                1.0
            };
            for (i, t) in tracks.iter().enumerate() {
                widths[i] = match t {
                    GridTrack::Px(_) | GridTrack::Percent(_) | GridTrack::MinMax(_, _)
                    | GridTrack::MinMaxPct { .. } | GridTrack::MinMaxFlex { .. } => {
                        t.fixed_min(content.w) * scale
                    }
                    GridTrack::MinMaxIntrinsic { .. } => {
                        t.fixed_min(content.w).max(auto_min[i])
                    }
                    _ => auto_min[i],
                };
            }
            let used: f32 = widths.iter().sum();
            let mut spare = (available - used).max(0.0);
            // Grow finite minmax tracks up to their maximum first: a
            // `minmax(0, 768px)` content column should absorb free space
            // before `minmax(15rem, 1fr)` side columns grow. Then share any
            // remaining space between the unbounded minmax columns.
            for (i, t) in tracks.iter().enumerate() {
                if matches!(
                    t,
                    GridTrack::Px(_)
                        | GridTrack::Percent(_)
                        | GridTrack::Auto
                        | GridTrack::MinContent
                        | GridTrack::MaxContent
                        | GridTrack::Fr(_)
                        | GridTrack::AutoRepeat { .. }
                ) {
                    continue;
                }
                if let Some(max) = t.bounded_max(content.w) {
                    let extra = (max - widths[i]).max(0.0).min(spare);
                    widths[i] += extra;
                    spare -= extra;
                }
            }
            let unbounded: Vec<usize> = tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| t.flex_factor().is_some())
                .map(|(i, _)| i)
                .collect();
            if !unbounded.is_empty() && spare > 0.5 {
                let share = spare / unbounded.len() as f32;
                for i in unbounded {
                    widths[i] += share;
                }
                spare = 0.0;
            }
            let is_auto = |t: &GridTrack| t.max_keyword().is_some();
            // Grow `auto` tracks towards their max-content size before any
            // spare space is shared out equally; only `Auto` and `max-content`
            // can grow past their minimum.
            while spare > 0.5 {
                let growable: Vec<usize> = tracks
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| {
                        is_auto(t)
                            && !matches!(**t, GridTrack::MinContent)
                            && auto_max[*i] - widths[*i] > 0.5
                    })
                    .map(|(i, _)| i)
                    .collect();
                if growable.is_empty() {
                    break;
                }
                let share = spare / growable.len() as f32;
                let mut added = 0.0f32;
                for i in growable {
                    let add = (auto_max[i] - widths[i]).min(share);
                    widths[i] += add;
                    added += add;
                }
                if added <= 0.01 {
                    break;
                }
                spare -= added;
            }
            // "Stretch auto tracks" only touches tracks whose max sizing
            // function is `auto`: `min-content` and `max-content` are fixed at
            // their content size, so MDN's `auto max-content` ad grid keeps
            // its 24px note column and gives the rest to the banner.
            let stretchy = |t: &GridTrack| t.max_keyword() == Some(TrackKeyword::Auto);
            let auto_count = tracks.iter().filter(|t| stretchy(t)).count();
            if auto_count > 0 && spare > 0.5 {
                for (i, t) in tracks.iter().enumerate() {
                    if stretchy(t) {
                        widths[i] += spare / auto_count as f32;
                    }
                }
            }
        }
        let _ = remaining;
        if let Some(sizes) = &shared_col_sizes {
            if widths.len() < sizes.len() {
                widths.resize(sizes.len(), 0.0);
                ncols = sizes.len();
            }
            for (i, size) in sizes.iter().enumerate() {
                if i < widths.len() {
                    widths[i] = *size;
                }
            }
        }
        // ---- rows ---------------------------------------------------------
        let auto_rows = if style.grid_auto_rows.is_empty() {
            vec![GridTrack::Auto]
        } else {
            style.grid_auto_rows.clone()
        };
        let row_track = |r: usize| -> GridTrack {
            if let Some(tracks) = &shared_row_tracks {
                return tracks.get(r).cloned().unwrap_or(GridTrack::Auto);
            }
            match style.grid_rows.get(r) {
                Some(t) => t.clone(),
                None => {
                    let extra = r.saturating_sub(style.grid_rows.len());
                    auto_rows[extra % auto_rows.len()].clone()
                }
            }
        };
        let parent_raw_rows: Vec<GridTrack> = (0..nrows).map(row_track).collect();
        let definite_height = if content.h > 0.5 { Some(content.h) } else { None };
        // Measure items at their natural size first: auto rows size to the
        // tallest item, and stretch alignment happens once rows are known.
        let mut laid: Vec<Option<LayoutBox>> = vec![None; cells.len()];
        let mut natural_h = vec![0.0f32; cells.len()];
        let mut subgrid_parts: Vec<Option<Vec<f32>>> = vec![None; cells.len()];
        let mut row_subgrid_cells = vec![false; cells.len()];
        for (i, cell) in cells.iter().enumerate() {
            let width: f32 = (cell.col..(cell.col + cell.span).min(ncols))
                .map(|c| widths[c])
                .sum::<f32>()
                + gap_x * (cell.span.saturating_sub(1)) as f32;
            let cs = self.style_of(cell.item);
            // Percentage widths, padding and margins of a grid item resolve
            // against its grid area, not the whole grid container. Using the
            // container width made `width: 100%` panels twice their track and
            // their `aspect-ratio` heights came from the container too.
            let m = self.resolve_margins(&cs, width);
            let pad_h = cs.padding.to_edges(width).horizontal()
                + cs.border_edges_width().horizontal();
            let justify = if cs.justify_self != Align::Auto {
                cs.justify_self
            } else {
                style.justify_items
            };
            // Stretching fills the track; any other alignment uses the item's
            // own width, falling back to fit-content.
            // An `auto` inline margin turns stretching off for that axis
            // (CSS Grid §11.2): the item is fit-content and the margin takes
            // the free space instead.
            let inline_auto_margin =
                matches!(cs.margin.left, Length::Auto) || matches!(cs.margin.right, Length::Auto);
            let natural_w = if justify == Align::Stretch
                && !inline_auto_margin
                && cs.width.resolve(width).is_none()
                && !cs.width.is_intrinsic()
            {
                (width - m.horizontal()).max(0.0)
            } else if let Some(w) = cs.width.resolve(width) {
                if cs.box_sizing == BoxSizing::BorderBox { w } else { w + pad_h }
            } else {
                let avail = (width - m.horizontal()).max(0.0);
                self.max_content_width(cell.item, &cs, depth + 1).min(avail)
            };
            let forced_w = natural_w.max(0.0);
            let x = content.x + widths[..cell.col].iter().sum::<f32>() + gap_x * cell.col as f32;
            let col_span_sg = cell.span.min(ncols.saturating_sub(cell.col)).max(1);
            let row_span_sg = cell.row_span.min(nrows.saturating_sub(cell.row)).max(1);
            let sg_ctx = build_subgrid_context(
                &cs,
                &col_names,
                &row_names,
                &widths,
                cell.col,
                col_span_sg,
                None,
                Some(&parent_raw_rows),
                cell.row,
                row_span_sg,
                gap_x,
                gap_y,
            );
            self.pending_subgrid = sg_ctx;
            self.suppress_auto_margins = true;
            let b = self.layout_element(
                cell.item,
                None,
                x,
                content.y,
                width,
                cb_height,
                Some(forced_w),
                None,
                kind_for(&cs, self.doc.tag_name(cell.item)),
                depth + 1,
            );
            self.pending_subgrid = None;
            row_subgrid_cells[i] = cs.grid_subgrid_rows;
            if cs.grid_subgrid_rows {
                subgrid_parts[i] = self.subgrid_row_results.remove(&cell.item);
            }
            natural_h[i] = b.rect.h + m.vertical();
            laid[i] = Some(b);
        }

        let fixed_shared_rows = shared_row_sizes.is_some();
        let mut row_heights = if let Some(sizes) = &shared_row_sizes {
            let mut heights = vec![0.0f32; nrows];
            for (r, h) in heights.iter_mut().enumerate() {
                *h = sizes.get(r).copied().unwrap_or(0.0);
            }
            heights
        } else {
            vec![0.0f32; nrows]
        };
        let mut fixed_rows = 0.0f32;
        let mut fr_rows = 0.0f32;
        let row_basis = definite_height.unwrap_or(0.0);
        let cyclic_rows = !fixed_shared_rows
            && definite_height.is_none()
            && (0..nrows).any(|r| {
                matches!(
                    row_track(r),
                    GridTrack::Percent(_) | GridTrack::MinMaxPct { .. }
                )
            });
        if !fixed_shared_rows {
            for r in 0..nrows {
                let track = row_track(r);
                match &track {
                    GridTrack::Px(v) => {
                        row_heights[r] = *v;
                        fixed_rows += *v;
                    }
                    GridTrack::Percent(p) => {
                        if !cyclic_rows {
                            let v = definite_height.map(|h| h * p / 100.0).unwrap_or(0.0);
                            row_heights[r] = v;
                            fixed_rows += v;
                        }
                    }
                    GridTrack::MinMax(min, max) if max.is_finite() => {
                        let v = max.max(*min);
                        row_heights[r] = v;
                        fixed_rows += v;
                    }
                    GridTrack::MinMaxPct { .. } => {
                        if cyclic_rows {
                            row_heights[r] = track.fixed_min(0.0);
                        } else {
                            let v = track.bounded_max(row_basis).unwrap_or(0.0);
                            row_heights[r] = v;
                            fixed_rows += v;
                        }
                    }
                    GridTrack::MinMaxIntrinsic { .. } => {
                        row_heights[r] = track.fixed_min(row_basis);
                    }
                    GridTrack::Fr(f) => fr_rows += *f,
                    GridTrack::MinMaxFlex { flex, .. } => fr_rows += *flex,
                    GridTrack::MinMax(_, _) => fr_rows += 1.0,
                    _ => {}
                }
            }
        }
        // A row-subgrid measures its own items against the parent's raw row
        // tracks; fold those per-row heights into the parent's rows.
        for (i, part) in subgrid_parts.iter().enumerate() {
            if let Some(heights) = part {
                for (j, height) in heights.iter().enumerate() {
                    let r = cells[i].row + j;
                    if r < nrows {
                        row_heights[r] = row_heights[r].max(*height);
                    }
                }
            }
        }
        for (i, cell) in cells.iter().enumerate() {
            if row_subgrid_cells[i] || cell.row_span != 1 {
                continue;
            }
            // A fixed track keeps its size and lets its items overflow it;
            // only an `auto`-sized row is grown to fit the tallest item.
            let grows = match row_track(cell.row) {
                GridTrack::Auto | GridTrack::MinContent | GridTrack::MaxContent => true,
                GridTrack::MinMax(_, m) => !m.is_finite(),
                GridTrack::MinMaxIntrinsic { .. } => true,
                GridTrack::Percent(_) | GridTrack::MinMaxPct { .. } => cyclic_rows,
                // A flexible row in a grid whose own height is indefinite is
                // sized from its content (the container grows to fit it); with
                // a definite height the tracks split that height instead and
                // their items may overflow.
                GridTrack::Fr(_) | GridTrack::MinMaxFlex { .. } => definite_height.is_none(),
                _ => false,
            };
            if grows {
                row_heights[cell.row] = row_heights[cell.row].max(natural_h[i]);
            }
        }
        if !fixed_shared_rows && definite_height.is_none() && fr_rows > 0.0 {
            // CSS Grid 12.7.1 with no free space to distribute: every flexible
            // row takes the same flex fraction, so the row needing the most
            // pixels per `fr` decides the height of all of them (`1fr 2fr`
            // with 30px and 10px of content is 30px and 60px, not 30 and 10).
            let mut fraction = 0.0f32;
            for r in 0..nrows {
                match row_track(r) {
                    GridTrack::Fr(f) if f > 0.0 => {
                        fraction = fraction.max(row_heights[r] / f);
                    }
                    GridTrack::MinMaxFlex { min_px, min_pct, flex, .. } if flex > 0.0 => {
                        let floor = min_px + row_basis * min_pct / 100.0;
                        fraction = fraction.max(row_heights[r].max(floor) / flex);
                    }
                    GridTrack::MinMax(min, max) if !max.is_finite() => {
                        fraction = fraction.max(row_heights[r].max(min));
                    }
                    _ => {}
                }
            }
            for r in 0..nrows {
                match row_track(r) {
                    GridTrack::Fr(f) => row_heights[r] = fraction * f,
                    GridTrack::MinMaxFlex { min_px, min_pct, flex, .. } => {
                        let floor = min_px + row_basis * min_pct / 100.0;
                        row_heights[r] = (fraction * flex).max(floor);
                    }
                    GridTrack::MinMax(min, max) if !max.is_finite() => {
                        row_heights[r] = fraction.max(min);
                    }
                    _ => {}
                }
            }
        }
        if !fixed_shared_rows {
            if let Some(total) = definite_height {
                if fr_rows > 0.0 {
                    let gaps_y = gap_y * nrows.saturating_sub(1) as f32;
                    let rem = (total - fixed_rows - gaps_y).max(0.0);
                    for r in 0..nrows {
                        match row_track(r) {
                            GridTrack::Fr(f) => row_heights[r] = rem * f / fr_rows,
                            GridTrack::MinMaxFlex { min_px, min_pct, flex, .. } => {
                                let floor = min_px + row_basis * min_pct / 100.0;
                                row_heights[r] = (rem * flex / fr_rows).max(floor);
                            }
                            GridTrack::MinMax(min, max) if !max.is_finite() => {
                                row_heights[r] = (rem / fr_rows).max(min);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        // An item spanning several rows shares the height it still needs
        // equally between the intrinsically sized rows it covers (CSS Grid
        // §11.5.3), narrower spans first. Piling it all onto the last row put
        // MDN's footer social icons 120px below their intro block.
        let mut spanning: Vec<usize> = (0..cells.len())
            .filter(|i| !fixed_shared_rows && !row_subgrid_cells[*i] && cells[*i].row_span > 1)
            .collect();
        spanning.sort_by_key(|i| cells[*i].row_span);
        for i in spanning {
            let cell = &cells[i];
            let need = natural_h[i];
            let rows: Vec<usize> = (cell.row..(cell.row + cell.row_span).min(nrows)).collect();
            let have: f32 = rows.iter().map(|r| row_heights[*r]).sum::<f32>()
                + gap_y * (cell.row_span.saturating_sub(1)) as f32;
            if need <= have || rows.is_empty() {
                continue;
            }
            let growable: Vec<usize> = rows
                .iter()
                .copied()
                .filter(|r| {
                    let t = row_track(*r);
                    matches!(t, GridTrack::Auto | GridTrack::MinContent | GridTrack::MaxContent)
                        || t.max_keyword().is_some()
                        || (cyclic_rows
                            && matches!(t, GridTrack::Percent(_) | GridTrack::MinMaxPct { .. }))
                })
                .collect();
            if growable.is_empty() {
                let last = *rows.last().unwrap();
                row_heights[last] += need - have;
            } else {
                let share = (need - have) / growable.len() as f32;
                for r in growable {
                    row_heights[r] += share;
                }
            }
        }
        if cyclic_rows {
            // Percentage rows in an auto-height grid are cyclic: their
            // percentages resolve against the grid's final content height.
            // First size non-percentage rows (including flexible rows) from
            // the content to find that height, then resolve percentages and
            // redistribute the remaining height to flexible rows.
            let gaps_y = gap_y * nrows.saturating_sub(1) as f32;
            let total = (row_heights.iter().sum::<f32>() + gaps_y).max(0.0);
            for r in 0..nrows {
                let track = row_track(r);
                match track {
                    GridTrack::Percent(p) => {
                        row_heights[r] = total * p / 100.0;
                    }
                    GridTrack::MinMaxPct { .. } => {
                        let lo = track.fixed_min(total);
                        let hi = track.bounded_max(total).unwrap_or(lo);
                        row_heights[r] = hi.max(lo);
                    }
                    _ => {}
                }
            }
            let flexes: Vec<(usize, f32)> = (0..nrows)
                .filter_map(|r| {
                    row_track(r)
                        .flex_factor()
                        .filter(|f| *f > 0.0)
                        .map(|f| (r, f))
                })
                .collect();
            if !flexes.is_empty() {
                let nonflex: f32 = (0..nrows)
                    .filter(|r| row_track(*r).flex_factor().is_none())
                    .map(|r| row_heights[r])
                    .sum();
                let mut remaining = (total - gaps_y - nonflex).max(0.0);
                let mut active = flexes;
                loop {
                    let factors: f32 = active.iter().map(|(_, f)| *f).sum();
                    if active.is_empty() || factors <= 0.0 {
                        break;
                    }
                    let fr = remaining / factors;
                    let (frozen, keep): (Vec<_>, Vec<_>) = active
                        .into_iter()
                        .partition(|(r, f)| {
                            row_track(*r).fixed_min(total) > fr * *f + 0.01
                        });
                    if frozen.is_empty() {
                        for (r, f) in &keep {
                            row_heights[*r] = fr * *f;
                        }
                        break;
                    }
                    for (r, _) in &frozen {
                        let floor = row_track(*r).fixed_min(total);
                        row_heights[*r] = floor;
                        remaining -= floor;
                    }
                    active = keep;
                }
            }
        }
        if subgrid.is_none() {
            self.grid_tracks_out.insert(
                node,
                GridTracks { columns: widths.clone(), rows: row_heights.clone() },
            );
        }
        let mut row_offsets = vec![content.y; nrows];
        for r in 1..nrows {
            row_offsets[r] = row_offsets[r - 1] + row_heights[r - 1] + gap_y;
        }

        self.discard_since(pass_text_start, pass_image_start);
        let mut children = Vec::new();
        // Border-box height each item actually ended up with, used below to
        // keep an `auto` row at least as tall as the items in it.
        let mut final_h = vec![0.0f32; cells.len()];
        for (i, cell) in cells.iter().enumerate() {
            let Some(natural) = laid[i].take() else { continue };
            let cs = self.style_of(cell.item);
            let m = self.resolve_margins(&cs, content.w);
            let _pad_h = cs.padding.to_edges(content.w).horizontal()
                + cs.border_edges_width().horizontal();
            let track_w: f32 = (cell.col..(cell.col + cell.span).min(ncols))
                .map(|c| widths[c])
                .sum::<f32>()
                + gap_x * (cell.span.saturating_sub(1)) as f32;
            let track_h: f32 = (cell.row..(cell.row + cell.row_span).min(nrows))
                .map(|r| row_heights[r])
                .sum::<f32>()
                + gap_y * (cell.row_span.saturating_sub(1)) as f32;
            let align = if cs.align_self != Align::Auto { cs.align_self } else { style.align_items };
            let justify =
                if cs.justify_self != Align::Auto { cs.justify_self } else { style.justify_items };
            let (ml_auto, mr_auto) =
                (matches!(cs.margin.left, Length::Auto), matches!(cs.margin.right, Length::Auto));
            let (mt_auto, mb_auto) =
                (matches!(cs.margin.top, Length::Auto), matches!(cs.margin.bottom, Length::Auto));
            let stretch_w = justify == Align::Stretch
                && !(ml_auto || mr_auto)
                && cs.width.resolve(track_w).is_none()
                && !cs.width.is_intrinsic();
            let stretch_h = align == Align::Stretch
                && !(mt_auto || mb_auto)
                && cs.height.resolve(track_h).is_none();
            let want_w = if stretch_w {
                (track_w - m.horizontal()).max(0.0)
            } else {
                natural.rect.w
            };
            let want_h = if stretch_h {
                (track_h - m.vertical()).max(0.0)
            } else {
                natural.rect.h
            };
            let free_w = (track_w - want_w - m.horizontal()).max(0.0);
            let free_h = (track_h - want_h - m.vertical()).max(0.0);
            // Auto margins absorb the free space before any alignment does:
            // MDN's ad note (`margin: 0 0 auto auto`) sits top-right of its
            // grid area at its own 24x13 size.
            let off_x = match (ml_auto, mr_auto) {
                (true, true) => free_w / 2.0,
                (true, false) => free_w,
                (false, true) => 0.0,
                _ => match justify {
                    Align::Center => free_w / 2.0,
                    Align::End => free_w,
                    _ => 0.0,
                },
            };
            let off_y = match (mt_auto, mb_auto) {
                (true, true) => free_h / 2.0,
                (true, false) => free_h,
                (false, true) => 0.0,
                _ => match align {
                    Align::Center => free_h / 2.0,
                    Align::End => free_h,
                    _ => 0.0,
                },
            };
            let x = content.x
                + widths[..cell.col].iter().sum::<f32>()
                + gap_x * cell.col as f32
                + off_x;
            let y = row_offsets[cell.row] + off_y;
            let forced_w = want_w.max(0.0);
            // `want_h` is the stretched border-box height of the grid area;
            // `layout_element` removes the padding and border itself.
            let forced_h = want_h.max(0.0);
            let col_span_sg = cell.span.min(ncols.saturating_sub(cell.col)).max(1);
            let row_span_sg = cell.row_span.min(nrows.saturating_sub(cell.row)).max(1);
            let sg_ctx = build_subgrid_context(
                &cs,
                &col_names,
                &row_names,
                &widths,
                cell.col,
                col_span_sg,
                Some(&row_heights),
                None,
                cell.row,
                row_span_sg,
                gap_x,
                gap_y,
            );
            self.pending_subgrid = sg_ctx;
            self.suppress_auto_margins = true;
            let b = self.layout_element(
                cell.item,
                None,
                x,
                y,
                track_w,
                cb_height,
                Some(forced_w),
                Some(forced_h),
                kind_for(&cs, self.doc.tag_name(cell.item)),
                depth + 1,
            );
            self.pending_subgrid = None;
            final_h[i] = b.rect.h + m.vertical();
            children.push(b);
        }
        // Row sizing above used the first pass's heights. An item that needs
        // more room at its final width (its content wrapped more than the
        // measurement predicted) grows its `auto` row, and everything below
        // moves down with it. Without this the grid container was shorter than
        // its own items (GitHub's footer columns overflowed their grid by
        // 225px and the whole column read as a 481px box around 706px of
        // links).
        let mut grew = false;
        for (i, cell) in cells.iter().enumerate() {
            if cell.row_span > 1 {
                continue;
            }
            let auto_row = matches!(
                row_track(cell.row),
                GridTrack::Auto | GridTrack::MinContent | GridTrack::MaxContent
            );
            if auto_row && final_h[i] > row_heights[cell.row] + 0.01 {
                row_heights[cell.row] = final_h[i];
                grew = true;
            }
        }
        if grew {
            let mut grown_offsets = vec![content.y; nrows];
            for r in 1..nrows {
                grown_offsets[r] = grown_offsets[r - 1] + row_heights[r - 1] + gap_y;
            }
            for (i, cell) in cells.iter().enumerate() {
                let dy = grown_offsets[cell.row] - row_offsets[cell.row];
                if dy.abs() > 0.001 {
                    let text_start = self.texts.len();
                    let image_start = self.images_out.len();
                    self.translate_subtree(&mut children[i], 0.0, dy, text_start, image_start);
                }
            }
            row_offsets = grown_offsets;
        }
        if shared_rows_raw {
            self.subgrid_row_results.insert(node, row_heights.clone());
        }
        let used_h = row_offsets
            .last()
            .map(|y| y + row_heights.last().copied().unwrap_or(0.0))
            .unwrap_or(content.y)
            - content.y;
        // Positioned children take no part in grid layout, but they still
        // generate boxes; without this pass a grid's absolute badges and
        // `::before` icons never existed.
        self.layout_out_of_flow_children(node, content, depth, &mut children);
        (children, used_h)
    }

    /// Children of a flex or grid container that are outside its flow:
    /// absolutely positioned elements and positioned `::before`/`::after`
    /// boxes. They still get a box even when the container's in-flow part is
    /// empty, which is why the empty-container paths call this before returning.
    fn layout_out_of_flow_children(
        &mut self,
        node: NodeId,
        content: Rect,
        depth: u32,
        children: &mut Vec<LayoutBox>,
    ) {
        let doc = self.doc;
        let rendered = doc.rendered_children_slice(node);
        let mut flat_buf: Vec<NodeId> = Vec::new();
        let flow_kids: &[NodeId] = if rendered
            .iter()
            .any(|c| doc.is_element(*c) && self.style_of(*c).display == Display::Contents)
        {
            self.flatten_contents(node, &mut flat_buf, 0);
            &flat_buf
        } else {
            rendered
        };
        for child in flow_kids.iter().copied() {
            if !self.doc.is_element(child) {
                continue;
            }
            let cs = self.style_of(child);
            if cs.display == Display::None || !cs.position.is_out_of_flow() {
                continue;
            }
            let cb = self.containing_block();
            let mut static_y = content.y;
            children.push(self.layout_absolute(child, None, &cs, cb, &mut static_y, content, depth));
        }
        for p in [PseudoElement::Before, PseudoElement::After] {
            if !self.pseudo_out_of_flow(node, p) {
                continue;
            }
            let Some(ps) = self.styles.pseudo_style_rc(node, p) else {
                continue;
            };
            let cb = self.containing_block();
            let mut static_y = content.y;
            children.push(self.layout_absolute(node, Some(p), &ps, cb, &mut static_y, content, depth));
        }
    }

    // ---- tables ----------------------------------------------------------

    fn layout_table(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        content: Rect,
        depth: u32,
    ) -> (Vec<LayoutBox>, f32, Vec<CollapsedEdge>) {
        let spacing = if style.border_collapse { 0.0 } else { style.border_spacing };
        let table_rows = self.table_rows(node);
        let rows: &[(Option<NodeId>, Vec<NodeId>)] = &table_rows.rows;
        let captions: &[NodeId] = &table_rows.captions;
        if rows.is_empty() {
            self.table_geometry.remove(&node);
            // `display: table` is used for non-table markup too (MediaWiki
            // thumbnails wrap images in a `<figure>`), so fall back to normal
            // flow layout and keep the child boxes.
            let (kids, h, _, _) =
                self.layout_flow(node, style, content, None, depth, false, false, true);
            return (kids, h, Vec::new());
        }
        let ncols = rows
            .iter()
            .map(|(_, cells)| cells.iter().map(|c| self.colspan(*c)).sum::<usize>())
            .max()
            .unwrap_or(1)
            .max(1);
        let border = style.border_edges_width();
        let padding = style.padding.to_edges(content.w);
        let table_border_x = content.x - padding.left - border.left;
        let table_border_y = content.y - padding.top - border.top;
        let table_border_box_w = content.w + padding.horizontal() + border.horizontal();
        // Border-collapse and border-spacing are mutually exclusive. In a
        // collapsed table the cell grid spans the table's border box minus one
        // half-edge at each outer side, and each cell owns half of every edge
        // it touches. This is the geometry Chromium reports: a 736px table with
        // 1px borders has 735px of cells starting at x=0.5.
        let collapse = if style.border_collapse {
            Some(self.collapse_model(style, &rows, ncols))
        } else {
            None
        };
        let outer_half = collapse
            .as_ref()
            .map(|m| (m.v_width[0] + m.v_width[ncols]) / 2.0)
            .unwrap_or(0.0);
        let avail = if collapse.is_some() {
            (table_border_box_w - outer_half).max(0.0)
        } else {
            (content.w - spacing * (ncols + 1) as f32).max(0.0)
        };
        let cell_rows = self.table_cell_grid(&rows, ncols);
        let cells: Vec<TableCellPos> = cell_rows.iter().flatten().copied().collect();
        let col_w = if style.table_layout == TableLayout::Fixed {
            self.table_fixed_column_widths(node, &rows, ncols, avail)
        } else {
            let (min_w, max_w, fixed, pct) = self.table_column_sizes(
                &cells,
                ncols,
                avail,
                collapse.as_ref().map(|m| m.v_width.as_slice()),
            );
            let mut col_w = vec![0.0f32; ncols];
            let mut pinned = 0.0f32;
            let mut free: Vec<usize> = Vec::new();
            for i in 0..ncols {
                if let Some(p) = pct[i] {
                    // A percentage column is a share of the table's cell grid;
                    // its minimum still wins when the table is too narrow.
                    col_w[i] = (p * avail).max(min_w[i]);
                    pinned += col_w[i];
                } else if let Some(fixed_w) = fixed[i] {
                    col_w[i] = fixed_w.max(min_w[i]);
                    pinned += col_w[i];
                } else {
                    free.push(i);
                }
            }
            let free_avail = (avail - pinned).max(0.0);
            let sum_min: f32 = free.iter().map(|i| min_w[*i]).sum();
            let sum_max: f32 = free.iter().map(|i| max_w[*i]).sum();
            if free.is_empty() {
                // Every column has a definite width; the table is as wide as them.
            } else if free_avail <= sum_min {
                for i in &free {
                    col_w[*i] = min_w[*i];
                }
            } else if free_avail >= sum_max {
                // Surplus width is shared in proportion to each column's preferred
                // width (CSS 2.1 17.5.2.2), so a narrow rank column stays narrow
                // instead of growing to a third of Hacker News' page.
                let extra = free_avail - sum_max;
                for i in &free {
                    let share = if sum_max > 0.0 {
                        extra * max_w[*i] / sum_max
                    } else {
                        extra / free.len() as f32
                    };
                    col_w[*i] = max_w[*i] + share;
                }
            } else {
                let need = sum_max - free_avail;
                let slack_total: f32 = free.iter().map(|i| max_w[*i] - min_w[*i]).sum();
                for i in &free {
                    let slack = max_w[*i] - min_w[*i];
                    let cut = if slack_total > 0.0 {
                        need * slack / slack_total
                    } else {
                        need / free.len() as f32
                    };
                    col_w[*i] = (max_w[*i] - cut).max(min_w[*i]);
                }
            }
            // A percentage column is a share of the table's cell grid, but a
            // table can ask for more than it has: Wikipedia's navbox has a
            // 298 px group column plus a `width:100%` list column, so the
            // columns added up to 1266 px inside a 968 px table. Browsers keep
            // the table's width and shrink the percentage columns into what is
            // left, never below their min-content width. Without this the
            // 968 px table laid its row out 1266 px wide and the page grew a
            // 270 px horizontal scrollbar.
            let total: f32 = col_w.iter().sum();
            if total > avail + 0.01 {
                let slack: f32 = (0..ncols)
                    .filter(|i| pct[*i].is_some())
                    .map(|i| (col_w[i] - min_w[i]).max(0.0))
                    .sum();
                if slack > 0.0 {
                    let mut excess = total - avail;
                    for i in 0..ncols {
                        if pct[i].is_none() {
                            continue;
                        }
                        let room = (col_w[i] - min_w[i]).max(0.0);
                        let cut = (excess * room / slack).min(room);
                        col_w[i] -= cut;
                        excess -= cut;
                    }
                }
            }
            if std::env::var_os("VEYRA_TABLE_DEBUG").is_some() {
                eprintln!(
                    "VEYRA-TABLE id={:?} avail={avail:.1} min={min_w:?} max={max_w:?} w={col_w:?}",
                    self.doc.attr(node, "id")
                );
            }
            col_w
        };
        self.table_geometry.insert(
            node,
            TableGeometry {
                col_w: col_w.clone(),
                spacing,
                collapse: collapse.is_some(),
                v_width: collapse
                    .as_ref()
                    .map(|m| m.v_width.clone())
                    .unwrap_or_default(),
            },
        );
        let mut children = Vec::new();
        let mut y = if let Some(m) = &collapse {
            table_border_y + m.h_line[0].width / 2.0
        } else {
            content.y + spacing
        };
        let mut caption_h = 0.0;
        for cap in captions.iter().copied() {
            let b = self.layout_element(
                cap, None, content.x, y, content.w, None, None, None,
                LayoutKind::TableCaption, depth + 1,
            );
            caption_h += b.rect.h;
            y += b.rect.h;
            children.push(b);
        }
        let row_start_y = y;
        let row_count = rows.len();
        let mut row_heights: Vec<f32>;
        let mut row_tops: Vec<f32>;
        // The row cache is off for the whole table when any cell has
        // rowspan > 1. A rowspan="0" cell is clamped to the remaining rows, so
        // it also lands here unless it starts on the last row. A spanning
        // cell's used height is the max of its content and the rows it covers,
        // and its vertical-align is resolved against that combined box. The
        // row cache stores one row's cells and height in isolation, keyed
        // without the heights or alignment of the rows above and below.
        // Replaying such a row would use a stale row height and put the
        // spanning cell's content at the wrong y. Tables whose cells all have
        // rowspan=1 keep the cache; the whole-grid path below is the fallback
        // for the rowspan case. VEYRA_NO_ROW_CACHE turns the cache off so the
        // same build can be compared with and without it.
        let row_cache_on = row_count > 0
            && cells.iter().all(|c| c.rowspan == 1)
            && std::env::var_os("VEYRA_NO_ROW_CACHE").is_none();
        if row_cache_on {
            row_heights = vec![0.0f32; row_count];
            row_tops = Vec::with_capacity(row_count);
            let mut row_y = row_start_y;
            for (ri, (row_node, _)) in rows.iter().enumerate() {
                row_tops.push(row_y);
                let row_cells: Vec<&TableCellPos> =
                    cells.iter().filter(|p| p.row == ri).collect();
                let rs = match row_node {
                    Some(n) => self.style_of(*n),
                    None => Rc::new(ComputedStyle::initial()),
                };
                let border_ctx: Vec<f32> = match &collapse {
                    Some(m) => {
                        let mut v = Vec::with_capacity(row_cells.len() * 4);
                        for pos in &row_cells {
                            let span = pos.colspan;
                            v.push(m.h_line[pos.row].width / 2.0);
                            v.push(m.row_v[pos.row][pos.col + span].width / 2.0);
                            v.push(m.h_line[(pos.row + 1).min(row_count)].width / 2.0);
                            v.push(m.row_v[pos.row][pos.col].width / 2.0);
                        }
                        v
                    }
                    None => Vec::new(),
                };
                let (key_opt, cur_styles) = match row_node {
                    Some(rn) => {
                        let mut cs = Vec::new();
                        let k = row_layout_key(
                            self.doc,
                            self.styles,
                            *rn,
                            &col_w,
                            spacing,
                            collapse.is_some(),
                            &row_cells,
                            &border_ctx,
                            &mut cs,
                        );
                        (Some(k), cs)
                    }
                    None => (None, Vec::new()),
                };
                let got: Option<RowLayoutEntry> = match (row_node, key_opt) {
                    (Some(rn), Some(key)) => self.row_layouts.get(&key).and_then(|e| {
                        let same_styles = e.node == *rn
                            && e.styles.len() == cur_styles.len()
                            && e.styles.iter().zip(cur_styles.iter()).all(|((na, sa), (nb, sb))| {
                                na == nb && (Rc::ptr_eq(sa, sb) || **sa == **sb)
                            });
                        if same_styles { Some(e.clone()) } else { None }
                    }),
                    _ => None,
                };
                if let Some(e) = got {
                    self.row_hits += 1;
                    let (ox, oy) = (content.x, row_y);
                    let mut kids = Vec::with_capacity(e.cells.len());
                    for mut b in e.cells {
                        translate_box_all(&mut b, ox, oy);
                        kids.push(b);
                    }
                    for mut t in e.texts {
                        t.rect.x += ox;
                        t.rect.y += oy;
                        t.baseline += oy;
                        self.push_text(t);
                    }
                    for mut im in e.images {
                        im.rect.x += ox;
                        im.rect.y += oy;
                        self.images_out.push(im);
                    }
                    row_heights[ri] = e.height;
                    let row_h = e.height;
                    if let Some(rn) = row_node {
                        children.push(LayoutBox {
                            node: Some(*rn),
                            pseudo: None,
                            tag: self.doc.tag_name(*rn).to_string(),
                            style: rs,
                            kind: LayoutKind::TableRow,
                            rect: Rect::new(content.x, row_y, content.w, row_h),
                            content: Rect::new(content.x, row_y, content.w, row_h),
                            border: Edges::ZERO,
                            padding: Edges::ZERO,
                            margin: Edges::ZERO,
                            children: kids.into_iter().map(ChildBox::new).collect(),
                            collapsed_edges: Vec::new(),
                            paint_border: true,
                            clip: false,
                            form: None,
                            image: None,
                            svg: None,
                            scroll_size: Size::ZERO,
                            paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                            collapsed_top: 0.0,
                            collapsed_bottom: 0.0,
                            abs_cb: None,
                            grid_tracks: None,
                        });
                    } else {
                        children.extend(kids);
                    }
                } else {
                    if row_node.is_some() {
                        self.row_misses += 1;
                    }
                    let text_start = self.texts.len();
                    let image_start = self.images_out.len();
                    let mut laid: Vec<(TableCellPos, LayoutBox, (usize, usize))> =
                        Vec::with_capacity(row_cells.len());
                    for pos in &row_cells {
                        let span = pos.colspan;
                        let x = if let Some(m) = &collapse {
                            table_border_x
                                + m.v_width[0] / 2.0
                                + col_w[..pos.col].iter().sum::<f32>()
                                + spacing * pos.col as f32
                        } else {
                            content.x
                                + spacing
                                + col_w[..pos.col].iter().sum::<f32>()
                                + spacing * pos.col as f32
                        };
                        let width = col_w[pos.col..(pos.col + span)].iter().sum::<f32>()
                            + spacing * (span - 1) as f32;
                        if let Some(m) = &collapse {
                            let left = m.row_v[pos.row][pos.col].width;
                            let right = m.row_v[pos.row][pos.col + span].width;
                            self.cell_border = Some(Edges::new(
                                m.h_line[pos.row].width / 2.0,
                                right / 2.0,
                                m.h_line[(pos.row + pos.rowspan).min(row_count)].width / 2.0,
                                left / 2.0,
                            ));
                        }
                        let mark = (self.texts.len(), self.images_out.len());
                        let mut b = self.layout_element(
                            pos.node,
                            None,
                            x,
                            row_y,
                            width.max(0.0),
                            None,
                            Some(width.max(0.0)),
                            None,
                            LayoutKind::TableCell,
                            depth + 1,
                        );
                        if collapse.is_some() {
                            b.paint_border = false;
                        }
                        laid.push((**pos, b, mark));
                    }
                    let mut row_h = 0.0f32;
                    for c in &laid {
                        row_h = row_h.max(c.1.rect.h + c.1.margin.vertical());
                    }
                    if let Length::Px(h) = rs.height {
                        row_h = row_h.max(h);
                    }
                    row_heights[ri] = row_h;
                    let mut kids = Vec::with_capacity(laid.len());
                    for (_pos, mut b, mark) in laid {
                        let extra = row_h - (b.rect.h + b.margin.vertical());
                        if extra > 0.01 {
                            let align_dy = match b.style.vertical_align {
                                VerticalAlign::Middle => extra / 2.0,
                                VerticalAlign::Bottom => extra,
                                _ => 0.0,
                            };
                            if align_dy != 0.0 {
                                let (rect, content_rect) = (b.rect, b.content);
                                self.shift_owned(&mut b, mark.0, mark.1, 0.0, align_dy);
                                b.rect = rect;
                                b.content = content_rect;
                            }
                            b.rect.h += extra;
                            b.content.h += extra;
                        }
                        kids.push(b);
                    }
                    if let (Some(rn), Some(key)) = (row_node, key_opt) {
                        let mut cells_norm = kids.clone();
                        for b in &mut cells_norm {
                            translate_box_all(b, -content.x, -row_y);
                        }
                        let mut texts_norm: Vec<TextFragment> = self.texts[text_start..].iter().map(|t| (**t).clone()).collect();
                        for t in &mut texts_norm {
                            t.rect.x -= content.x;
                            t.rect.y -= row_y;
                            t.baseline -= row_y;
                        }
                        let mut images_norm: Vec<ImagePlacement> =
                            self.images_out[image_start..].to_vec();
                        for im in &mut images_norm {
                            im.rect.x -= content.x;
                            im.rect.y -= row_y;
                        }
                        self.row_layouts.insert(
                            key,
                            RowLayoutEntry {
                                node: *rn,
                                height: row_h,
                                cells: cells_norm,
                                texts: texts_norm,
                                images: images_norm,
                                styles: cur_styles,
                            },
                        );
                    }
                    if let Some(rn) = row_node {
                        children.push(LayoutBox {
                            node: Some(*rn),
                            pseudo: None,
                            tag: self.doc.tag_name(*rn).to_string(),
                            style: rs,
                            kind: LayoutKind::TableRow,
                            rect: Rect::new(content.x, row_y, content.w, row_h),
                            content: Rect::new(content.x, row_y, content.w, row_h),
                            border: Edges::ZERO,
                            padding: Edges::ZERO,
                            margin: Edges::ZERO,
                            children: kids.into_iter().map(ChildBox::new).collect(),
                            collapsed_edges: Vec::new(),
                            paint_border: true,
                            clip: false,
                            form: None,
                            image: None,
                            svg: None,
                            scroll_size: Size::ZERO,
                            paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                            collapsed_top: 0.0,
                            collapsed_bottom: 0.0,
                            abs_cb: None,
                            grid_tracks: None,
                        });
                    } else {
                        children.extend(kids);
                    }
                }
                row_y += row_heights[ri] + spacing;
            }
        } else {
        // Lay every cell out once, at its column position but a provisional
        // row top. Row heights depend on cells, and a rowspan cell's height
        // depends on the rows it spans, so positions are applied below after
        // the row grid is known.
        struct PendingCell {
            pos: TableCellPos,
            b: LayoutBox,
            mark: (usize, usize),
        }
        let mut pending: Vec<PendingCell> = Vec::new();
        for pos in &cells {
            let span = pos.colspan;
            let x = if let Some(m) = &collapse {
                table_border_x
                    + m.v_width[0] / 2.0
                    + col_w[..pos.col].iter().sum::<f32>()
                    + spacing * pos.col as f32
            } else {
                content.x + spacing
                    + col_w[..pos.col].iter().sum::<f32>()
                    + spacing * pos.col as f32
            };
            let width = col_w[pos.col..(pos.col + span)].iter().sum::<f32>()
                + spacing * (span - 1) as f32;
            if let Some(m) = &collapse {
                let left = m.row_v[pos.row][pos.col].width;
                let right = m.row_v[pos.row][pos.col + span].width;
                self.cell_border = Some(Edges::new(
                    m.h_line[pos.row].width / 2.0,
                    right / 2.0,
                    m.h_line[(pos.row + pos.rowspan).min(row_count)].width / 2.0,
                    left / 2.0,
                ));
            }
            let mark = (self.texts.len(), self.images_out.len());
            let mut b = self.layout_element(
                pos.node,
                None,
                x,
                row_start_y,
                width.max(0.0),
                None,
                Some(width.max(0.0)),
                None,
                LayoutKind::TableCell,
                depth + 1,
            );
            if collapse.is_some() {
                b.paint_border = false;
            }
            pending.push(PendingCell {
                pos: *pos,
                b,
                mark,
            });
        }
        row_heights = vec![0.0f32; row_count];
        for cell in &pending {
            if cell.pos.rowspan == 1 {
                row_heights[cell.pos.row] = row_heights[cell.pos.row]
                    .max(cell.b.rect.h + cell.b.margin.vertical());
            }
        }
        for (ri, (row_node, _)) in rows.iter().enumerate() {
            // An anonymous row (cells straight inside a `display: table`)
            // has no style of its own beyond defaults.
            let rs = match row_node {
                Some(n) => self.style_of(*n),
                None => Rc::new(ComputedStyle::initial()),
            };
            // A row's own `height` is a minimum, also for a row with no
            // cells: Hacker News separates stories with empty
            // `<tr style="height:5px">` spacer rows.
            if let Length::Px(h) = rs.height {
                row_heights[ri] = row_heights[ri].max(h);
            }
        }
        // A rowspan cell whose content is taller than the rows it covers
        // distributes the deficit equally over those rows, matching Chromium.
        for cell in &pending {
            if cell.pos.rowspan <= 1 {
                continue;
            }
            let end = (cell.pos.row + cell.pos.rowspan).min(row_count);
            let covered: f32 = row_heights[cell.pos.row..end].iter().sum::<f32>()
                + spacing * (end - cell.pos.row - 1) as f32;
            let need = cell.b.rect.h + cell.b.margin.vertical();
            if need > covered + 0.01 {
                let add = (need - covered) / (end - cell.pos.row) as f32;
                for h in &mut row_heights[cell.pos.row..end] {
                    *h += add;
                }
            }
        }
        row_tops = Vec::with_capacity(row_count);
        let mut row_children: Vec<Vec<LayoutBox>> = (0..row_count).map(|_| Vec::new()).collect();
        let mut row_y = row_start_y;
        for ri in 0..row_count {
            row_tops.push(row_y);
            row_y += row_heights[ri] + spacing;
        }
        for cell in pending {
            let start = cell.pos.row;
            let end = (start + cell.pos.rowspan).min(row_count);
            let target_h = row_heights[start..end].iter().sum::<f32>()
                + spacing * (end - start - 1) as f32;
            let mut b = cell.b;
            let dy = row_tops[start] - b.rect.y;
            if dy != 0.0 {
                self.shift_owned(&mut b, cell.mark.0, cell.mark.1, 0.0, dy);
            }
            let extra = target_h - (b.rect.h + b.margin.vertical());
            if extra > 0.01 {
                let align_dy = match b.style.vertical_align {
                    VerticalAlign::Middle => extra / 2.0,
                    VerticalAlign::Bottom => extra,
                    _ => 0.0,
                };
                if align_dy != 0.0 {
                    let (rect, content) = (b.rect, b.content);
                    self.shift_owned(&mut b, cell.mark.0, cell.mark.1, 0.0, align_dy);
                    b.rect = rect;
                    b.content = content;
                }
                b.rect.h += extra;
                b.content.h += extra;
            }
            row_children[start].push(b);
        }
        for (ri, (row_node, _)) in rows.iter().enumerate() {
            let row_node = *row_node;
            let rs = match row_node {
                Some(n) => self.style_of(n),
                None => Rc::new(ComputedStyle::initial()),
            };
            let row_h = row_heights[ri];
            let y = row_tops[ri];
            let row_children = std::mem::take(&mut row_children[ri]);
            if row_node.is_none() {
                // No element, no row box: the cells belong to the table.
                children.extend(row_children);
                continue;
            }
            let row_box = LayoutBox {
                node: row_node,
                pseudo: None,
                tag: "tr".into(),
                style: rs,
                kind: LayoutKind::TableRow,
                // The row box is the cells' height; border-spacing lies
                // between rows, outside them.
                rect: Rect::new(content.x, y, content.w, row_h),
                content: Rect::new(content.x, y, content.w, row_h),
                border: Edges::ZERO,
                padding: Edges::ZERO,
                margin: Edges::ZERO,
                children: row_children.into_iter().map(ChildBox::new).collect(),
                collapsed_edges: Vec::new(),
                paint_border: true,
                clip: false,
                form: None,
                image: None,
                svg: None,
                scroll_size: Size::ZERO,
                paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                collapsed_top: 0.0,
                collapsed_bottom: 0.0,
                abs_cb: None,
                grid_tracks: None,
            };
            children.push(row_box);
        }
        }
        let table_bottom = row_tops
            .last()
            .copied()
            .unwrap_or(row_start_y)
            + row_heights.last().copied().unwrap_or(0.0)
            + spacing;
        if collapse.is_none() {
            return (children, (table_bottom - content.y).max(caption_h), Vec::new());
        }
        let model = collapse.unwrap();
        let nrows = row_tops.len();
        let mut x_lines = Vec::with_capacity(ncols + 1);
        x_lines.push(table_border_x + model.v_width[0] / 2.0);
        for j in 0..ncols {
            let prev = *x_lines.last().unwrap();
            x_lines.push(prev + col_w[j] + if j + 1 < ncols { spacing } else { 0.0 });
        }
        let mut edges = Vec::new();
        for ri in 0..nrows {
            for (j, spec) in model.row_v[ri].iter().enumerate() {
                if spec.width <= 0.0 || !spec.style.visible() {
                    continue;
                }
                edges.push(CollapsedEdge {
                    rect: Rect::new(
                        x_lines[j] - spec.width / 2.0,
                        row_tops[ri],
                        spec.width,
                        row_heights[ri],
                    ),
                    width: spec.width,
                    color: spec.color,
                    style: spec.style,
                    horizontal: false,
                });
            }
        }
        for r in 0..=nrows {
            let spec = model.h_line[r];
            if spec.width <= 0.0 || !spec.style.visible() {
                continue;
            }
            let left = x_lines[0] - model.v_width[0] / 2.0;
            let right = x_lines[ncols] + model.v_width[ncols] / 2.0;
            let cy = if r == 0 {
                row_tops[0]
            } else if r == nrows {
                row_tops[nrows - 1] + row_heights[nrows - 1]
            } else {
                row_tops[r]
            };
            edges.push(CollapsedEdge {
                rect: Rect::new(left, cy - spec.width / 2.0, right - left, spec.width),
                width: spec.width,
                color: spec.color,
                style: spec.style,
                horizontal: true,
            });
        }
        let last_bottom = row_tops[nrows - 1] + row_heights[nrows - 1];
        let table_box_h = last_bottom + model.h_line[nrows].width / 2.0 - table_border_y;
        let content_h =
            (table_box_h - border.vertical() - padding.vertical()).max(caption_h);
        (children, content_h, edges)
    }

    /// Rows and captions of a table, descending through row groups.
    /// Multi-column layout (CSS Multi-column 1): the content is laid out as
    /// one column at the used column width, then its child boxes are dealt
    /// into the columns, balanced so the tallest column is as short as
    /// possible. Breaks fall between child boxes (list items, paragraphs),
    /// which covers the link lists that use columns (GOV.UK's popular links,
    /// craigslist's site index). The margin at the top of a column is
    /// truncated, as at any column break.
    fn layout_multicol(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        content: Rect,
        cb_height: Option<f32>,
        depth: u32,
    ) -> (Vec<LayoutBox>, f32) {
        let w = content.w.max(0.0);
        let gap = if style.column_gap_normal {
            style.font_size
        } else {
            style.column_gap.resolve(w).unwrap_or(0.0).max(0.0)
        };
        // The used column count (CSS Multi-column 3.4).
        let width = style.column_width.and_then(|l| l.resolve(w)).filter(|v| *v > 0.0);
        let n = match (style.column_count, width) {
            (c, Some(cw)) => {
                let fit = ((w + gap) / (cw + gap)).floor().max(1.0) as u32;
                if c > 0 { c.min(fit) } else { fit }
            }
            (c, None) => c.max(1),
        } as usize;
        if n <= 1 {
            let (kids, h, _, _) = self.layout_flow(node, style, content, cb_height, depth, false, false, true);
            return (kids, h);
        }
        let cw = ((w - gap * (n - 1) as f32) / n as f32).max(0.0);
        let column = Rect::new(content.x, content.y, cw, content.h);
        let (mut kids, h, _, _) = self.layout_flow(node, style, column, cb_height, depth, false, false, true);
        let flow: Vec<usize> = (0..kids.len())
            .filter(|i| !kids[*i].style.position.is_out_of_flow() && kids[*i].style.float == Float::None)
            .collect();
        // A column box often wraps its items in one block (`<div class=columns>
        // <ol>…</ol></div>`, as Wikipedia's reference list does). Fragmentation
        // runs through that block, so the items to deal are its children rather
        // than the single wrapper, which would leave the list in one column.
        let mut nested_in = None;
        let mut flow = flow;
        if flow.len() < 2 {
            if flow.len() == 1 {
                let p = flow[0];
                let inner: Vec<usize> = (0..kids[p].children.len())
                    .filter(|i| {
                        let c = &kids[p].children[*i];
                        !c.style.position.is_out_of_flow() && c.style.float == Float::None
                    })
                    .collect();
                if inner.len() >= 2 {
                    nested_in = Some(p);
                    flow = inner;
                }
            }
            if nested_in.is_none() {
                return (kids, h);
            }
        }
        // Border-box top and bottom of each in-flow child: the margins at a
        // column's ends are truncated, so they do not count.
        let ext: Vec<(f32, f32)> = flow
            .iter()
            .map(|i| {
                let b = match nested_in {
                    Some(p) => &kids[p].children[*i],
                    None => &kids[*i],
                };
                (b.rect.y, b.rect.bottom())
            })
            .collect();
        let tallest = ext.iter().map(|(t, b)| b - t).fold(0.0f32, f32::max);
        // Deal the boxes into columns no taller than `limit`: each box's
        // column and the tallest column, or None when more than `n` columns
        // would be needed.
        let deal = |limit: f32| -> Option<(Vec<usize>, f32)> {
            let mut cols = Vec::with_capacity(ext.len());
            let mut col = 0usize;
            let mut start = ext[0].0;
            let mut used = 0.0f32;
            for (k, (top, bottom)) in ext.iter().enumerate() {
                if k > 0 && bottom - start > limit + 0.01 {
                    col += 1;
                    start = *top;
                    if col >= n {
                        return None;
                    }
                }
                used = used.max(bottom - start);
                cols.push(col);
            }
            Some((cols, used))
        };
        let mut limit = ((h / n as f32).max(tallest)).ceil();
        let mut placed = None;
        for _ in 0..200 {
            match deal(limit) {
                Some(r) => {
                    placed = Some(r);
                    break;
                }
                None => {
                    // Grow by the smallest amount that lets one more box fit.
                    let mut step = f32::INFINITY;
                    let mut start = ext[0].0;
                    for (k, (top, bottom)) in ext.iter().enumerate() {
                        if k > 0 && bottom - start > limit + 0.01 {
                            step = step.min(bottom - start - limit);
                            start = *top;
                        }
                    }
                    limit += step.max(1.0).min(h.max(1.0));
                }
            }
        }
        let Some((cols, used)) = placed else {
            return (kids, h);
        };
        // Move each box into its column, its border top at the column top
        // for the first box of a column.
        let mut col_shift = vec![0.0f32; n];
        for (k, &c) in cols.iter().enumerate() {
            if k == 0 || cols[k - 1] != c {
                col_shift[c] = ext[k].0 - content.y;
            }
        }
        for (k, &i) in flow.iter().enumerate() {
            let c = cols[k];
            if c == 0 {
                continue;
            }
            let dx = c as f32 * (cw + gap);
            let dy = -col_shift[c];
            match nested_in {
                Some(p) => self.shift_owned(&mut kids[p].children[i], 0, 0, dx, dy),
                None => self.shift_owned(&mut kids[i], 0, 0, dx, dy),
            }
        }
        if let Some(p) = nested_in {
            // The wrapper block holds the fragments, so stretch it over the
            // dealt columns even though it was laid out as one narrow column.
            kids[p].rect.h = (content.y + used - kids[p].rect.y).max(0.0);
        }
        let first_top = ext[0].0 - content.y;
        (kids, (used + first_top).max(0.0))
    }

    /// Rows and captions of a table, by `display` rather than tag, so
    /// `<div style="display:table">` markup works too (GOV.UK's search box
    /// is a table of two `display: table-cell` divs). Cells directly inside
    /// the table or a row group share an anonymous row (`None`).
    /// Place every cell on the row/column grid, honoring rowspan occupancy.
    /// Without this, a cell after a rowspan cell started at column zero in the
    /// next row and the table was laid out as if the spanned cell did not exist.
    fn table_cell_grid(
        &self,
        rows: &[(Option<NodeId>, Vec<NodeId>)],
        ncols: usize,
    ) -> Vec<Vec<TableCellPos>> {
        let nrows = rows.len();
        let mut occupied = vec![vec![false; ncols]; nrows];
        let mut grid: Vec<Vec<TableCellPos>> = vec![Vec::new(); nrows];
        for (ri, (_, cells)) in rows.iter().enumerate() {
            let mut cidx = 0usize;
            for cell in cells {
                if cidx >= ncols {
                    break;
                }
                while cidx < ncols && occupied[ri][cidx] {
                    cidx += 1;
                }
                if cidx >= ncols {
                    break;
                }
                let colspan = self.colspan(*cell).min(ncols - cidx).max(1);
                let raw_rowspan = self
                    .doc
                    .attr(*cell, "rowspan")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1);
                let rowspan = if raw_rowspan == 0 {
                    nrows - ri
                } else {
                    raw_rowspan.clamp(1, nrows - ri)
                };
                for r in ri..ri.saturating_add(rowspan) {
                    for c in cidx..cidx + colspan {
                        occupied[r][c] = true;
                    }
                }
                grid[ri].push(TableCellPos {
                    node: *cell,
                    row: ri,
                    col: cidx,
                    colspan,
                    rowspan,
                });
                cidx += colspan;
            }
        }
        grid
    }

    fn table_rows(&self, node: NodeId) -> Rc<CachedTableRows> {
        let epoch = self.doc.child_epoch();
        if self.table_cache_epoch.get() != epoch {
            self.table_rows_cache.borrow_mut().clear();
            self.table_cache_epoch.set(epoch);
        }
        if let Some(rows) = self.table_rows_cache.borrow().get(&node) {
            return rows.clone();
        }
        let rows = Rc::new(self.build_table_rows(node));
        self.table_rows_cache.borrow_mut().insert(node, rows.clone());
        rows
    }

    fn build_table_rows(&self, node: NodeId) -> CachedTableRows {
        let mut rows: Vec<(Option<NodeId>, Vec<NodeId>)> = Vec::new();
        let mut captions = Vec::new();
        let mut loose: Vec<NodeId> = Vec::new();
        fn flush(loose: &mut Vec<NodeId>, rows: &mut Vec<(Option<NodeId>, Vec<NodeId>)>) {
            if !loose.is_empty() {
                rows.push((None, std::mem::take(loose)));
            }
        }
        for child in layout_children(self.doc, node) {
            if !self.doc.is_element(child) {
                continue;
            }
            let d = self.style_of(child).display;
            match d {
                Display::None => {}
                Display::TableCaption => captions.push(child),
                Display::TableRow => {
                    flush(&mut loose, &mut rows);
                    rows.push((Some(child), self.cells_of(child)));
                }
                Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup => {
                    flush(&mut loose, &mut rows);
                    for tr in self.doc.children(child).iter().copied().filter(|c| self.doc.is_element(*c)) {
                        match self.style_of(tr).display {
                            Display::TableRow => {
                                flush(&mut loose, &mut rows);
                                rows.push((Some(tr), self.cells_of(tr)));
                            }
                            Display::TableCell => loose.push(tr),
                            _ => {}
                        }
                    }
                    flush(&mut loose, &mut rows);
                }
                Display::TableCell => loose.push(child),
                _ => {}
            }
        }
        flush(&mut loose, &mut rows);
        CachedTableRows { rows, captions }
    }

    /// Column widths for `table-layout: fixed`: the first row and `<col>`
    /// widths decide, content is not measured, and columns without a width
    /// share what is left equally (CSS 2.1 17.5.2.1). Without this branch a
    /// fixed table was laid out with the auto algorithm: a 100/200/300px
    /// three-column fixture came out 101.36/188.01/310.63.
    fn table_fixed_column_widths(
        &self,
        node: NodeId,
        rows: &[(Option<NodeId>, Vec<NodeId>)],
        ncols: usize,
        avail: f32,
    ) -> Vec<f32> {
        let mut widths: Vec<Option<f32>> = vec![None; ncols];
        let mut idx = 0usize;
        let mut add = |col: NodeId, widths: &mut Vec<Option<f32>>, idx: &mut usize| {
            if *idx >= ncols {
                return;
            }
            let span = self
                .doc
                .attr(col, "span")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, ncols - *idx);
            if let Some(w) = self.style_of(col).width.resolve(avail) {
                for k in 0..span {
                    if *idx + k < ncols {
                        widths[*idx + k] = Some(w);
                    }
                }
            }
            *idx += span;
        };
        for child in layout_children(self.doc, node) {
            match self.style_of(child).display {
                Display::TableColumn => add(child, &mut widths, &mut idx),
                Display::TableColumnGroup => {
                    for col in self.doc.children(child).iter().copied().filter(|c| self.doc.is_element(*c)) {
                        if self.style_of(col).display == Display::TableColumn {
                            add(col, &mut widths, &mut idx);
                        }
                    }
                }
                _ => {}
            }
        }
        // A definite width on a first-row cell also fixes its column.
        if let Some((_, cells)) = rows.first() {
            let mut cidx = 0usize;
            for cell in cells {
                if cidx >= ncols {
                    break;
                }
                let span = self.colspan(*cell).min(ncols - cidx).max(1);
                let cs = self.style_of(*cell);
                if widths[cidx].is_none() {
                    if let Some(w) = cs.width.resolve(avail) {
                        let edges = cs.padding.to_edges(avail).horizontal()
                            + cs.border_edges_width().horizontal();
                        let border_w = if cs.box_sizing == BoxSizing::BorderBox {
                            w
                        } else {
                            w + edges
                        };
                        for k in 0..span {
                            if cidx + k < ncols && widths[cidx + k].is_none() {
                                widths[cidx + k] = Some(border_w / span as f32);
                            }
                        }
                    }
                }
                cidx += span;
            }
        }
        let pinned: f32 = widths.iter().flatten().sum();
        let auto = widths.iter().filter(|w| w.is_none()).count();
        let share = if auto > 0 { (avail - pinned).max(0.0) / auto as f32 } else { 0.0 };
        widths.into_iter().map(|w| w.unwrap_or(share)).collect()
    }

    /// Min- and max-content width of each column. Single-span cells seed the
    /// columns; a `colspan` cell then spreads only the width its columns do not
    /// already have, in proportion to their preferred widths (CSS 2.1
    /// 17.5.2.2). Percentage widths are kept separately: they are a fraction of
    /// the final table width, not a fixed number of pixels, so resolving them
    /// against the containing block made an auto table 5px too wide in the
    /// percent/px/auto fixture.
    fn table_column_sizes(
        &mut self,
        cells: &[TableCellPos],
        ncols: usize,
        avail: f32,
        v_width: Option<&[f32]>,
    ) -> (Vec<f32>, Vec<f32>, Vec<Option<f32>>, Vec<Option<f32>>) {
        let mut min_w = vec![0.0f32; ncols];
        let mut max_w = vec![0.0f32; ncols];
        let mut fixed: Vec<Option<f32>> = vec![None; ncols];
        let mut pct: Vec<Option<f32>> = vec![None; ncols];
        let mut spans: Vec<(usize, usize, f32, f32)> = Vec::new();
        for pos in cells {
            {
                let cidx = pos.col;
                if cidx >= ncols {
                    continue;
                }
                let cell = &pos.node;
                let span = pos.colspan.min(ncols - cidx).max(1);
                let cs = self.style_of(*cell);
                let full_border = cs.border_edges_width().horizontal();
                let collapsed_border = v_width
                    .map(|v| v[cidx] / 2.0 + v[(cidx + span).min(ncols)] / 2.0)
                    .unwrap_or(full_border);
                // A cell's preferred `width` is not its content's intrinsic
                // width. Measuring with the width in place made a 10% column
                // holding a 269px word report a 20px minimum, so the table
                // never grew to its min-content width.
                let mut bare = (*cs).clone();
                bare.width = Length::Auto;
                // `min_content_width`/`max_content_width` return the content
                // size; the cell's border box is what occupies the column. A
                // collapsed table owns only the half of each shared edge that
                // lies inside this cell. The raw pair is cached across reflows
                // by the cell's content key, so an appended row does not
                // re-measure every unchanged row's cells.
                let mut cur_styles = Vec::new();
                let key = cell_width_key(self.doc, self.styles, *cell, &mut cur_styles);
                let cached = self.cell_widths.get(&key).and_then(|e| {
                    let same_styles = e.styles.len() == cur_styles.len()
                        && e.styles.iter().zip(cur_styles.iter()).all(|((na, sa), (nb, sb))| {
                            na == nb && (std::rc::Rc::ptr_eq(sa, sb) || **sa == **sb)
                        });
                    if same_styles { Some((e.min, e.max)) } else { None }
                });
                let (min_raw, max_raw) = if let Some((mn, mx)) = cached {
                    self.cell_hits += 1;
                    (mn, mx)
                } else {
                    self.cell_misses += 1;
                    let mn = self.min_content_width(*cell, &bare, 0);
                    let mx = self.max_content_width(*cell, &bare, 0);
                    self.cell_widths.insert(
                        key,
                        CellWidthEntry { node: *cell, min: mn, max: mx, styles: cur_styles },
                    );
                    (mn, mx)
                };
                let min_c = (min_raw - full_border + collapsed_border).max(0.0);
                let max_c = (max_raw - full_border + collapsed_border).max(min_c);
                if span == 1 {
                    min_w[cidx] = min_w[cidx].max(min_c);
                    max_w[cidx] = max_w[cidx].max(max_c);
                    let edges = cs.padding.to_edges(avail).horizontal() + collapsed_border;
                    match cs.width {
                        Length::Px(w) => {
                            let border_w = if cs.box_sizing == BoxSizing::BorderBox {
                                w
                            } else {
                                w + edges
                            };
                            let slot = fixed[cidx].get_or_insert(0.0);
                            *slot = slot.max(border_w);
                        }
                        Length::Percent(p) if p > 0.0 => {
                            pct[cidx] = Some((p / 100.0).max(pct[cidx].unwrap_or(0.0)));
                        }
                        Length::Calc { px, pct: p } if p > 0.0 => {
                            let slot = fixed[cidx].get_or_insert(0.0);
                            *slot = slot.max(px + edges);
                            pct[cidx] = Some((p / 100.0).max(pct[cidx].unwrap_or(0.0)));
                        }
                        Length::Calc { px, .. } if px > 0.0 => {
                            let slot = fixed[cidx].get_or_insert(0.0);
                            *slot = slot.max(px + edges);
                        }
                        _ => {}
                    }
                } else {
                    spans.push((cidx, span, min_c, max_c));
                }
            }
        }
        // Short spans first: a later 3-column cell sees the widths the 2-column
        // cells already established. The excess is divided by preferred width,
        // so an unequal pair keeps its shape instead of becoming 50/50.
        spans.sort_by_key(|(_, span, _, _)| *span);
        for (start, span, cell_min, cell_max) in spans {
            let range = start..start + span;
            let sum_min: f32 = range.clone().map(|i| min_w[i]).sum();
            if cell_min > sum_min + 0.01 {
                let weights: Vec<f32> = range.clone().map(|i| max_w[i]).collect();
                distribute_table_excess(
                    &mut min_w[range.clone()],
                    &weights,
                    cell_min - sum_min,
                );
            }
            let sum_max: f32 = range.clone().map(|i| max_w[i]).sum();
            if cell_max > sum_max + 0.01 {
                let weights: Vec<f32> = range.clone().map(|i| max_w[i]).collect();
                distribute_table_excess(
                    &mut max_w[range.clone()],
                    &weights,
                    cell_max - sum_max,
                );
            }
            for i in start..start + span {
                max_w[i] = max_w[i].max(min_w[i]);
            }
        }
        for i in 0..ncols {
            // A definite width is a preferred width, not a ceiling: content
            // minimums still win (the percent-min-floor fixture), and a colspan
            // may have raised the column above it.
            if let Some(w) = fixed[i] {
                min_w[i] = min_w[i].max(w);
                max_w[i] = max_w[i].max(min_w[i]);
            }
            max_w[i] = max_w[i].max(min_w[i]);
        }
        (min_w, max_w, fixed, pct)
    }

    /// Minimum content width of the table's cell grid, in the table's content
    /// box. Used to grow a table whose specified width is below its columns'
    /// min-content widths.
    fn table_min_content_width(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        available: f32,
    ) -> f32 {
        let table_rows = self.table_rows(node);
        let rows = &table_rows.rows[..];
        if rows.is_empty() {
            return 0.0;
        }
        let ncols = rows
            .iter()
            .map(|(_, cells)| cells.iter().map(|c| self.colspan(*c)).sum::<usize>())
            .max()
            .unwrap_or(1)
            .max(1);
        let spacing = if style.border_collapse { 0.0 } else { style.border_spacing };
        let v_width = if style.border_collapse {
            Some(self.collapse_model(style, &rows, ncols).v_width)
        } else {
            None
        };
        let cells: Vec<TableCellPos> = self
            .table_cell_grid(&rows, ncols)
            .into_iter()
            .flatten()
            .collect();
        let (min_w, _, _, _) = self.table_column_sizes(
            &cells,
            ncols,
            available,
            v_width.as_deref(),
        );
        let sum: f32 = min_w.iter().sum();
        if let Some(v) = &v_width {
            let outer_half = (v[0] + v[ncols]) / 2.0;
            let border = style.border_edges_width();
            let padding = style.padding.to_edges(available);
            (sum + outer_half - border.horizontal() - padding.horizontal()).max(0.0)
        } else {
            sum + spacing * (ncols + 1) as f32
        }
    }

    fn table_ideal_width(&mut self, node: NodeId, style: &ComputedStyle, available: f32) -> f32 {
        let table_rows = self.table_rows(node);
        let rows = &table_rows.rows[..];
        let ncols = rows
            .iter()
            .map(|(_, cells)| cells.iter().map(|c| self.colspan(*c)).sum::<usize>())
            .max()
            .unwrap_or(0)
            .max(1);
        let spacing = if style.border_collapse { 0.0 } else { style.border_spacing };
        let v_width = if style.border_collapse {
            Some(self.collapse_model(style, &rows, ncols).v_width)
        } else {
            None
        };
        let cells: Vec<TableCellPos> = self
            .table_cell_grid(&rows, ncols)
            .into_iter()
            .flatten()
            .collect();
        let (min_w, max_w, _fixed, pct) = self.table_column_sizes(
            &cells,
            ncols,
            available,
            v_width.as_deref(),
        );
        let spacing_total = spacing * (ncols + 1) as f32;
        let sum_min: f32 = min_w.iter().sum::<f32>() + spacing_total;
        // Percentage columns are fractions of the final table width. Start
        // with the non-percentage preferred widths and solve for that width;
        // a percentage column whose content is wider than its share raises the
        // base instead of being squeezed below min-content.
        let mut base_max = 0.0f32;
        let mut pct_sum = 0.0f32;
        for i in 0..ncols {
            if let Some(p) = pct[i] {
                pct_sum += p;
            } else {
                base_max += max_w[i];
            }
        }
        let mut preferred = if pct_sum < 0.999 {
            base_max / (1.0 - pct_sum)
        } else {
            base_max + max_w.iter().sum::<f32>()
        };
        if preferred.is_finite() {
            for i in 0..ncols {
                if let Some(p) = pct[i] {
                    let share = p * preferred;
                    if max_w[i] > share + 0.01 {
                        base_max += max_w[i] - share;
                    }
                }
            }
            preferred = if pct_sum < 0.999 {
                base_max / (1.0 - pct_sum)
            } else {
                base_max
            };
        }
        let sum_max = preferred + spacing_total;
        if let Some(v) = &v_width {
            // `raw` is the centre-to-centre span of the cell columns. The
            // table's border box adds one half-edge at each outer side, while
            // its content box excludes the whole table border. `available` is
            // already a content width, so widen the cell-span limit before
            // converting back; clamping to `available` first made every
            // collapsed 100%-width table one pixel narrow (Python docs).
            let outer_half = (v[0] + v[ncols]) / 2.0;
            let table_border = style.border_edges_width().horizontal();
            let max_span = available + table_border - outer_half;
            let raw = sum_max.min(max_span).max(sum_min);
            (raw + outer_half - table_border).max(0.0)
        } else {
            sum_max.min(available).max(sum_min)
        }
    }

    /// Resolve every shared edge in a collapsed table once. The grid line sits
    /// at the centre of the winning border; a cell owns the half inside its
    /// own box, and the table owns the full strip for painting. Both layout
    /// and paint consume this model, so their numbers cannot drift apart.
    fn collapse_model(
        &self,
        table: &ComputedStyle,
        rows: &[(Option<NodeId>, Vec<NodeId>)],
        ncols: usize,
    ) -> CollapseModel {
        let mut row_v = vec![vec![EdgeSpec::none(); ncols + 1]; rows.len()];
        let mut h_line = vec![EdgeSpec::none(); rows.len() + 1];
        let table_side = |side: usize| EdgeSpec::from(table, side);
        for (ri, (_, cells)) in rows.iter().enumerate() {
            let mut cidx = 0usize;
            for cell in cells {
                if cidx >= ncols {
                    break;
                }
                let span = self.colspan(*cell).min(ncols - cidx).max(1);
                let cs = self.style_of(*cell);
                row_v[ri][cidx] = row_v[ri][cidx].combine(EdgeSpec::from(&cs, 3));
                row_v[ri][cidx + span] =
                    row_v[ri][cidx + span].combine(EdgeSpec::from(&cs, 1));
                h_line[ri] = h_line[ri].combine(EdgeSpec::from(&cs, 0));
                h_line[ri + 1] = h_line[ri + 1].combine(EdgeSpec::from(&cs, 2));
                cidx += span;
            }
        }
        // The table's own border competes with the outermost cells' edges.
        for ri in 0..rows.len() {
            row_v[ri][0] = row_v[ri][0].combine(table_side(3));
            row_v[ri][ncols] = row_v[ri][ncols].combine(table_side(1));
        }
        if !rows.is_empty() {
            h_line[0] = h_line[0].combine(table_side(0));
            let last = rows.len();
            h_line[last] = h_line[last].combine(table_side(2));
        }
        let mut v_width = vec![0.0f32; ncols + 1];
        for r in &row_v {
            for (j, spec) in r.iter().enumerate() {
                v_width[j] = v_width[j].max(spec.width);
            }
        }
        CollapseModel { row_v, h_line, v_width }
    }

    /// Column widths for an append-only table reflow, computed with the same
    /// rules as `layout_table` so the caller can prove they did not change.
    fn table_col_widths_for_append(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        rows: &[(Option<NodeId>, Vec<NodeId>)],
        cells: &[TableCellPos],
        ncols: usize,
        avail: f32,
        collapse: Option<&CollapseModel>,
    ) -> Vec<f32> {
        if style.table_layout == TableLayout::Fixed {
            return self.table_fixed_column_widths(node, rows, ncols, avail);
        }
        let (min_w, max_w, fixed, pct) = self.table_column_sizes(
            cells,
            ncols,
            avail,
            collapse.map(|m| m.v_width.as_slice()),
        );
        let mut col_w = vec![0.0f32; ncols];
        let mut pinned = 0.0f32;
        let mut free: Vec<usize> = Vec::new();
        for i in 0..ncols {
            if let Some(p) = pct[i] {
                col_w[i] = (p * avail).max(min_w[i]);
                pinned += col_w[i];
            } else if let Some(fixed_w) = fixed[i] {
                col_w[i] = fixed_w.max(min_w[i]);
                pinned += col_w[i];
            } else {
                free.push(i);
            }
        }
        let free_avail = (avail - pinned).max(0.0);
        let sum_min: f32 = free.iter().map(|i| min_w[*i]).sum();
        let sum_max: f32 = free.iter().map(|i| max_w[*i]).sum();
        if !free.is_empty() && free_avail <= sum_min {
            for i in &free {
                col_w[*i] = min_w[*i];
            }
        } else if !free.is_empty() && free_avail >= sum_max {
            let extra = free_avail - sum_max;
            for i in &free {
                let share = if sum_max > 0.0 {
                    extra * max_w[*i] / sum_max
                } else {
                    extra / free.len() as f32
                };
                col_w[*i] = max_w[*i] + share;
            }
        } else if !free.is_empty() {
            let need = sum_max - free_avail;
            let slack_total: f32 = free.iter().map(|i| max_w[*i] - min_w[*i]).sum();
            for i in &free {
                let slack = max_w[*i] - min_w[*i];
                let cut = if slack_total > 0.0 {
                    need * slack / slack_total
                } else {
                    need / free.len() as f32
                };
                col_w[*i] = (max_w[*i] - cut).max(min_w[*i]);
            }
        }
        let total: f32 = col_w.iter().sum();
        if total > avail + 0.01 {
            let slack: f32 = (0..ncols)
                .filter(|i| pct[*i].is_some())
                .map(|i| (col_w[i] - min_w[i]).max(0.0))
                .sum();
            if slack > 0.0 {
                let mut excess = total - avail;
                for i in 0..ncols {
                    if pct[i].is_none() {
                        continue;
                    }
                    let room = (col_w[i] - min_w[i]).max(0.0);
                    let cut = (excess * room / slack).min(room);
                    col_w[i] -= cut;
                    excess -= cut;
                }
            }
        }
        col_w
    }

    fn cell_x_and_width(
        &self,
        pos: &TableCellPos,
        col_w: &[f32],
        spacing: f32,
        collapse: Option<&CollapseModel>,
        content: Rect,
        table_border_x: f32,
    ) -> (f32, f32) {
        let (x, mut width) = if let Some(m) = collapse {
            let mut x = table_border_x + m.v_width[0] / 2.0;
            for i in 0..pos.col {
                x += col_w[i];
            }
            let mut width = 0.0;
            for i in pos.col..(pos.col + pos.colspan).min(col_w.len()) {
                width += col_w[i];
            }
            (x, width)
        } else {
            let mut x = content.x + spacing;
            for i in 0..pos.col {
                x += col_w[i] + spacing;
            }
            let mut width = 0.0;
            for i in pos.col..(pos.col + pos.colspan).min(col_w.len()) {
                width += col_w[i];
            }
            width += spacing * (pos.colspan.saturating_sub(1)) as f32;
            (x, width)
        };
        width = width.max(0.0);
        (x, width)
    }

    /// Lay out one appended (or replaced last) table row with fixed column
    /// widths and the table's fresh border grid.
    fn layout_row_for_append(
        &mut self,
        row_node: NodeId,
        ri: usize,
        cells: &[TableCellPos],
        col_w: &[f32],
        spacing: f32,
        collapse: Option<&CollapseModel>,
        content: Rect,
        table_border_x: f32,
        row_y: f32,
        depth: u32,
    ) -> LayoutBox {
        let rs = self.style_of(row_node);
        let mut kids = Vec::new();
        let mut row_h = 0.0f32;
        for pos in cells.iter().filter(|p| p.row == ri) {
            let (x, width) = self.cell_x_and_width(
                pos,
                col_w,
                spacing,
                collapse,
                content,
                table_border_x,
            );
            if let Some(m) = collapse {
                self.cell_border = Some(Edges::new(
                    m.h_line[ri].width / 2.0,
                    m.row_v[ri][(pos.col + pos.colspan).min(m.v_width.len() - 1)]
                        .width
                        / 2.0,
                    m.h_line[ri + 1].width / 2.0,
                    m.row_v[ri][pos.col].width / 2.0,
                ));
            }
            let min_text = self.texts.len();
            let min_image = self.images_out.len();
            let mut b = self.layout_element(
                pos.node,
                None,
                x,
                row_y,
                width,
                None,
                Some(width),
                None,
                LayoutKind::TableCell,
                depth + 1,
            );
            if collapse.is_some() {
                b.paint_border = false;
            }
            let outer_h = b.rect.h + b.margin.vertical();
            row_h = row_h.max(outer_h);
            kids.push((b, min_text, min_image, outer_h));
        }
        if let Length::Px(h) = rs.height {
            row_h = row_h.max(h);
        }
        let mut children = Vec::with_capacity(kids.len());
        for (mut b, min_text, min_image, outer_h) in kids {
            let extra = (row_h - outer_h).max(0.0);
            if extra > 0.01 {
                let align = match b.style.vertical_align {
                    VerticalAlign::Middle => extra / 2.0,
                    VerticalAlign::Bottom => extra,
                    _ => 0.0,
                };
                if align > 0.0 {
                    let (rect, content_rect) = (b.rect, b.content);
                    self.shift_owned(&mut b, min_text, min_image, 0.0, align);
                    b.rect = rect;
                    b.content = content_rect;
                }
                b.rect.h += extra;
                b.content.h += extra;
            }
            children.push(b);
        }
        LayoutBox {
            node: Some(row_node),
            pseudo: None,
            tag: self.doc.tag_name(row_node).to_string(),
            style: rs,
            kind: LayoutKind::TableRow,
            rect: Rect::new(content.x, row_y, content.w, row_h),
            content: Rect::new(content.x, row_y, content.w, row_h),
            border: Edges::ZERO,
            padding: Edges::ZERO,
            margin: Edges::ZERO,
            children: children.into_iter().map(ChildBox::new).collect(),
            collapsed_edges: Vec::new(),
            paint_border: true,
            clip: false,
            form: None,
            image: None,
            svg: None,
            scroll_size: Size::ZERO,
            paint_bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
            collapsed_top: 0.0,
            collapsed_bottom: 0.0,
            abs_cb: None,
            grid_tracks: None,
        }
    }

    fn cells_of(&self, row: NodeId) -> Vec<NodeId> {
        let mut cells = Vec::new();
        for c in self.doc.children(row) {
            if self.doc.is_element(*c) && self.style_of(*c).display == Display::TableCell {
                cells.push(*c);
            }
        }
        cells
    }

    fn colspan(&self, cell: NodeId) -> usize {
        self.doc
            .attr(cell, "colspan")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1)
            .min(20)
            .max(1)
    }
}

#[derive(Clone, Copy)]
struct TableCellPos {
    node: NodeId,
    row: usize,
    col: usize,
    colspan: usize,
    rowspan: usize,
}

/// Spread a colspan's excess over the columns it covers. Chromium uses the
/// existing preferred widths as weights; falling back to equal shares keeps a
/// table of empty columns from collapsing to zero.
fn distribute_table_excess(widths: &mut [f32], weights: &[f32], amount: f32) {
    if widths.is_empty() || amount <= 0.0 {
        return;
    }
    let total: f32 = weights.iter().sum();
    if total > 0.0 {
        for (w, weight) in widths.iter_mut().zip(weights) {
            *w += amount * *weight / total;
        }
    } else {
        let share = amount / widths.len() as f32;
        for w in widths {
            *w += share;
        }
    }
}

struct InlineToken {
    kind: TokenKind,
    text: String,
    width: f32,
    font: FontSpec,
    line_height: f32,
    height: f32,
    style: Rc<ComputedStyle>,
    node: Option<NodeId>,
    ancestors: Vec<NodeId>,
    /// Bidirectional embedding level of the token, used to put a finished line
    /// into visual order (UAX #9 rule L2).
    level: u8,
}

impl Clone for InlineToken {
    fn clone(&self) -> Self {
        InlineToken {
            kind: self.kind.clone(),
            text: self.text.clone(),
            width: self.width,
            font: self.font.clone(),
            line_height: self.line_height,
            height: self.height,
            style: self.style.clone(),
            node: self.node,
            ancestors: self.ancestors.clone(),
            level: self.level,
        }
    }
}

#[derive(Clone)]
enum TokenKind {
    Text { text: String },
    Space { width: f32 },
    Newline,
    Atomic { node: NodeId },
    /// Horizontal padding, border or margin of an inline box. It widens the
    /// line without contributing glyphs or a break opportunity. A generated
    /// box instead carries its own height so it can size the line and its
    /// host.
    /// `skip_start`/`skip_end` are the parts of `width` that are margin:
    /// they take room on the line but lie outside the inline's border box.
    Box { width: f32, height: f32, skip_start: f32, skip_end: f32 },
}

impl TokenKind {
    fn is_text(&self) -> bool {
        matches!(self, TokenKind::Text { .. })
    }
}

struct PlacedToken {
    token: InlineToken,
    x: f32,
    w: f32,
    space_before: f32,
    /// Which token of the group's token vector produced this placement.
    src_index: Option<usize>,
}

/// ASCII whitespace as CSS collapsible whitespace. Notably NBSP is not here:
/// it is a non-breaking space and must stay inside a word for measurement and
/// line breaking.
/// The line a max-content measurement is building (see `max_content_inline`).
#[derive(Default)]
struct MaxContentLine {
    total: f32,
    widest: f32,
    /// A collapsible space after content, placed only if content follows.
    pending: Option<f32>,
    /// Whether anything but white space is on the line yet; a collapsible
    /// space at the start of a line is removed.
    content: bool,
}

impl MaxContentLine {
    fn space(&mut self, w: f32) {
        if self.content && self.pending.is_none() {
            self.pending = Some(w);
        }
    }

    fn push(&mut self, w: f32) {
        if let Some(s) = self.pending.take() {
            self.total += s;
        }
        self.total += w;
        self.content = true;
    }

    fn break_line(&mut self) {
        self.widest = self.widest.max(self.total);
        self.total = 0.0;
        self.pending = None;
        self.content = false;
    }
}

fn is_css_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{000C}')
}

fn collect_box_nodes(b: &LayoutBox, out: &mut Vec<NodeId>) {
    // Generated boxes are not owned by their host: listing the host here made
    // `shift_box` move the host's text fragments along with the icon, so every
    // label was painted twice at two different offsets.
    if b.pseudo.is_some() {
        return;
    }
    if let Some(n) = b.node {
        out.push(n);
    }
    for c in &b.children {
        collect_box_nodes(c, out);
    }
}

/// Finds the bounding box of a named `grid-template-areas` cell.
#[derive(Clone, Copy, PartialEq)]
enum LineKind {
    Start,
    End,
}

/// Resolve a row placement to a 0-based grid line index. Unlike columns, a row
/// line past the explicit template is legal: it creates implicit rows, so only
/// negative lines (which count back from the explicit end) are clamped.
fn row_line(
    placement: &GridPlacement,
    names: &[Vec<String>],
    explicit_rows: usize,
    kind: LineKind,
) -> Option<usize> {
    match placement {
        GridPlacement::Line(l) => {
            let idx = if *l < 0 {
                explicit_rows.saturating_sub(((-*l) as usize).saturating_sub(1))
            } else {
                (*l).max(1) as usize - 1
            };
            Some(idx)
        }
        // A name that matches no line resolves to the last explicit line, the
        // way Chromium places `grid-column: some-unknown-name` in the final
        // track instead of dropping the placement.
        GridPlacement::Named(name, occurrence) => {
            Some(named_line_index(names, name, *occurrence, kind).unwrap_or(explicit_rows))
        }
        GridPlacement::Auto | GridPlacement::Span(_) => None,
    }
}

/// Resolve a column placement to a 0-based grid line index. `limit` is the
/// number of usable lines (tracks for a start line, tracks + 1 for an end).
struct GridSpanItem {
    col: usize,
    end: usize,
    contribution: f32,
}

/// CSS Grid §11.5.1: distribute one batch of spanning items' contributions
/// across their spanned tracks. `to_growth` picks growth limits instead of
/// base sizes. Space first fills each affected track up to its limit (finite
/// growth limits freeze base growth; infinite ones absorb space), then leftover
/// goes to tracks selected by `beyond` (or every affected track if none).
fn grid_distribute_span_batch(
    tracks: &[GridTrack],
    base: &mut [f32],
    growth: &mut [Option<f32>],
    affected_filter: &dyn Fn(&GridTrack) -> bool,
    beyond: &dyn Fn(&GridTrack) -> bool,
    items: &[GridSpanItem],
    gap_x: f32,
    to_growth: bool,
) {
    let ncols = tracks.len();
    let mut planned = vec![0.0f32; ncols];
    for item in items {
        let end = item.end.min(ncols);
        if item.col >= end {
            continue;
        }
        let mut sum = gap_x * (end - item.col).saturating_sub(1) as f32;
        for i in item.col..end {
            sum += if to_growth {
                growth[i].unwrap_or(base[i])
            } else {
                base[i]
            };
        }
        let mut remaining = (item.contribution - sum).max(0.0);
        if remaining <= 0.01 {
            continue;
        }
        let affected: Vec<usize> = (item.col..end)
            .filter(|&i| {
                tracks
                    .get(i)
                    .is_some_and(|t| t.receives_span() && affected_filter(t))
            })
            .collect();
        if affected.is_empty() {
            continue;
        }
        let mut inc = vec![0.0f32; affected.len()];
        let mut active: Vec<usize> = (0..affected.len()).collect();
        while remaining > 0.01 && !active.is_empty() {
            let share = remaining / active.len() as f32;
            let mut consumed = 0.0f32;
            let mut next_active = Vec::new();
            for &idx in &active {
                let i = affected[idx];
                let (current, limit) = if to_growth {
                    let current = growth[i].unwrap_or(base[i]) + inc[idx];
                    let limit = growth[i].unwrap_or(f32::INFINITY);
                    (current, limit)
                } else {
                    let current = base[i] + inc[idx];
                    let limit = growth[i].unwrap_or(f32::INFINITY);
                    (current, limit)
                };
                let cap = (limit - current).max(0.0);
                let add = if cap.is_finite() { share.min(cap) } else { share };
                inc[idx] += add;
                consumed += add;
                if cap - add > 0.001 || cap.is_infinite() {
                    next_active.push(idx);
                }
            }
            remaining -= consumed;
            if consumed <= 0.001 {
                break;
            }
            active = next_active;
        }
        if remaining > 0.01 {
            let mut targets: Vec<usize> = affected
                .iter()
                .enumerate()
                .filter(|(_, i)| tracks.get(**i).is_some_and(|t| beyond(t)))
                .map(|(idx, _)| idx)
                .collect();
            if targets.is_empty() {
                targets = (0..affected.len()).collect();
            }
            let share = remaining / targets.len() as f32;
            for idx in targets {
                inc[idx] += share;
            }
        }
        for (idx, &i) in affected.iter().enumerate() {
            if inc[idx] > planned[i] {
                planned[i] = inc[idx];
            }
        }
    }
    for i in 0..ncols {
        let p = planned[i];
        if p <= 0.0 {
            continue;
        }
        if to_growth {
            growth[i] = Some(match growth[i] {
                Some(g) => (g + p).max(base[i]),
                None => base[i] + p,
            });
        } else {
            base[i] += p;
            if let Some(g) = growth[i] {
                if g < base[i] {
                    growth[i] = Some(base[i]);
                }
            }
        }
    }
}

fn column_line(
    placement: &GridPlacement,
    names: &[Vec<String>],
    limit: usize,
    kind: LineKind,
) -> Option<usize> {
    if limit == 0 {
        return None;
    }
    match placement {
        GridPlacement::Line(l) => {
            let idx = if *l < 0 {
                // `-1` is the final line, `-2` the one before it.
                limit.saturating_sub(((-*l) as usize).saturating_sub(1))
            } else {
                (*l).max(1) as usize - 1
            };
            Some(idx.min(limit - 1))
        }
        GridPlacement::Named(name, occurrence) => Some(
            named_line_index(names, name, *occurrence, kind)
                .unwrap_or(limit - 1)
                .min(limit - 1),
        ),
        GridPlacement::Auto | GridPlacement::Span(_) => None,
    }
}

/// The index of the `occurrence`-th grid line carrying `name`. Like Chromium,
/// a start placement also matches a line named `<name>-start` and an end
/// placement one named `<name>-end`, so `grid-column: content` finds a
/// `[content-start]` line (MDN's homepage is built on exactly that).
fn named_line_index(names: &[Vec<String>], name: &str, occurrence: u16, kind: LineKind) -> Option<usize> {
    if let Some(idx) = find_named_line(names, name, occurrence) {
        return Some(idx);
    }
    let suffix = match kind {
        LineKind::Start => "-start",
        LineKind::End => "-end",
    };
    find_named_line(names, &format!("{name}{suffix}"), occurrence)
}

fn find_named_line(names: &[Vec<String>], name: &str, occurrence: u16) -> Option<usize> {
    let mut seen = 0u16;
    for (idx, line) in names.iter().enumerate() {
        if line.iter().any(|n| n == name) {
            seen += 1;
            if seen == occurrence.max(1) {
                return Some(idx);
            }
        }
    }
    None
}

fn area_bounds(areas: &[Vec<String>], name: &str) -> Option<(usize, usize, usize, usize)> {
    let mut bounds: Option<(usize, usize, usize, usize)> = None;
    for (r, row) in areas.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell == name {
                bounds = Some(match bounds {
                    Some((r0, c0, r1, c1)) => (r0.min(r), c0.min(c), r1.max(r), c1.max(c)),
                    None => (r, c, r, c),
                });
            }
        }
    }
    bounds
}

fn translate_box(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.rect.x += dx;
    b.rect.y += dy;
    b.content.x += dx;
    b.content.y += dy;
    for c in &mut b.children {
        translate_box(c, dx, dy);
    }
    for t in &mut b.children {
        let _ = t;
    }
    if let Some(img) = &mut b.image {
        let _ = img;
    }
}

/// A set of adjoining vertical margins: the largest positive and the most
/// negative, whose sum is the used margin (CSS 2.1 8.3.1). Collapsing is
/// associative, which lets a block hand its children's margins to its parent.
#[derive(Clone, Copy, Default, PartialEq)]
struct MarginStrut {
    pos: f32,
    neg: f32,
}

impl MarginStrut {
    fn zero() -> MarginStrut {
        MarginStrut { pos: 0.0, neg: 0.0 }
    }

    fn new(m: f32) -> MarginStrut {
        MarginStrut { pos: m.max(0.0), neg: m.min(0.0) }
    }

    fn add(self, m: f32) -> MarginStrut {
        MarginStrut { pos: self.pos.max(m.max(0.0)), neg: self.neg.min(m.min(0.0)) }
    }

    fn add_strut(self, other: MarginStrut) -> MarginStrut {
        MarginStrut { pos: self.pos.max(other.pos), neg: self.neg.min(other.neg) }
    }

    fn value(&self) -> f32 {
        self.pos + self.neg
    }

    fn is_zero(&self) -> bool {
        self.pos == 0.0 && self.neg == 0.0
    }
}

/// Absolute/fixed boxes, floats, inline-blocks, flex/grid items and scroll
/// containers establish independent formatting contexts: their children's
/// margins never collapse with their own (CSS 2.1 9.4.1).
/// A block container with `column-count` above 1 or a `column-width`.
fn is_multicol(style: &ComputedStyle) -> bool {
    style.column_count > 1 || style.column_width.is_some()
}

/// Distributes a spanning item's intrinsic width over the columns it covers.
/// Tracks with a finite growth limit freeze at that limit; leftover space goes
/// to the tracks that can still grow, equally (CSS Grid §12.5).
fn distribute_intrinsic_spans(
    cols: &mut [f32],
    limits: &[f32],
    spans: &mut Vec<(usize, usize, f32)>,
    gap: f32,
) {
    spans.sort_by_key(|(_, span, _)| *span);
    for &(start, span, w) in spans.iter() {
        if start >= cols.len() {
            continue;
        }
        let end = (start + span).min(cols.len());
        let have = cols[start..end].iter().sum::<f32>()
            + gap * (end - start).saturating_sub(1) as f32;
        let mut extra = w - have;
        if extra <= 0.01 {
            continue;
        }
        let mut active: Vec<usize> = (start..end)
            .filter(|&i| cols[i] + 0.01 < limits[i])
            .collect();
        while extra > 0.01 && !active.is_empty() {
            let share = extra / active.len() as f32;
            let mut consumed = 0.0f32;
            let mut next = Vec::new();
            for &i in &active {
                let room = (limits[i] - cols[i]).max(0.0);
                let add = room.min(share);
                cols[i] += add;
                consumed += add;
                if room - add > 0.01 {
                    next.push(i);
                }
            }
            if consumed <= 0.001 {
                break;
            }
            extra -= consumed;
            active = next;
        }
    }
}

fn establishes_bfc(style: &ComputedStyle, kind: LayoutKind) -> bool {
    if is_multicol(style) {
        return true;
    }
    // A table cell or caption is a block formatting context root too: the
    // 3px top margin of Hacker News' vote arrow stays inside its cell
    // instead of collapsing out of it.
    matches!(
        kind,
        LayoutKind::Flex
            | LayoutKind::Grid
            | LayoutKind::Table
            | LayoutKind::TableCell
            | LayoutKind::TableCaption
    )
        || style.flow_root
        || style.float != Float::None
        || style.position.is_out_of_flow()
        || style.display == Display::InlineBlock
        || style.display == Display::InlineFlex
        || style.display == Display::InlineGrid
        || style.display == Display::InlineTable
        || style.overflow_x != Overflow::Visible
        || style.overflow_y != Overflow::Visible
}

/// Puts a finished line into visual order and re-spaces it.
///
/// A space is a boundary between two words, so it has to travel with the
/// boundary: reversing a run keeps the space between the two words it separated
/// (now on the other side of the pair), and at a level change the space sits
/// where the two runs meet instead of at the start of the line.
fn reorder_visual(line: &mut Vec<PlacedToken>) {
    if line.len() < 2 {
        return;
    }
    let levels: Vec<u8> = line.iter().map(|p| p.token.level).collect();
    // Maximal runs of one embedding level, in logical order.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in 0..levels.len() {
        match runs.last_mut() {
            Some(last) if levels[last.0] == levels[i] => last.1 = i + 1,
            _ => runs.push((i, i + 1)),
        }
    }
    if runs.len() == 1 && levels[0] % 2 == 0 {
        return;
    }
    let run_levels: Vec<u8> = runs.iter().map(|(start, _)| levels[*start]).collect();
    let run_order = crate::bidi::reorder(&run_levels);
    let spaces: Vec<f32> = line.iter().map(|p| p.space_before).collect();
    let mut taken: Vec<Option<PlacedToken>> = std::mem::take(line).into_iter().map(Some).collect();
    let mut ordered: Vec<PlacedToken> = Vec::with_capacity(taken.len());
    for (position, &run) in run_order.iter().enumerate() {
        let (start, end) = runs[run];
        // The space at the junction with the run placed before this one sits at
        // the logical boundary between the two runs.
        let entry_gap = if position == 0 {
            0.0
        } else {
            let previous = run_order[position - 1];
            spaces[runs[previous].0.max(start)]
        };
        let reversed = levels[start] % 2 == 1;
        let indices: Vec<usize> = if reversed {
            (start..end).rev().collect()
        } else {
            (start..end).collect()
        };
        for (offset, index) in indices.into_iter().enumerate() {
            let mut placed = taken[index].take().expect("each token is placed once");
            placed.space_before = if offset == 0 {
                entry_gap
            } else if reversed {
                spaces[index + 1]
            } else {
                spaces[index]
            };
            ordered.push(placed);
        }
    }
    // Positions were assigned in logical order; the visual sequence needs its
    // own left-to-right walk.
    let mut cursor = 0.0;
    for placed in ordered.iter_mut() {
        placed.x = cursor + placed.space_before;
        cursor = placed.x + placed.w;
    }
    *line = ordered;
}

/// Picks each token's embedding level. Numbers are the interesting case: rule
/// W2 makes a number that follows right-to-left text an Arabic number, so it
/// stays inside the right-to-left run instead of jumping to the far side of
/// the line (`العدد 2024` keeps the year next to the word it belongs to).
fn assign_levels(tokens: &mut [InlineToken], base: u8) {
    use crate::bidi::TextDir;
    let mut run_level = base;
    for token in tokens.iter_mut() {
        match &token.kind {
            TokenKind::Text { text } => {
                let level = match crate::bidi::text_dir(text) {
                    TextDir::Rtl => 1,
                    TextDir::Ltr => {
                        if base == 1 {
                            2
                        } else {
                            0
                        }
                    }
                    TextDir::Number | TextDir::Neutral => run_level,
                };
                if !matches!(crate::bidi::text_dir(text), TextDir::Neutral) {
                    run_level = level;
                }
                token.level = level;
            }
            TokenKind::Space { .. } => token.level = run_level,
            _ => {}
        }
    }
}

fn push_box_token(
    style: &ComputedStyle,
    line_height: f32,
    width: f32,
    skip_start: f32,
    skip_end: f32,
    node: NodeId,
    ancestors: &[NodeId],
    out: &mut Vec<InlineToken>,
) {
    out.push(InlineToken {
        kind: TokenKind::Box { width, height: 0.0, skip_start, skip_end },
        text: String::new(),
        width,
        font: FontSpec::from_style(style),
        line_height,
        height: 0.0,
        style: Rc::new(style.clone()),
        node: Some(node),
        ancestors: ancestors.to_vec(),
        level: crate::bidi::base_level(style.direction),
    });
}

/// The top of an atomic inline box after applying its `vertical-align`.
fn aligned_top(token: &InlineToken, baseline: f32, line_top: f32, line_h: f32) -> f32 {
    let size = token.font.size;
    let on_baseline = baseline - token.height;
    match token.style.vertical_align {
        VerticalAlign::Baseline => on_baseline,
        VerticalAlign::Top | VerticalAlign::TextTop => line_top,
        VerticalAlign::Bottom | VerticalAlign::TextBottom => line_top + line_h - token.height,
        VerticalAlign::Middle => baseline - size * 0.25 - token.height / 2.0,
        VerticalAlign::Sub => on_baseline + size * 0.2,
        VerticalAlign::Super => on_baseline - size * 0.35,
        VerticalAlign::Length(v) => on_baseline - v,
    }
}

/// Style for the anonymous block box that wraps a run of bare text in a flex
/// container: it inherits the container's text properties but none of its box
/// geometry (CSS Flexbox 1 §4).
fn anonymous_text_style(parent: &ComputedStyle) -> ComputedStyle {
    let mut s = parent.clone();
    s.display = Display::Block;
    s.position = Position::Static;
    s.float = Float::None;
    s.width = Length::Auto;
    s.height = Length::Auto;
    s.min_width = Length::Auto;
    s.max_width = Length::Auto;
    s.min_height = Length::Auto;
    s.max_height = Length::Auto;
    s.margin = EdgesLength::zero();
    s.padding = EdgesLength::zero();
    s.border_width = EdgesLength::zero();
    s.flex_grow = 0.0;
    s.flex_shrink = 1.0;
    s.flex_basis = Length::Auto;
    s.align_self = Align::Auto;
    s.order = 0;
    s
}

fn apply_text_transform(text: &str, transform: TextTransform) -> String {
    match transform {
        TextTransform::None => text.to_string(),
        TextTransform::Uppercase => text.to_uppercase(),
        TextTransform::Lowercase => text.to_lowercase(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut start = true;
            for c in text.chars() {
                if c.is_alphanumeric() {
                    if start {
                        out.extend(c.to_uppercase());
                    } else {
                        out.push(c);
                    }
                    start = false;
                } else {
                    out.push(c);
                    start = true;
                }
            }
            out
        }
    }
}

pub fn font_spec_for(style: &ComputedStyle) -> FontSpec {
    let _ = FontStyle::Normal;
    FontSpec::from_style(style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use veyra_common::Url;
    use veyra_css::StyleEngine;
    use veyra_html::parse_document;

    fn build(html: &str, css: &str, width: f32) -> (Document, LayoutTree) {
        let base = Url::parse("https://example.com/").unwrap();
        let (doc, _) = parse_document(html, base);
        let mut styles = StyleEngine::new();
        styles.set_viewport(width, 800.0);
        styles.add_stylesheet(css, &doc.base_url);
        styles.compute(&doc);
        let tree = layout_document(&doc, &styles, &crate::font::SimpleMeasure, &crate::font::NoImages, Size::new(width, 800.0));
        (doc, tree)
    }

    fn assert_same_layout(a: &LayoutTree, b: &LayoutTree, path: &str) {
        fn walk(a: &LayoutBox, b: &LayoutBox, path: &str) {
            assert_eq!(a.node, b.node, "box node differs at {path}");
            let (ra, rb) = (a.rect, b.rect);
            assert!(
                (ra.x - rb.x).abs() < 0.05
                    && (ra.y - rb.y).abs() < 0.05
                    && (ra.w - rb.w).abs() < 0.05
                    && (ra.h - rb.h).abs() < 0.05,
                "<{}> at {path}: {:?} vs {:?}",
                a.tag,
                ra,
                rb
            );
            assert_eq!(a.children.len(), b.children.len(), "child count differs at {path}");
            for (i, (ca, cb)) in a.children.iter().zip(&b.children).enumerate() {
                walk(ca, cb, &format!("{path}/{i}"));
            }
        }
        let (Some(ra), Some(rb)) = (a.root.as_ref(), b.root.as_ref()) else {
            panic!("one tree has no root");
        };
        walk(ra, rb, "");
        assert_eq!(a.texts.len(), b.texts.len(), "text fragment count differs");
        for (ta, tb) in a.texts.iter().zip(&b.texts) {
            assert_eq!(ta.text, tb.text);
            assert!(
                (ta.rect.x - tb.rect.x).abs() < 0.05
                    && (ta.rect.y - tb.rect.y).abs() < 0.05,
                "text {:?} at {:?} vs {:?}",
                ta.text,
                ta.rect,
                tb.rect
            );
        }
        assert_eq!(a.images.len(), b.images.len(), "image count differs");
    }

    /// A reflow that grows one block must land on exactly the layout a full
    /// pass gives: the block is laid out again, every following sibling is
    /// shifted, and the ancestors grow.
    #[test]
    fn incremental_relayout_matches_a_full_layout() {
        let html = "<div id=panel><p id=t>one</p></div>\
                    <div id=side><div class=thumb></div><p>side</p></div>\
                    <div id=tail><span>tail</span></div>";
        let css = "body{margin:0;font-size:16px} p{margin:0} \
                   #side{position:relative} .thumb{float:left;width:20px;height:40px;background:#ccc}";
        let base = Url::parse("https://example.com/").unwrap();
        let (mut doc, _) = parse_document(html, base);
        let mut styles = StyleEngine::new();
        styles.set_viewport(300.0, 800.0);
        styles.add_stylesheet(css, &doc.base_url);
        styles.compute(&doc);
        let viewport = Size::new(300.0, 800.0);
        let mut tree = layout_document(
            &doc,
            &styles,
            &crate::font::SimpleMeasure,
            &crate::font::NoImages,
            viewport,
        );
        let panel = doc.get_element_by_id("panel").unwrap();
        let t = doc.get_element_by_id("t").unwrap();
        let before = tree.boxes[&panel];
        // Long enough to wrap onto three lines at 300px.
        doc.set_text_content(
            t,
            "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen",
        );
        styles.restyle_subtree(&doc, panel);
        let accepted = relayout_subtree(
            &doc,
            &styles,
            &crate::font::SimpleMeasure,
            &crate::font::NoImages,
            viewport,
            &mut tree,
            &[t],
        );
        assert!(accepted, "the panel and its following siblings can be proved safe");
        assert!(tree.boxes[&panel].h > before.h, "the panel grew");
        let full = layout_document(
            &doc,
            &styles,
            &crate::font::SimpleMeasure,
            &crate::font::NoImages,
            viewport,
        );
        assert_same_layout(&tree, &full, "panel");
    }

    /// A node removed from the document is in the dirty list but has no box,
    /// and must not cost a full pass.
    #[test]
    fn a_detached_dirty_node_does_not_force_a_full_layout() {
        let (mut doc, mut styles) = styled_page();
        let t = doc.get_element_by_id("t").unwrap();
        let panel = doc.get_element_by_id("panel").unwrap();
        let viewport = Size::new(300.0, 800.0);
        let mut tree = layout_document(
            &doc, &styles, &crate::font::SimpleMeasure, &crate::font::NoImages, viewport,
        );
        let detached = doc.create_element("div");
        doc.set_text_content(
            t,
            "one two three four five six seven eight nine ten eleven twelve thirteen",
        );
        styles.restyle_subtree(&doc, panel);
        let accepted = relayout_subtree(
            &doc, &styles, &crate::font::SimpleMeasure, &crate::font::NoImages, viewport,
            &mut tree, &[t, detached],
        );
        assert!(accepted, "the detached node is skipped");
        let full = layout_document(
            &doc, &styles, &crate::font::SimpleMeasure, &crate::font::NoImages, viewport,
        );
        assert_same_layout(&tree, &full, "detached");
    }

    /// An out-of-flow badge inside a shifted sibling: one pinned to the bottom
    /// of its own card moves with the shift, one hung from the top of a card
    /// that does not move stays put. Both must land where a full pass puts them.
    #[test]
    fn out_of_flow_boxes_in_a_shifted_sibling_match_a_full_layout() {
        let html = "<div id=panel><p id=t>one</p></div>\
                    <div id=side><div class=pinned style='position:absolute;bottom:6px;right:6px;\
                    width:30px;height:20px'></div></div>\
                    <div id=late><div class=hung style='position:absolute;top:2px;left:2px;\
                    width:10px;height:10px'></div></div>";
        let css = "body{margin:0;font-size:16px} p{margin:0}\
                   #side{position:relative;height:60px} #late{height:40px}";
        let base = Url::parse("https://example.com/").unwrap();
        let (mut doc, _) = parse_document(html, base);
        let mut styles = StyleEngine::new();
        styles.set_viewport(300.0, 800.0);
        styles.add_stylesheet(css, &doc.base_url);
        styles.compute(&doc);
        let viewport = Size::new(300.0, 800.0);
        let mut tree = layout_document(
            &doc, &styles, &crate::font::SimpleMeasure, &crate::font::NoImages, viewport,
        );
        let panel = doc.get_element_by_id("panel").unwrap();
        let t = doc.get_element_by_id("t").unwrap();
        doc.set_text_content(
            t,
            "one two three four five six seven eight nine ten eleven twelve thirteen fourteen",
        );
        styles.restyle_subtree(&doc, panel);
        let pinned = doc.query_selector(doc.root, ".pinned").unwrap();
        let hung = doc.query_selector(doc.root, ".hung").unwrap();
        let before_pinned = tree.boxes[&pinned];
        let before_hung = tree.boxes[&hung];
        let accepted = relayout_subtree(
            &doc, &styles, &crate::font::SimpleMeasure, &crate::font::NoImages, viewport,
            &mut tree, &[t],
        );
        assert!(accepted, "an out-of-flow box no longer blocks the shift");
        assert!(tree.boxes[&pinned].y > before_pinned.y, "the pinned badge rode down");
        assert_eq!(tree.boxes[&hung].y, before_hung.y, "the hung badge stayed");
        let full = layout_document(
            &doc, &styles, &crate::font::SimpleMeasure, &crate::font::NoImages, viewport,
        );
        assert_same_layout(&tree, &full, "abs");
    }

    fn styled_page() -> (Document, StyleEngine) {
        let base = Url::parse("https://example.com/").unwrap();
        let (doc, _) = parse_document(
            "<div id=panel><p id=t>one</p></div><div id=tail><span>tail</span></div>",
            base,
        );
        let mut styles = StyleEngine::new();
        styles.set_viewport(300.0, 800.0);
        styles.add_stylesheet("body{margin:0;font-size:16px} p{margin:0}", &doc.base_url);
        styles.compute(&doc);
        (doc, styles)
    }

    #[test]
    fn unloaded_lazy_image_has_no_placeholder_height() {
        let (doc, tree) = build(
            "<img id=l loading=lazy src=a.png><img id=e src=b.png>",
            "body{margin:0}",
            500.0,
        );
        let l = tree.boxes[&doc.get_element_by_id("l").unwrap()];
        let e = tree.boxes[&doc.get_element_by_id("e").unwrap()];
        // Chromium leaves a deferred image with no dimensions at 0x0 until it
        // is fetched; an eager image keeps the replaced-element placeholder.
        assert_eq!((l.w, l.h), (0.0, 0.0), "lazy image reserved space");
        assert_eq!((e.w, e.h), (300.0, 150.0), "eager placeholder changed");
    }

    #[test]
    fn block_stacking_and_margins() {
        let (doc, tree) = build(
            "<div id=a style='height:50px'></div><div id=b style='height:30px;margin-top:10px'></div>",
            "",
            500.0,
        );
        let a = doc.get_element_by_id("a").unwrap();
        let b = doc.get_element_by_id("b").unwrap();
        let ra = tree.boxes[&a];
        let rb = tree.boxes[&b];
        assert_eq!(ra.y, 8.0);
        assert_eq!(rb.y, ra.bottom() + 10.0);
    }

    #[test]
    fn inline_text_wraps() {
        let (_, tree) = build(
            "<p>one two three four five six seven eight nine ten eleven twelve</p>",
            "body{margin:0} p{width:100px;margin:0;font-size:16px}",
            300.0,
        );
        assert!(tree.texts.len() > 3, "text should be split into words");
        let max_right = tree.texts.iter().map(|t| t.rect.right()).fold(0.0, f32::max);
        assert!(max_right <= 101.0, "text overflowed: {max_right}");
        let ys: std::collections::HashSet<i32> = tree.texts.iter().map(|t| t.rect.y as i32).collect();
        assert!(ys.len() > 1, "expected multiple lines");
    }

    #[test]
    fn closed_details_lay_out_only_the_summary() {
        let css = "body{margin:0} summary{display:block;height:20px;margin:0}";
        let (doc, tree) = build(
            "<details id=d><summary>s</summary><div id=c style='height:50px'></div></details>\
             <div id=after style='height:10px'></div>",
            css,
            500.0,
        );
        let details = tree.boxes[&doc.get_element_by_id("d").unwrap()];
        let after = tree.boxes[&doc.get_element_by_id("after").unwrap()];
        assert_eq!(details.h, 20.0, "closed details height");
        assert_eq!(after.y, 20.0, "closed details content leaked into flow");
        assert!(!tree.boxes.contains_key(&doc.get_element_by_id("c").unwrap()));

        let (doc, tree) = build(
            "<details id=d open><summary>s</summary><div id=c style='height:50px'></div></details>",
            css,
            500.0,
        );
        let details = tree.boxes[&doc.get_element_by_id("d").unwrap()];
        let child = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert_eq!((details.h, child.y, child.h), (70.0, 20.0, 50.0));
    }

    #[test]
    fn hyphen_is_a_soft_wrap_opportunity() {
        let (_, tree) = build(
            "<p>well-known</p>",
            "body{margin:0} p{margin:0;font-size:16px;width:50px}",
            300.0,
        );
        let lines: std::collections::HashSet<i32> =
            tree.texts.iter().map(|t| t.rect.y as i32).collect();
        assert!(lines.len() >= 2, "hyphenated word did not wrap: {lines:?}");
    }

    #[test]
    fn nbsp_is_not_a_word_separator_for_intrinsic_width() {
        let (doc, tree) = build(
            "<div id=x>foo\u{00a0}bar</div>",
            "body{margin:0} #x{width:min-content;font-size:16px}",
            500.0,
        );
        let w = tree.boxes[&doc.get_element_by_id("x").unwrap()].w;
        assert!(w > 50.0, "NBSP split the word: width {w}");
    }

    #[test]
    fn word_spacing_widens_max_content() {
        let (doc, tree) = build(
            "<div id=x>a b</div>",
            "body{margin:0} #x{width:max-content;font-size:16px;word-spacing:20px}",
            500.0,
        );
        let w = tree.boxes[&doc.get_element_by_id("x").unwrap()].w;
        assert!(w > 35.0, "word-spacing was not measured: width {w}");
    }

    #[test]
    fn min_max_height_applies_when_parent_height_is_auto() {
        let (doc, tree) = build(
            "<div id=a style='min-height:100px;height:20px'></div>\
             <div id=b style='max-height:40px;height:100px'></div>",
            "body{margin:0}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert_eq!(a.h, 100.0, "min-height ignored: {}", a.h);
        assert_eq!(b.y, 100.0, "clamped sibling should start at 100: {}", b.y);
        assert_eq!(b.h, 40.0, "max-height ignored: {}", b.h);
    }

    #[test]
    fn flex_row_distributes_space() {
        let (doc, tree) = build(
            "<div id=f><div id=a></div><div id=b></div></div>",
            "#f{display:flex;width:300px;height:40px} #a{flex:1;background:red} #b{flex:2}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.w - 100.0).abs() < 1.0, "a width {}", a.w);
        assert!((b.w - 200.0).abs() < 1.0, "b width {}", b.w);
        assert_eq!(a.y, b.y);
    }

    #[test]
    fn grid_places_in_columns() {
        let (doc, tree) = build(
            "<div id=g><div id=a></div><div id=b></div><div id=c></div></div>",
            "#g{display:grid;grid-template-columns:1fr 1fr;gap:10px;width:210px} #g>div{height:20px}",
            400.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert!((a.w - 100.0).abs() < 1.0, "a {}", a.w);
        assert_eq!(a.y, b.y);
        assert!((b.x - (a.right() + 10.0)).abs() < 1.0);
        assert!(c.y > a.bottom());
    }

    #[test]
    fn absolute_bottom_with_auto_height() {
        let (doc, tree) = build(
            "<div id=rel style='position:relative;height:200px'><div id=abs style='position:absolute;bottom:10px;width:50px;padding:5px'>x</div></div>",
            "body{margin:0}",
            500.0,
        );
        let rel = tree.boxes[&doc.get_element_by_id("rel").unwrap()];
        let abs = tree.boxes[&doc.get_element_by_id("abs").unwrap()];
        assert!((abs.bottom() - (rel.bottom() - 10.0)).abs() < 1.5, "abs bottom {} vs {}", abs.bottom(), rel.bottom());
    }

    #[test]
    fn absolute_positioning() {
        let (doc, tree) = build(
            "<div id=rel style='position:relative;height:200px'><div id=abs style='position:absolute;top:10px;left:20px;width:50px;height:50px'></div></div>",
            "body{margin:0}",
            500.0,
        );
        let rel = tree.boxes[&doc.get_element_by_id("rel").unwrap()];
        let abs = tree.boxes[&doc.get_element_by_id("abs").unwrap()];
        assert_eq!(abs.x, rel.x + 0.0 + 0.0 + 20.0);
        assert_eq!(abs.y, rel.y + 10.0);
    }

    #[test]
    fn tables_get_rows_and_cells() {
        let (doc, tree) = build(
            "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>",
            "table{width:200px;border-spacing:0}",
            500.0,
        );
        assert_eq!(doc.query_selector_all(doc.root, "td").len(), 4);
        let cells = doc.query_selector_all(doc.root, "td");
        assert_eq!(tree.boxes[&cells[0]].y, tree.boxes[&cells[1]].y);
        assert!(tree.boxes[&cells[2]].y >= tree.boxes[&cells[0]].bottom());
    }

    #[test]
    fn lists_add_markers() {
        let (_, tree) = build("<ul><li>one</li><li>two</li></ul>", "", 400.0);
        let markers: Vec<_> = tree.texts.iter().filter(|t| t.is_marker).collect();
        assert_eq!(markers.len(), 2);
        assert_eq!(markers[0].text, "•");
    }

    #[test]
    fn details_summary_uses_disclosure_marker_and_inside_advance() {
        let (_, tree) = build(
            "<details><summary id=s>Closed</summary><div style='height:50px'></div></details>",
            "body{margin:0}",
            300.0,
        );
        let markers: Vec<_> = tree.texts.iter().filter(|t| t.is_marker).collect();
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].marker_shape, Some(MarkerShape::DisclosureClosed));
        assert_eq!(markers[0].text, "");
        assert!(markers[0].rect.x.abs() < 0.01, "marker x {}", markers[0].rect.x);
        assert!((markers[0].rect.w - 10.56).abs() < 0.05, "marker w {}", markers[0].rect.w);
        assert!(markers[0].baseline > markers[0].rect.y);
        let text = tree.texts.iter().find(|t| t.text == "Closed").unwrap();
        assert!((text.rect.x - 16.96).abs() < 0.05, "indented text x {}", text.rect.x);

        let (_, open) = build(
            "<details open><summary>Open</summary></details>",
            "body{margin:0}",
            300.0,
        );
        let open_marker = open.texts.iter().find(|t| t.is_marker).unwrap();
        assert_eq!(open_marker.marker_shape, Some(MarkerShape::DisclosureOpen));

        let (_, none) = build(
            "<details><summary style='list-style:none'>None</summary></details>",
            "body{margin:0}",
            300.0,
        );
        assert!(!none.texts.iter().any(|t| t.is_marker));
        let none_text = none.texts.iter().find(|t| t.text == "None").unwrap();
        assert!(none_text.rect.x.abs() < 0.01, "list-style:none text x {}", none_text.rect.x);

        let (_, block) = build(
            "<details><summary style='display:block'>Block</summary></details>",
            "body{margin:0}",
            300.0,
        );
        assert!(!block.texts.iter().any(|t| t.is_marker));
        let block_text = block.texts.iter().find(|t| t.text == "Block").unwrap();
        assert!(block_text.rect.x.abs() < 0.01, "display:block text x {}", block_text.rect.x);

        let (_, second) = build(
            "<details open><summary>One</summary><div></div><summary>Two</summary></details>",
            "body{margin:0}",
            300.0,
        );
        let markers: Vec<_> = second.texts.iter().filter(|t| t.is_marker).collect();
        assert_eq!(markers.len(), 1);
        let one = second.texts.iter().find(|t| t.text == "One").unwrap();
        let two = second.texts.iter().find(|t| t.text == "Two").unwrap();
        assert!((one.rect.x - 16.96).abs() < 0.05, "first summary x {}", one.rect.x);
        assert!(two.rect.x.abs() < 0.01, "second summary x {}", two.rect.x);
    }

    #[test]
    fn border_box_max_width_includes_padding() {
        let (doc, tree) = build(
            "<div id=w style='height:20px'></div>",
            "body{margin:0} #w{box-sizing:border-box;max-width:600px;padding:20px;margin:0 auto}",
            800.0,
        );
        let w = tree.boxes[&doc.get_element_by_id("w").unwrap()];
        assert!((w.w - 600.0).abs() < 1.0, "border-box max-width exceeded: {}", w.w);
        assert!((w.x - 100.0).abs() < 1.0, "centered x {0}", w.x);
    }

    #[test]
    fn max_width_block_is_centered() {
        let (doc, tree) = build(
            "<div id=w style='height:20px'></div>",
            "#w{max-width:600px;margin:0 auto}",
            800.0,
        );
        let w = tree.boxes[&doc.get_element_by_id("w").unwrap()];
        assert!((w.w - 600.0).abs() < 1.0, "width {}", w.w);
        assert!((w.x - 100.0).abs() < 1.0, "centered x {}", w.x);
    }

    #[test]
    fn flex_children_respect_container_padding() {
        let (doc, tree) = build(
            "<div id=f><div id=a></div><div id=b></div></div>",
            "#f{display:flex;width:300px;height:40px;padding:10px;box-sizing:border-box} #a,#b{flex:1}",
            500.0,
        );
        let f = tree.boxes[&doc.get_element_by_id("f").unwrap()];
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.x - (f.x + 10.0)).abs() < 1.0, "a.x {}", a.x);
        assert!((a.w - 140.0).abs() < 1.0, "a.w {}", a.w);
        assert!((b.right() - (f.right() - 10.0)).abs() < 1.0, "b right {}", b.right());
    }

    #[test]
    fn hyphenated_flex_item_fits_its_max_content_width() {
        // "SWE-" + "Bench" shape one pixel wider separately than the joined
        // word, so a flex item at its max-content width used to break at the
        // hyphen and double its height.
        let (doc, tree) = build(
            "<ul><li id=x><d>07/26</d><a>SWE-Bench</a></li></ul>",
            "body,ul{margin:0;padding:0} li{display:flex;line-height:19px} d{width:64px}",
            500.0,
        );
        let li = tree.boxes[&doc.get_element_by_id("x").unwrap()];
        assert!((li.h - 19.0).abs() < 1.0, "hyphenated flex item height {}", li.h);
    }

    #[test]
    fn long_hyphenated_flex_item_stays_on_one_line() {
        // The hyphen chunks are measured as slices of the whole word, so a
        // long title sized to its max-content width does not wrap either.
        let (doc, tree) = build(
            "<ul><li id=x><d>07/26</d><a>Bad benchmarks and evals: Senior SWE-Bench, napkin math, and winter tires</a></li></ul>",
            "body,ul{margin:0;padding:0} li{display:flex;line-height:19px} d{width:64px}",
            1008.0,
        );
        let li = tree.boxes[&doc.get_element_by_id("x").unwrap()];
        assert!((li.h - 19.0).abs() < 1.0, "long hyphenated flex item height {}", li.h);
    }

    #[test]
    fn flex_item_max_width_leaves_room_for_auto_margins() {
        // Bootstrap's navbar `.container`: full width, capped by max-width
        // and centred by auto margins inside a flex row.
        let (doc, tree) = build(
            "<nav id=n><div id=c></div></nav><nav id=m><div id=g></div></nav>",
            "body{margin:0} nav{display:flex;justify-content:space-between} #c{width:100%;max-width:400px;margin:0 auto;height:10px} #g{flex:1;max-width:200px;margin:0 auto;height:10px}",
            1000.0,
        );
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert!((c.x - 300.0).abs() < 0.5 && (c.w - 400.0).abs() < 0.5, "container at {} w {}", c.x, c.w);
        let g = tree.boxes[&doc.get_element_by_id("g").unwrap()];
        assert!((g.x - 400.0).abs() < 0.5 && (g.w - 200.0).abs() < 0.5, "grown item at {} w {}", g.x, g.w);
    }

    #[test]
    fn svg_size_attributes_accept_css_units() {
        let (doc, tree) = build(
            "<p><svg id=s width=2.14em height=1em viewBox='0 0 30 14'></svg></p>",
            "p{font-size:16px}",
            1000.0,
        );
        let s = tree.boxes[&doc.get_element_by_id("s").unwrap()];
        assert!((s.w - 34.24).abs() < 0.1 && (s.h - 16.0).abs() < 0.1, "svg {}x{}", s.w, s.h);
    }

    #[test]
    fn table_rows_and_cells_follow_hacker_news_markup() {
        // Empty spacer rows keep their height, cells are BFC roots and as
        // tall as their row, and a `width:18px` cell grows by its padding
        // and to its content's minimum.
        let (doc, tree) = build(
            "<table id=t><tr id=r1 style='height:10px'></tr><tr><td id=c1><center><a href=#><div class=v></div></a></center></td><td id=c2>x</td></tr><tr id=sp style='height:5px'></tr><tr><td id=c3 style='width:18px;padding-right:4px'><div style='width:20px;height:20px'></div></td></tr></table>",
            "body{margin:0} table{border-collapse:collapse;border-spacing:0} td{padding:0} .v{width:10px;height:10px;margin:3px 2px 6px}",
            1000.0,
        );
        let b = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        assert!((b("r1").h - 10.0).abs() < 0.5, "spacer row {}", b("r1").h);
        assert!((b("sp").h - 5.0).abs() < 0.5, "spacer row {}", b("sp").h);
        assert!((b("c1").h - 19.0).abs() < 0.5, "vote cell {}", b("c1").h);
        assert!((b("c2").h - 19.0).abs() < 0.5, "stretched cell {}", b("c2").h);
        assert!((b("c3").w - 24.0).abs() < 0.5, "fixed cell {}", b("c3").w);
        assert!((b("t").h - 54.0).abs() < 0.5, "table {}", b("t").h);
    }

    #[test]
    fn fixed_table_uses_col_widths_and_equal_auto_columns() {
        // `table-layout:fixed` does not measure content: a 100/200/300px
        // colgroup makes the columns exactly those widths.
        let (doc, tree) = build(
            "<table id=t><colgroup><col style='width:100px'><col style='width:200px'><col style='width:300px'></colgroup><tr><td id=a>alpha</td><td id=b>bravo</td><td id=c>charlie</td></tr></table>",
            "body{margin:0} table{table-layout:fixed;width:600px;border-spacing:0} td{padding:0}",
            1000.0,
        );
        let b = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        assert!((b("t").w - 600.0).abs() < 0.01, "table {}", b("t").w);
        assert!((b("a").w - 100.0).abs() < 0.01, "first {}", b("a").w);
        assert!((b("b").w - 200.0).abs() < 0.01, "second {}", b("b").w);
        assert!((b("c").w - 300.0).abs() < 0.01, "third {}", b("c").w);
    }

    #[test]
    fn hyphenated_word_min_content_breaks_after_hyphens() {
        // A table in a 20px wrapper is as wide as its column's min-content
        // width. `alpha-beta-gamma-delta` may break after each hyphen, so its
        // minimum is one hyphen chunk, not the whole 145px word.
        let (doc, tree) = build(
            "<div style='width:20px'><table id=t><tr><td>alpha-beta-gamma-delta</td></tr></table></div>",
            "body{margin:0} table{border-spacing:0} td{padding:0}",
            200.0,
        );
        let t = tree.boxes[&doc.get_element_by_id("t").unwrap()].w;
        assert!(t < 80.0, "table min-content width {t}");
    }

    #[test]
    fn fractional_line_height_uses_blinks_layout_unit_rounding() {
        // Unitless line-height is floored: 27px * 1.6 = 43.2 becomes 43.1875.
        // A length is rounded: 22.4px becomes 22.40625. Keeping 43.2 made
        // blog.rust-lang.org's 404 post rows accumulate five extra pixels of
        // height, and flooring lengths put explicit line-heights one unit low.
        let (doc, tree) = build(
            "<div id=u>x</div><div id=e>x</div>",
            "body{margin:0} #u{font-size:27px;line-height:1.6} #e{font-size:16px;line-height:22.4px}",
            500.0,
        );
        let h = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()].h;
        assert!((h("u") - 43.1875).abs() < 1e-4, "unitless line box {}", h("u"));
        assert!((h("e") - 22.40625).abs() < 1e-4, "length line box {}", h("e"));
    }

    #[test]
    fn absolute_static_x_is_not_counted_twice() {
        // A `left: auto` out-of-flow box sits at its static position in page
        // coordinates. The containing block's own x was added on top of that,
        // so a box inside an offset ancestor landed at x + 2 * offset.
        let (doc, tree) = build(
            "<div style='position:relative;margin-left:100px;padding:10px;height:80px'>\
                 <div style='margin-left:200px'><span id=a class=vh>x</span></div>\
                 <div style='height:30px'></div>\
                 <span style='display:inline-block;margin-left:50px;width:120px'><span id=b class=vh>y</span></span>\
             </div>",
            "body{margin:0} .vh{position:absolute;width:1px;height:1px;margin:-1px;overflow:hidden;white-space:nowrap}",
            400.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        // The block child's content starts at 100 + 10 + 200 = 310 and the
        // inline-block child at 100 + 10 + 50 = 160. The static position puts
        // the box's margin edge there, and `.vh` has `margin: -1px`, so the
        // border box sits 1px to the left, as it does in Chromium.
        assert!((a.x - 309.0).abs() < 0.5, "block static x: {}", a.x);
        assert!((b.x - 159.0).abs() < 0.5, "inline-block static x: {}", b.x);
    }

    #[test]
    fn normal_line_height_uses_font_metrics_not_1_2em() {
        // Chromium resolves `line-height: normal` from the font: SimpleMeasure
        // at 16px has ascent 12.8 and descent 3.2, rounded to 13 + 3 = 16.
        // The cascade stores 1.2em (19.2px) only as a placeholder.
        let (doc, tree) = build(
            "<div id=n>x</div><div id=e style='line-height:30px'>x</div>",
            "body{margin:0}",
            500.0,
        );
        let h = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()].h;
        assert_eq!(h("n"), 16.0);
        assert_eq!(h("e"), 30.0);
    }

    #[test]
    fn consecutive_line_breaks_each_end_a_line() {
        let (doc, tree) = build(
            "<div id=a>x<br><br></div><div id=b>x<br><br>z</div><div id=c><br></div>",
            "body{margin:0} div{font-size:16px;line-height:19px}",
            500.0,
        );
        let h = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()].h;
        assert_eq!((h("a"), h("b"), h("c")), (38.0, 57.0, 19.0));
    }

    #[test]
    fn middle_aligned_image_sets_the_line_height() {
        // rust-lang.org's 80px logo: the line is as tall as the image, not
        // the image stacked on the baseline.
        let (doc, tree) = build(
            "<div id=d><a href=#><img id=i width=80 height=80 style='vertical-align:middle'></a></div>",
            "body{margin:0} div{font-size:36px;line-height:57.6px}",
            500.0,
        );
        let d = tree.boxes[&doc.get_element_by_id("d").unwrap()];
        let i = tree.boxes[&doc.get_element_by_id("i").unwrap()];
        assert!((d.h - 80.0).abs() < 0.5 && i.y.abs() < 0.5, "line {} image at {}", d.h, i.y);
    }

    #[test]
    fn gap_shorthand_keeps_calc_together() {
        let (doc, tree) = build(
            "<div id=f><i id=a></i><i id=b></i></div>",
            ":root{--spacing:.25rem} body{margin:0} #f{display:flex;gap:calc(var(--spacing) * 6)} i{width:10px;height:10px}",
            500.0,
        );
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((b.x - 34.0).abs() < 0.5, "second item at {}", b.x);
    }

    #[test]
    fn table_cells_ignore_margins_and_size_height_as_content_box() {
        // IANA's root-zone table: `td{height:30px;padding:5px;margin:1.2em 0}`.
        // A cell's `height` is content-box, so the row is 30 + 10 padding + 1
        // border tall; margins do not apply to table cells.
        let (doc, tree) = build(
            "<table><tr id=r><td>a</td><td>b</td></tr></table>",
            "body{margin:0} table{border-spacing:0} td{height:30px;padding:5px;margin:20px 0;border-bottom:1px solid}",
            500.0,
        );
        let r = tree.boxes[&doc.get_element_by_id("r").unwrap()];
        assert!((r.h - 41.0).abs() < 0.5, "row {}", r.h);
    }

    #[test]
    fn floats_stack_beside_and_below_earlier_floats() {
        let (doc, tree) = build(
            "<div class=l id=a></div><div class=r id=r></div><div class=l id=b></div><div class=l id=c></div>",
            "body{margin:0;width:300px} .l{float:left;width:120px;height:20px;margin-right:10px} .r{float:right;width:100px;height:30px}",
            300.0,
        );
        let at = |id: &str| {
            let b = tree.boxes[&doc.get_element_by_id(id).unwrap()];
            (b.x, b.y)
        };
        assert_eq!(at("a"), (0.0, 0.0));
        assert_eq!(at("r"), (200.0, 0.0));
        // No room beside `a` and `r`: below `a`, then beside `b` once `r` ends.
        assert_eq!(at("b"), (0.0, 20.0));
        assert_eq!(at("c"), (130.0, 30.0));
    }

    #[test]
    fn flex_shrink_weights_exclude_margins() {
        let (doc, tree) = build(
            "<div id=f><section id=a></section><section id=b></section><section id=c></section></div>",
            "body{margin:0} #f{display:flex;width:1128px} section{width:100%;height:10px} #b{margin:0 64px}",
            1128.0,
        );
        let w = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()].w;
        assert!((w("a") - w("b")).abs() < 0.5 && (w("b") - w("c")).abs() < 0.5, "{} {} {}", w("a"), w("b"), w("c"));
    }

    #[test]
    fn column_locked_grid_items_follow_document_order() {
        // `.actions{grid-column:2}` after two label/field rows goes to row 3.
        let (doc, tree) = build(
            "<form id=f><b>a</b><i>x</i><b>b</b><i>y</i><div id=act></div></form>",
            "body{margin:0} #f{display:grid;grid-template-columns:100px 1fr} b,i,div{display:block;height:10px} #act{grid-column:2}",
            500.0,
        );
        let act = tree.boxes[&doc.get_element_by_id("act").unwrap()];
        assert_eq!((act.x, act.y), (100.0, 20.0));
    }

    #[test]
    fn padded_submit_input_counts_its_padding_once() {
        let (doc, tree) = build(
            "<input type=submit id=s value=Go><input type=submit id=d value=Go>",
            "body{margin:0} #s,#d{line-height:19px} #s{padding:8px 14px;border:0}",
            500.0,
        );
        // Both are one line of text plus their own edges: 16px of padding,
        // or the default 1px padding and 2px border a side.
        let h = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()].h;
        assert!(((h("s") - 16.0) - (h("d") - 6.0)).abs() < 0.5, "padded {} default {}", h("s"), h("d"));
        assert!(h("d") >= 21.0 - 0.01, "default submit {}", h("d"));
    }

    #[test]
    fn invalid_required_field_matches_invalid() {
        let base = Url::parse("https://example.com/").unwrap();
        let (doc, _) = parse_document(
            "<input id=a required><input id=b required value=x><input id=c type=email value=nope><input id=d type=number min=1 max=10 value=7>",
            base,
        );
        let mut styles = StyleEngine::new();
        styles.add_stylesheet(
            "input{border:1px solid blue} input:invalid{border-color:red} input:valid{border-width:3px}",
            &doc.base_url,
        );
        styles.compute(&doc);
        let st = |id: &str| styles.style(doc.get_element_by_id(id).unwrap()).clone();
        assert_eq!(st("a").border_color[0], veyra_common::Color::rgb(255, 0, 0));
        assert_eq!(st("b").border_color[0], veyra_common::Color::rgb(0, 0, 255));
        assert_eq!(st("c").border_color[0], veyra_common::Color::rgb(255, 0, 0));
        assert_eq!(st("d").border_edges_width().top, 3.0);
    }

    #[test]
    fn cells_inherit_valign_from_their_row() {
        let (doc, tree) = build(
            "<table><tr valign=top><td id=a><i></i></td><td style='height:100px'>x</td></tr><tr><td id=b><i></i></td><td style='height:100px'>x</td></tr></table>",
            "i{display:block;width:10px;height:10px}",
            500.0,
        );
        let top_gap = |id: &str| {
            let td = tree.boxes[&doc.get_element_by_id(id).unwrap()];
            let i = tree.boxes[&doc.children(doc.get_element_by_id(id).unwrap())[0]];
            i.y - td.y
        };
        assert!(top_gap("a") < 5.0, "valign=top cell content at +{}", top_gap("a"));
        assert!(top_gap("b") > 40.0, "middle cell content at +{}", top_gap("b"));
    }

    #[test]
    fn max_width_scales_an_auto_height_image() {
        // Bootstrap's `.img-fluid`: the height follows the clamped width.
        let (doc, tree) = build(
            "<img id=i width=512 height=256 style='max-width:96px;height:auto'>",
            "body{margin:0}",
            500.0,
        );
        let i = tree.boxes[&doc.get_element_by_id("i").unwrap()];
        assert_eq!((i.w, i.h), (96.0, 48.0));
    }

    #[test]
    fn percentage_max_width_is_not_applied_twice() {
        // Debian's carousel image sits in a 470px float with `max-width:95%`.
        // Measuring against the parent and then re-clamping against the
        // already-clamped width gave a 446px-wide image a 424px-wide height.
        let (doc, tree) = build(
            "<div style='width:100px'><img id=i width=100 height=50 style='max-width:95%;height:auto'></div>",
            "body{margin:0}",
            500.0,
        );
        let i = tree.boxes[&doc.get_element_by_id("i").unwrap()];
        assert!((i.w - 95.0).abs() < 0.1, "width {}", i.w);
        assert!((i.h - 47.5).abs() < 0.1, "height of a 95px-wide image {}", i.h);
    }

    #[test]
    fn dynamic_viewport_units_and_clipped_overflow() {
        let (doc, tree) = build(
            "<div id=a></div><div id=s><div id=tall></div></div>",
            "body{margin:0} #a{height:calc(100dvh - 100px)} #s{height:50svh;overflow-y:auto} #tall{height:5000px}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        assert_eq!(a.h, 700.0);
        // The scroller's 5000px child scrolls inside it; the page ends at
        // the scroller (700 + 400px).
        assert_eq!(tree.content_size.h, 700.0 + 400.0);
    }

    #[test]
    fn clearfix_row_contains_its_percentage_float() {
        // GOV.UK / Bootstrap 3 grid rows.
        let (doc, tree) = build(
            "<div class=row id=r><div class=col id=c><div style='height:86px'></div></div></div><div id=a>after</div>",
            "body{margin:0} .row{margin:0 -15px} .row::after{content:'';display:block;clear:both} .col{float:left;width:66.6667%;padding:0 15px;box-sizing:border-box}",
            1020.0,
        );
        let b = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        assert!((b("c").w - 700.0).abs() < 0.5, "column {}", b("c").w);
        assert_eq!(b("r").h, 86.0);
        assert_eq!(b("a").y, 86.0);
    }

    #[test]
    fn multicol_list_balances_into_columns() {
        let (doc, tree) = build(
            "<ul id=u><li id=a>1</li><li>2</li><li>3</li><li id=d>4</li><li>5</li><li>6</li><li id=g>7</li><li>8</li></ul>",
            "body{margin:0} ul{columns:3;column-gap:16px;margin:0;padding:0;list-style:none;width:900px} li{height:19px;margin:0 0 10px}",
            1000.0,
        );
        let b = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        assert_eq!((b("a").x, b("a").y), (0.0, 0.0));
        assert!((b("d").x - 305.33).abs() < 0.5 && b("d").y == 0.0, "4th item at {:?}", b("d"));
        assert!((b("g").x - 610.67).abs() < 0.5 && b("g").y == 0.0, "7th item at {:?}", b("g"));
        assert_eq!(b("u").h, 77.0);
    }

    #[test]
    fn calc_range_media_query_hides_the_sidebar_like_chromium() {
        // MDN's reference layout: the two-sidebar grid becomes one sidebar
        // below 1072px. The range query's limit is a calc(), which the media
        // parser used to read as zero and therefore never match.
        let css = "#s{width:240px;float:left}#m{margin-left:240px} \
                   @media (width < calc(1rem * 2 + (15rem + 2rem) * 2 + 31rem)){#s{display:none}#m{margin-left:0}}";
        let html = "<div id=s>sidebar</div><div id=m>main</div>";
        let (doc, tree) = build(html, css, 1024.0);
        assert!(!tree.boxes.contains_key(&doc.get_element_by_id("s").unwrap()), "sidebar at 1024");
        let (doc, tree) = build(html, css, 1080.0);
        assert!(tree.boxes.contains_key(&doc.get_element_by_id("s").unwrap()), "sidebar at 1080");
    }

    #[test]
    fn inline_svg_finds_symbols_from_a_document_sprite() {
        // Dawn's header icons: symbols live in a hidden SVG at the top of the
        // body, while the visible `<use>` is in another inline SVG.
        let (doc, tree) = build(
            "<svg style='display:none'><symbol id=s viewBox='0 0 10 10'><path d='M0 0h10v10z'/></symbol></svg><svg id=u width=20 height=20><use href='#s'/></svg>",
            "body{margin:0}",
            500.0,
        );
        let target = doc.get_element_by_id("u").unwrap();
        fn find<'a>(b: &'a LayoutBox, node: NodeId) -> Option<&'a LayoutBox> {
            if b.node == Some(node) {
                return Some(b);
            }
            b.children.iter().find_map(|c| find(c, node))
        }
        let u = find(tree.root.as_ref().unwrap(), target).expect("svg box");
        let markup = u.svg.as_ref().expect("inline svg").markup.to_string();
        assert!(markup.contains("<symbol id=\"s\""), "sprite symbol not carried: {markup}");
    }

    #[test]
    fn multicol_wrapper_fragments_a_single_block_child() {
        // Wikipedia's references: the column box wraps one <ol>, whose items
        // are the fragments that balance across the columns.
        let (doc, tree) = build(
            "<div id=w><ol id=o><li id=a>1</li><li>2</li><li>3</li><li id=d>4</li><li>5</li><li>6</li><li id=g>7</li><li>8</li></ol></div>",
            "body{margin:0} #w{columns:3;column-gap:16px;width:900px} ol{margin:0;padding:0;list-style:none} li{height:19px;margin:0 0 10px}",
            1000.0,
        );
        let b = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        assert_eq!((b("a").x, b("a").y), (0.0, 0.0));
        assert!((b("d").x - 305.33).abs() < 0.5 && b("d").y == 0.0, "4th item at {:?}", b("d"));
        assert!((b("g").x - 610.67).abs() < 0.5 && b("g").y == 0.0, "7th item at {:?}", b("g"));
        assert_eq!(b("w").h, 77.0);
        assert_eq!(b("o").h, 77.0);
    }

    #[test]
    fn display_table_divs_form_an_anonymous_row() {
        let (doc, tree) = build(
            "<div id=t><div id=a style='width:100px'></div><div id=b></div></div>",
            "body{margin:0} #t{display:table;width:600px;border-spacing:0} #t>div{display:table-cell;height:30px}",
            1000.0,
        );
        let b = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        assert_eq!((b("a").x, b("a").y), (0.0, 0.0));
        assert!(b("b").x >= 100.0 && b("b").y == 0.0, "second cell at {:?}", b("b"));
        assert_eq!(b("t").h, 30.0);
    }

    #[test]
    fn quirks_mode_tables_and_image_lines() {
        // No doctype: quirks mode. Tables reset the inherited font size and
        // a cell holding only an image is as tall as the image.
        let (doc, tree) = build(
            "<div style='font-size:20px'><table cellspacing=0 cellpadding=0><tr><td id=c><img width=50 height=50></td><td id=d>text</td></tr></table></div><form id=f><input></form><p id=p style='margin:0'>x</p>",
            "body{margin:0}",
            500.0,
        );
        assert!(doc.quirks_mode);
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert_eq!(c.h, 50.0);
        let f = tree.boxes[&doc.get_element_by_id("f").unwrap()];
        let p = tree.boxes[&doc.get_element_by_id("p").unwrap()];
        assert_eq!(p.y, f.bottom() + 16.0);
    }

    #[test]
    fn vendor_prefixes_percent_positions_and_var_cycles() {
        let base = Url::parse("https://example.com/").unwrap();
        let (doc, _) = parse_document("<!DOCTYPE html><span id=s></span><div id=d></div>", base);
        let mut styles = StyleEngine::new();
        styles.add_stylesheet(
            "#s{-webkit-mask-position:center;background-position:50% 25%;mask-size:calc(max(calc(1rem + 4px),10px)) auto}
             #d{--fm:var(--fm,1rem);width:calc(var(--fm,1rem) + 4px)}",
            &doc.base_url,
        );
        styles.compute(&doc);
        let s = styles.style(doc.get_element_by_id("s").unwrap());
        assert_eq!(s.mask_position, (Length::Percent(50.0), Length::Percent(50.0)));
        assert_eq!(s.background_position, (Length::Percent(50.0), Length::Percent(25.0)));
        assert!(matches!(s.mask_size, veyra_css::style::BackgroundSize::Explicit(Length::Px(w), Length::Auto) if w == 20.0), "{:?}", s.mask_size);
        let d = styles.style(doc.get_element_by_id("d").unwrap());
        assert_eq!(d.width.resolve(0.0), Some(20.0));
    }

    #[test]
    fn flex_text_child_lays_out_inside_container() {
        let (doc, tree) = build(
            "<div id=f>Hello flexible world</div>",
            "#f{display:flex;width:90px;font-size:16px}",
            300.0,
        );
        let node = doc.get_element_by_id("f").unwrap();
        let f = tree.boxes[&node];
        let frags: Vec<_> = tree.texts.iter().filter(|t| t.text.contains("Hello") || t.text.contains("flexible")).collect();
        assert!(!frags.is_empty(), "flex container text should be measured");
        assert!(
            frags.iter().all(|t| t.rect.right() <= f.right() + 0.5),
            "text escaped the flex container: {:?}",
            frags.iter().map(|t| (t.text.clone(), t.rect.right())).collect::<Vec<_>>()
        );
    }

    #[test]
    fn flex_gap_leaves_no_trailing_space() {
        let (doc, tree) = build(
            "<div id=f><div id=a></div><div id=b></div><div id=c></div></div>",
            "#f{display:flex;gap:10px;width:320px;height:20px} #f>div{flex:1}",
            500.0,
        );
        let f = tree.boxes[&doc.get_element_by_id("f").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert!((c.right() - f.right()).abs() < 1.0, "trailing gap at {}", c.right());
    }

    #[test]
    fn grid_min_content_track_shrinks_fixed_track() {
        let (doc, tree) = build(
            "<div id=g><div id=main></div><div id=aside></div></div>",
            "#g{display:grid;grid-template-columns:minmax(0,400px) min-content;width:500px}\n             #aside{width:150px;height:20px} #main{height:20px}",
            600.0,
        );
        let g = tree.boxes[&doc.get_element_by_id("g").unwrap()];
        let main = tree.boxes[&doc.get_element_by_id("main").unwrap()];
        let aside = tree.boxes[&doc.get_element_by_id("aside").unwrap()];
        assert!((main.w - 350.0).abs() < 1.0, "main {}", main.w);
        assert!((aside.w - 150.0).abs() < 1.0, "aside {}", aside.w);
        assert!((aside.right() - g.right()).abs() < 1.0);
    }

    #[test]
    fn grid_fr_tracks_share_space_without_adding_their_minimum() {
        // `minmax(100px, 1fr) 1fr` in 400px is 200/200, not min+share (250/150).
        // A floor above the fr size freezes that track instead (300/100).
        let (doc, tree) = build(
            "<div id=g><div id=a></div><div id=b></div></div>\
             <div id=h><div id=c></div><div id=d></div></div>",
            "body{margin:0} #g{display:grid;grid-template-columns:minmax(100px,1fr) 1fr;width:400px;height:10px}\n             #h{display:grid;grid-template-columns:minmax(300px,1fr) 1fr;width:400px;height:10px}",
            600.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        let d = tree.boxes[&doc.get_element_by_id("d").unwrap()];
        assert!((a.w - 200.0).abs() < 1.0, "first fr track {}", a.w);
        assert!((b.w - 200.0).abs() < 1.0, "second fr track {}", b.w);
        assert!((c.w - 300.0).abs() < 1.0, "floored fr track {}", c.w);
        assert!((d.w - 100.0).abs() < 1.0, "remaining fr track {}", d.w);
    }

    #[test]
    fn grid_named_lines_rows_and_span_placement() {
        // The shape MDN's homepage uses: named gutters and a content column,
        // named rows, a full-bleed item, and a numeric span.
        let (doc, tree) = build(
            "<div id=g><div id=a>a</div><div id=b>b</div><div id=c>c</div><div id=d>d</div><div id=e>e</div></div>",
            "body{margin:0}\n             #g{display:grid;width:1265px;\n               grid-template-columns:[extended-full-start] 16px [full-start] 1fr [content-start] minmax(0,768px) [content-end] 1fr [full-end] 16px [extended-full-end];\n               grid-template-rows:[top] 10px [main] 40px [bottom]}\n             #g>div{height:20px}\n             #a{grid-column:content}\n             #b{grid-column:extended-full-start / extended-full-end}\n             #d{grid-row:main}\n             #e{grid-column:2 / span 3}",
            1280.0,
        );
        let boxed = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        let a = boxed("a");
        assert!((a.x - 248.5).abs() < 0.6, "content column x {}", a.x);
        assert!((a.w - 768.0).abs() < 0.6, "content column w {}", a.w);
        let b = boxed("b");
        assert!(
            b.x.abs() < 0.6 && (b.w - 1265.0).abs() < 0.6,
            "full-bleed item at {:?}",
            (b.x, b.w)
        );
        let d = boxed("d");
        assert!((d.y - 10.0).abs() < 0.6, "named row y {}", d.y);
        let e = boxed("e");
        assert!((e.w - 1233.0).abs() < 0.6, "span 3 width {}", e.w);
        // Four rows: the 10px template row, the 40px one holding `d`, then the
        // two implicit 20px rows the full-bleed and spanning items opened.
        let g = boxed("g");
        assert!((g.h - 90.0).abs() < 0.6, "grid height {}", g.h);
    }

    #[test]
    fn float_reserves_space_for_inline_text() {
        let (doc, tree) = build(
            "<div id=box><div id=f></div><p>alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima</p></div>",
            "#box{width:300px;font-size:16px;line-height:20px} #f{float:right;width:100px;height:20px;background:red} p{margin:0}",
            400.0,
        );
        let float = tree.boxes[&doc.get_element_by_id("f").unwrap()];
        let overlapping: Vec<_> = tree
            .texts
            .iter()
            .filter(|t| t.rect.y < float.bottom() - 0.5 && t.rect.right() > float.x - 0.5)
            .collect();
        assert!(overlapping.is_empty(), "text overlaps float: {:?}", overlapping);
        assert!(
            tree.texts.iter().any(|t| t.rect.right() > float.x + 1.0),
            "text never returns to full width below the float"
        );
    }

    #[test]
    fn empty_block_margins_collapse() {
        let (doc, tree) = build(
            "<div id=e style='margin:20px 0'></div><div id=b style='height:10px'></div>",
            "",
            500.0,
        );
        let e = tree.boxes[&doc.get_element_by_id("e").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((b.y - e.y).abs() < 1.0, "empty block added double margins: {} vs {}", b.y, e.y);
    }

    #[test]
    fn parent_and_first_child_margins_collapse() {
        let (doc, tree) = build(
            "<div id=p><div id=c style='margin-top:40px;height:20px'></div></div>",
            "body{margin:0}",
            500.0,
        );
        let p = tree.boxes[&doc.get_element_by_id("p").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert_eq!(p.y, 40.0, "parent margin did not collapse with child");
        assert_eq!(c.y, 40.0);
        assert_eq!(p.h, 20.0, "child margin leaked into the parent height");
    }

    #[test]
    fn parent_and_last_child_margins_collapse_even_with_top_padding() {
        let (doc, tree) = build(
            "<div id=p><div id=n style='height:43px;margin-bottom:26px'></div></div><div id=after style='height:10px'></div>",
            "body{margin:0} #p{padding-top:8px}",
            500.0,
        );
        let p = tree.boxes[&doc.get_element_by_id("p").unwrap()];
        let after = tree.boxes[&doc.get_element_by_id("after").unwrap()];
        // The top padding separates the top margin only; the nav's bottom
        // margin still collapses through the header.
        assert_eq!(p.h, 51.0, "header kept the child's bottom margin");
        assert_eq!(after.y, 77.0, "collapsed bottom margin disappeared");
    }

    #[test]
    fn bottom_padding_or_explicit_height_contains_last_child_margin() {
        let (doc, tree) = build(
            "<div id=p><div style='height:20px;margin-bottom:26px'></div></div><div id=a style='height:1px'></div><div id=q><div style='height:20px;margin-bottom:26px'></div></div><div id=b style='height:1px'></div>",
            "body{margin:0} #p{padding-bottom:8px} #q{height:40px}",
            500.0,
        );
        let p = tree.boxes[&doc.get_element_by_id("p").unwrap()];
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let q = tree.boxes[&doc.get_element_by_id("q").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert_eq!(p.h, 54.0, "bottom padding must contain the margin");
        assert_eq!(a.y, 54.0, "margin escaped through padding");
        assert_eq!(q.h, 40.0);
        assert_eq!(b.y, q.bottom(), "margin escaped an explicit height");
    }

    #[test]
    fn adjacent_sibling_margins_take_the_larger() {
        let (doc, tree) = build(
            "<div id=a style='height:20px;margin-bottom:30px'></div><div id=b style='height:20px;margin-top:10px'></div>",
            "body{margin:0}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert_eq!(b.y, a.bottom() + 30.0);
    }

    #[test]
    fn top_padding_prevents_first_child_margin_from_escaping() {
        let (doc, tree) = build(
            "<div id=p><div style='height:20px;margin-top:20px'></div></div>",
            "body{margin:0} #p{padding-top:8px}",
            500.0,
        );
        let p = tree.boxes[&doc.get_element_by_id("p").unwrap()];
        assert_eq!(p.y, 0.0);
        assert_eq!(p.h, 48.0, "first child margin escaped through top padding");
    }

    #[test]
    fn overflow_flex_and_grid_contain_child_margins() {
        let (doc, tree) = build(
            "<div id=o><div style='height:20px;margin-top:20px'></div></div>\
             <div id=f><div style='height:20px;width:10px;margin-top:20px'></div></div>\
             <div id=g><div style='height:20px;width:10px;margin-top:20px'></div></div>",
            "body{margin:0} #o{overflow:hidden} #f{display:flex} #g{display:grid}",
            500.0,
        );
        let o = tree.boxes[&doc.get_element_by_id("o").unwrap()];
        let f = tree.boxes[&doc.get_element_by_id("f").unwrap()];
        let g = tree.boxes[&doc.get_element_by_id("g").unwrap()];
        assert_eq!(o.h, 40.0, "overflow BFC let the margin escape");
        assert_eq!(f.h, 40.0, "flex container let the item's margin escape");
        assert_eq!(g.h, 40.0, "grid container let the item's margin escape");
    }

    #[test]
    fn bfc_contains_a_float_and_its_margin() {
        let (doc, tree) = build(
            "<div id=p><div style='float:left;width:10px;height:20px;margin-top:10px'></div></div><div id=after style='height:1px'></div>",
            "body{margin:0} #p{overflow:hidden}",
            500.0,
        );
        let p = tree.boxes[&doc.get_element_by_id("p").unwrap()];
        let after = tree.boxes[&doc.get_element_by_id("after").unwrap()];
        assert_eq!(p.h, 30.0, "float margin was not contained");
        assert_eq!(after.y, 30.0);
    }

    #[test]
    fn bfc_contains_floats_nested_in_a_plain_block() {
        // Debian's carousel: floats live in `.inner` (not a BFC), whose
        // overflow-hidden wrapper must still be as tall as the slides.
        let (doc, tree) = build(
            "<div id=p><div id=m><div style='float:left;width:10px;height:20px'></div></div></div><div id=after style='height:1px'></div>",
            "body{margin:0} #p{overflow:hidden}",
            500.0,
        );
        let p = tree.boxes[&doc.get_element_by_id("p").unwrap()];
        let m = tree.boxes[&doc.get_element_by_id("m").unwrap()];
        let after = tree.boxes[&doc.get_element_by_id("after").unwrap()];
        assert_eq!(m.h, 0.0, "a plain block does not contain its float");
        assert_eq!(p.h, 20.0, "the BFC did not contain the descendant float");
        assert_eq!(after.y, 20.0);
    }

    #[test]
    fn text_input_width_follows_its_size_attribute() {
        // `size` counts average characters; a fixed 171px ignored it and made
        // Debian's size=14 search field 50px too wide.
        let (doc, tree) = build(
            "<input id=a><input id=b size=14><input id=c size=5>",
            "body{margin:0}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert!(b.w < a.w - 30.0, "size=14 width {} vs default {}", b.w, a.w);
        assert!(c.w < b.w - 30.0, "size=5 width {} vs size=14 {}", c.w, b.w);
    }

    #[test]
    fn adjacent_atomic_inlines_wrap_without_whitespace() {
        // Wikipedia's catlinks list is `<li>` inline-blocks with no spaces
        // between them; Chromium wraps them, so they are soft break points.
        let (doc, tree) = build(
            "<div id=box><div id=a>1</div><div id=b>2</div><div id=c>3</div></div>",
            "body{margin:0} #box{width:100px} #a,#b,#c{display:inline-block;width:40px;height:20px}",
            300.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert_eq!(a.y, 0.0);
        assert_eq!(b.y, 0.0, "two 40px boxes fit in the 100px line");
        assert_eq!(c.y, 20.0, "the third box wraps to a second line");
        assert_eq!(c.x, 0.0, "the wrapped line starts at the content edge");
    }

    #[test]
    fn percentage_column_shrinks_into_the_space_left_by_a_fixed_column() {
        // Wikipedia's navbox is a 298 px group column plus a `width:100%` list
        // column: the columns summed to 1266 px inside a 968 px table and the
        // cell overflowed by 298 px. Chromium keeps the table's width.
        let (doc, tree) = build(
            "<table id=t style='width:200px;border-collapse:collapse'><tr>\
                 <th id=h style='width:100px'>group</th>\
                 <td id=d style='width:100%'>list</td></tr></table>",
            "body{margin:0}",
            400.0,
        );
        let t = tree.boxes[&doc.get_element_by_id("t").unwrap()];
        let h = tree.boxes[&doc.get_element_by_id("h").unwrap()];
        let d = tree.boxes[&doc.get_element_by_id("d").unwrap()];
        assert!((t.w - 200.0).abs() < 1.0, "table width {}", t.w);
        assert!(
            (h.w + d.w - t.w).abs() < 2.0,
            "cells {} + {} must fill the table {}",
            h.w,
            d.w,
            t.w
        );
    }

    #[test]
    fn inline_block_margins_are_part_of_the_line_box() {
        let (doc, tree) = build(
            "<div id=box><div id=a>x</div><div id=b>y</div></div>",
            "body{margin:0} #box{width:200px} #a,#b{display:inline-block;width:20px;height:20px;margin:7px 5px 2px 3px}",
            300.0,
        );
        let container = tree.boxes[&doc.get_element_by_id("box").unwrap()];
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert_eq!(container.h, 29.0, "line box should include vertical margins");
        assert_eq!(a.x, 3.0, "margin-left should move the border box");
        assert_eq!(a.y, 7.0, "margin-top should move the border box");
        assert_eq!(b.x, a.right() + 5.0 + 3.0, "side margins should separate the boxes");
    }

    #[test]
    fn iframe_default_attributes_and_css_sizes_do_not_share_a_ratio() {
        let (doc, tree) = build(
            "<iframe id=d></iframe><iframe id=a width=400 height=200></iframe>\
             <iframe id=w width=400></iframe><iframe id=h height=200></iframe>\
             <iframe id=c style='width:120px'></iframe><iframe id=ch style='height:90px'></iframe>\
             <iframe id=o width=400 height=200 style='width:200px'></iframe>\
             <iframe id=p style='width:50%'></iframe>",
            "body{margin:0}",
            500.0,
        );
        let size = |id: &str| {
            let b = tree.boxes[&doc.get_element_by_id(id).unwrap()];
            (b.w, b.h)
        };
        // Chromium's UA iframe has a 2px inset border and content-box sizing,
        // so these are the outer (border-box) sizes.
        assert_eq!(size("d"), (304.0, 154.0), "default iframe size");
        assert_eq!(size("a"), (404.0, 204.0), "attribute size");
        assert_eq!(size("w"), (404.0, 154.0), "width alone kept the 2:1 ratio");
        assert_eq!(size("h"), (304.0, 204.0), "height alone kept the 2:1 ratio");
        assert_eq!(size("c"), (124.0, 154.0), "CSS width alone");
        assert_eq!(size("ch"), (304.0, 94.0), "CSS height alone");
        assert_eq!(size("o"), (204.0, 204.0), "CSS width did not override the attribute");
        assert_eq!(size("p"), (254.0, 154.0), "percentage width");
    }

    #[test]
    fn negative_margin_collapses_with_positive() {
        let (doc, tree) = build(
            "<div id=a style='height:20px;margin-bottom:-20px'></div>\
             <div id=b style='height:20px;margin-top:10px'></div>",
            "body{margin:0}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((b.y - (a.bottom() - 10.0)).abs() < 0.5, "b at {}", b.y);
    }

    #[test]
    fn auto_table_sizes_columns_to_content() {
        let (doc, tree) = build(
            "<table id=t><tr>\
               <td id=small><div style='width:20px;height:10px'></div></td>\
               <td id=wide><div style='width:100px;height:10px'></div></td>\
             </tr></table>",
            "body{margin:0} table{border-spacing:0} td{padding:0}",
            500.0,
        );
        let t = tree.boxes[&doc.get_element_by_id("t").unwrap()];
        let small = tree.boxes[&doc.get_element_by_id("small").unwrap()];
        let wide = tree.boxes[&doc.get_element_by_id("wide").unwrap()];
        assert!((t.w - 120.0).abs() < 1.0, "table width {}", t.w);
        assert!((small.w - 20.0).abs() < 1.0, "small column {}", small.w);
        assert!((wide.w - 100.0).abs() < 1.0, "wide column {}", wide.w);
    }

    #[test]
    fn break_all_cell_keeps_its_preferred_width() {
        let (doc, tree) = build(
            "<table id=t><tr>\
               <td id=test>a long test name that wants the spare width</td>\
               <td id=res style='width:70px'>Result</td>\
               <td id=msg style='word-break:break-all'>Details</td>\
             </tr></table>",
            "body{margin:0} table{width:400px;border-spacing:0} td{padding:0;font-size:10px}",
            500.0,
        );
        let msg = tree.boxes[&doc.get_element_by_id("msg").unwrap()];
        // The preferred width of "Details" must survive word-break: break-all;
        // otherwise the column gets only the one-character minimum and wraps.
        assert!(msg.w > 30.0, "break-all column collapsed to {}", msg.w);
        assert!(msg.h <= 20.0, "Details header wrapped to {}px", msg.h);
    }

    #[test]
    fn grid_rows_follow_template_and_fr() {
        let (doc, tree) = build(
            "<div id=g><div id=a></div><div id=b></div></div>",
            "body{margin:0} #g{display:grid;height:120px;grid-template-rows:30px 1fr}",
            400.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert_eq!(a.y, 0.0);
        assert!((b.y - 30.0).abs() < 0.5, "second row at {}", b.y);
        assert!((b.h - 90.0).abs() < 0.5, "fr row height {}", b.h);
    }

    #[test]
    fn grid_spanning_items_respect_track_growth_limits() {
        let html = "<div id=g1>\
              <div id=a1 style='width:50px;height:10px'></div>\
              <div id=b1 style='width:150px;height:10px'></div>\
              <div id=c1 style='width:30px;height:10px'></div>\
              <div id=z1 style='grid-column:2/4;grid-row:2;width:300px;height:10px'></div>\
              <div id=m1 style='grid-column:3;grid-row:3;height:10px'></div>\
            </div>\
            <div id=g2>\
              <div id=a2 style='width:50px;height:10px'></div>\
              <div id=b2 style='width:40px;height:10px'></div>\
              <div id=z2 style='grid-column:1/3;grid-row:2;width:220px;height:10px'></div>\
              <div id=m2 style='grid-column:2;grid-row:3;height:10px'></div>\
            </div>\
            <div id=g3>\
              <div id=a3 style='width:50px;height:10px'></div>\
              <div id=b3 style='width:150px;height:10px'></div>\
              <div id=z3 style='grid-column:2/4;grid-row:2;width:300px;height:10px'></div>\
              <div id=m3 style='grid-column:3;grid-row:3;height:10px'></div>\
            </div>";
        let css = "body{margin:0} \
            #g1{display:grid;width:400px;column-gap:10px;grid-template-columns:max-content max-content max-content} \
            #g2{display:grid;width:400px;column-gap:10px;grid-template-columns:minmax(0,max-content) max-content} \
            #g3{display:grid;width:400px;column-gap:10px;grid-template-columns:max-content max-content max-content}";
        let (doc, tree) = build(html, css, 500.0);
        let bx = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        let z1 = bx("z1");
        let m1 = bx("m1");
        assert!((z1.x - 60.0).abs() < 0.5 && (z1.w - 300.0).abs() < 0.5, "z1 {:?}", z1);
        assert!((m1.x - 275.0).abs() < 0.5 && (m1.w - 85.0).abs() < 0.5, "m1 {:?}", m1);
        let z2 = bx("z2");
        let m2 = bx("m2");
        assert!((z2.x - 0.0).abs() < 0.5 && (z2.w - 220.0).abs() < 0.5, "z2 {:?}", z2);
        assert!((m2.x - 60.0).abs() < 0.5 && (m2.w - 210.0).abs() < 0.5, "m2 {:?}", m2);
        let z3 = bx("z3");
        let m3 = bx("m3");
        assert!((z3.x - 60.0).abs() < 0.5 && (z3.w - 300.0).abs() < 0.5, "z3 {:?}", z3);
        assert!((m3.x - 290.0).abs() < 0.5 && (m3.w - 70.0).abs() < 0.5, "m3 {:?}", m3);
    }

    #[test]
    fn subgrid_columns_share_parent_tracks_and_gap() {
        let (doc, tree) = build(
            "<div id=g>\
               <div id=s><div id=a></div><div id=b></div><div id=c></div></div>\
               <div id=other></div>\
             </div>",
            "body{margin:0} \
             #g{display:grid;width:400px;grid-template-columns:100px 1fr 80px;column-gap:10px} \
             #s{display:grid;grid-column:2 / 4;grid-template-columns:subgrid} \
             #a{grid-column:1;height:10px} #b{grid-column:2;height:10px} \
             #c{grid-column:1 / 3;height:10px} \
             #other{grid-column:1;grid-row:1}",
            500.0,
        );
        let g = tree.boxes[&doc.get_element_by_id("g").unwrap()];
        let s = tree.boxes[&doc.get_element_by_id("s").unwrap()];
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert!((g.w - 400.0).abs() < 0.5, "parent width {}", g.w);
        assert!((s.x - 110.0).abs() < 0.5, "subgrid starts at parent line: {}", s.x);
        assert!((s.w - 290.0).abs() < 0.5, "subgrid spans two parent tracks: {}", s.w);
        assert!((a.x - 110.0).abs() < 0.5 && (a.w - 200.0).abs() < 0.5, "a {:?}", a);
        assert!((b.x - 320.0).abs() < 0.5 && (b.w - 80.0).abs() < 0.5, "b {:?}", b);
        assert!((c.x - 110.0).abs() < 0.5 && (c.w - 290.0).abs() < 0.5, "c span {:?}", c);
    }

    #[test]
    fn subgrid_rows_share_parent_tracks_and_gap() {
        let (doc, tree) = build(
            "<div id=g>\
               <div id=s><div id=a></div><div id=b></div><div id=c></div></div>\
             </div>",
            "body{margin:0} \
             #g{display:grid;width:300px;grid-template-columns:50px 100px; \
                 grid-template-rows:40px 60px;column-gap:4px;row-gap:8px} \
             #s{display:grid;grid-column:1 / 3;grid-row:1 / 3; \
                 grid-template-columns:subgrid;grid-template-rows:subgrid} \
             #a{grid-column:1;grid-row:1} #b{grid-column:2;grid-row:2} \
             #c{grid-column:1 / 3;grid-row:1 / 3}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        assert!((a.x - 0.0).abs() < 0.5 && (a.y - 0.0).abs() < 0.5, "a {:?}", a);
        assert!((a.w - 50.0).abs() < 0.5 && (a.h - 40.0).abs() < 0.5, "a size {:?}", a);
        assert!((b.x - 54.0).abs() < 0.5 && (b.y - 48.0).abs() < 0.5, "b {:?}", b);
        assert!((b.w - 100.0).abs() < 0.5 && (b.h - 60.0).abs() < 0.5, "b size {:?}", b);
        assert!((c.x - 0.0).abs() < 0.5 && (c.y - 0.0).abs() < 0.5, "c {:?}", c);
        assert!((c.w - 154.0).abs() < 0.5 && (c.h - 108.0).abs() < 0.5, "c span {:?}", c);
    }

    #[test]
    fn subgrid_rows_contribute_to_parent_auto_rows() {
        let (doc, tree) = build(
            "<div id=g>\
               <div id=s><div id=a></div><div id=b></div></div>\
             </div>",
            "body{margin:0} \
             #g{display:grid;width:200px;grid-template-columns:1fr 1fr; \
                 grid-template-rows:auto auto} \
             #s{display:grid;grid-column:1 / 3;grid-row:1 / 3; \
                 grid-template-columns:subgrid;grid-template-rows:subgrid} \
             #a{grid-column:1;grid-row:1;height:30px} \
             #b{grid-column:1;grid-row:2;height:50px}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.h - 30.0).abs() < 0.5, "first row {}", a.h);
        assert!((b.y - 30.0).abs() < 0.5, "second row y {}", b.y);
        assert!((b.h - 50.0).abs() < 0.5, "second row {}", b.h);
    }

    #[test]
    fn subgrid_inherits_parent_and_own_line_names() {
        let (doc, tree) = build(
            "<div id=g>\
               <div id=s><div id=a></div><div id=b></div></div>\
             </div>",
            "body{margin:0} \
             #g{display:grid;width:400px; \
                 grid-template-columns:[full-start] 100px [content] 1fr [mid] 80px [full-end]} \
             #s{display:grid;grid-column:content / full-end; \
                 grid-template-columns:subgrid [sub-start] [sub-mid]} \
             #a{grid-column:1 / content;height:10px} \
             #b{grid-column:sub-start / sub-mid;height:10px}",
            500.0,
        );
        let s = tree.boxes[&doc.get_element_by_id("s").unwrap()];
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((s.x - 100.0).abs() < 0.5, "s starts at inherited content line {}", s.x);
        assert!((a.x - 100.0).abs() < 0.5, "a starts at subgrid line 1 {}", a.x);
        assert!((b.x - 100.0).abs() < 0.5, "b starts at sub-start {}", b.x);
        assert!((a.w - 220.0).abs() < 0.5, "a ends at inherited content line? {:?}", a);
        assert!((b.w - 220.0).abs() < 0.5, "sub-start/sub-mid spans first shared track {:?}", b);
    }

    #[test]
    fn subgrid_keeps_own_tracks_on_other_axis() {
        let (doc, tree) = build(
            "<div id=g>\
               <div id=s><div id=a></div><div id=b></div></div>\
             </div>",
            "body{margin:0} \
             #g{display:grid;width:300px;grid-template-columns:100px 1fr; \
                 grid-template-rows:80px;gap:10px} \
             #s{display:grid;grid-column:1 / 3;grid-row:1; \
                 grid-template-columns:subgrid;grid-template-rows:20px 30px;row-gap:4px} \
             #a{grid-column:2;grid-row:1;height:10px} \
             #b{grid-column:1;grid-row:2;height:10px}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.x - 110.0).abs() < 0.5 && (a.w - 190.0).abs() < 0.5, "a {:?}", (a.x, a.w));
        assert!((a.y - 0.0).abs() < 0.5 && (a.h - 10.0).abs() < 0.5, "a own row {:?}", (a.y, a.h));
        assert!((b.x - 0.0).abs() < 0.5 && (b.w - 100.0).abs() < 0.5, "b {:?}", (b.x, b.w));
        assert!((b.y - 24.0).abs() < 0.5 && (b.h - 10.0).abs() < 0.5, "b own row {:?}", (b.y, b.h));
    }

    #[test]
    fn subgrid_rows_keep_own_columns() {
        let (doc, tree) = build(
            "<div id=g>\
               <div id=s><div id=a></div><div id=b></div></div>\
             </div>",
            "body{margin:0} \
             #g{display:grid;width:300px;grid-template-columns:100px 200px;row-gap:5px} \
             #s{display:grid;grid-column:1 / 3;grid-row:1 / 3; \
                 grid-template-columns:40px 1fr;column-gap:6px; \
                 grid-template-rows:subgrid} \
             #a{grid-column:2;grid-row:1;height:10px} \
             #b{grid-column:1 / 3;grid-row:2;height:10px}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.x - 46.0).abs() < 0.5 && (a.w - 254.0).abs() < 0.5, "a {:?}", (a.x, a.w));
        assert!((a.y - 0.0).abs() < 0.5 && (a.h - 10.0).abs() < 0.5, "a row {:?}", (a.y, a.h));
        assert!((b.x - 0.0).abs() < 0.5 && (b.w - 300.0).abs() < 0.5, "b {:?}", (b.x, b.w));
        assert!((b.y - 15.0).abs() < 0.5 && (b.h - 10.0).abs() < 0.5, "b row {:?}", (b.y, b.h));
    }

    #[test]
    fn nested_subgrid_inherits_outer_shared_tracks() {
        let (doc, tree) = build(
            "<div id=g>\
               <div id=s><div id=t><div id=a></div></div></div>\
             </div>",
            "body{margin:0} \
             #g{display:grid;width:400px;grid-template-columns:100px 1fr 80px;column-gap:10px} \
             #s{display:grid;grid-column:1 / 4;grid-template-columns:subgrid} \
             #t{display:grid;grid-column:2 / 3;grid-template-columns:subgrid} \
             #a{grid-column:1;height:10px}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        assert!((a.x - 110.0).abs() < 0.5, "nested subgrid line x {}", a.x);
        assert!((a.w - 200.0).abs() < 0.5, "nested shared track width {}", a.w);
    }

    #[test]
    fn anchor_margin_resolves_against_anchor() {
        let (doc, tree) = build(
            "<div id=a></div><div id=t></div>",
            "html,body{margin:0} \
             #a{position:absolute;left:200px;top:150px;width:100px;height:50px;anchor-name:--a} \
             #t{position:absolute;width:40px;height:20px;left:0;top:0; \
                margin-left:anchor(--a right);margin-top:anchor(--a bottom)}",
            800.0,
        );
        let t = tree.boxes[&doc.get_element_by_id("t").unwrap()];
        assert!((t.x - 300.0).abs() < 0.5 && (t.y - 200.0).abs() < 0.5, "margin anchor {:?}", (t.x, t.y));
    }

    #[test]
    fn anchor_inset_and_area_resolve() {
        let (doc, tree) = build(
            "<div id=a></div><div id=t></div>",
            "html,body{margin:0} \
             #a{position:absolute;left:200px;top:150px;width:100px;height:50px;anchor-name:--a} \
             #t{position:absolute;width:40px;height:20px;position-anchor:--a;position-area:top right}",
            800.0,
        );
        let t = tree.boxes[&doc.get_element_by_id("t").unwrap()];
        assert!((t.x - 300.0).abs() < 0.5 && (t.y - 130.0).abs() < 0.5, "position-area {:?}", (t.x, t.y));
    }

    #[test]
    fn flex_item_keeps_min_content_width() {
        let (doc, tree) = build(
            "<div id=f><div id=a></div><div id=b>unbreakableword</div></div>",
            "body{margin:0} #f{display:flex;width:50px} #a,#b{flex:1}",
            400.0,
        );
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!(b.w > 50.0, "item shrank below its min-content width: {}", b.w);
    }

    #[test]
    fn abspos_auto_margin_centres_only_when_offsets_and_width_are_definite() {
        // Wikipedia's TimedMediaHandler play icon: the parent is the video
        // frame (250x147 here), the icon is `position:absolute; left:50%;
        // top:50%; width:auto; height:min(50px,70%); aspect-ratio:1/1;
        // margin:auto; transform:translate(-50%,-50%)`.
        let (doc, tree) = build(
            "<div id=cb><a id=p><span id=s></span></a></div>",
            "html,body{margin:0} \
             #cb{position:relative;margin-left:774px;width:250px;height:147px} \
             #p{position:absolute;left:0;right:0;top:0;bottom:0;display:block} \
             #s{display:block;position:absolute;left:50%;top:50%;width:auto;height:min(50px,70%);aspect-ratio:1/1;margin:auto;transform:translate(-50%,-50%)}",
            1024.0,
        );
        let s = tree.boxes[&doc.get_element_by_id("s").unwrap()];
        assert!((s.w - 50.0).abs() < 0.5, "icon width {} (Chromium 50)", s.w);
        assert!((s.h - 50.0).abs() < 0.5, "icon height {}", s.h);
        assert!((s.x - 874.0).abs() < 1.0, "icon x {} (Chromium 874)", s.x);
        assert!(tree.content_size.w <= 1024.0 + 0.5, "page width {} (Chromium 1024)", tree.content_size.w);
    }

    #[test]
    fn abspos_auto_margin_centres_when_all_three_are_definite() {
        // left:0; right:0; width:0 -> the used margins share the free space,
        // and Chromium counts them in the scrollable area (scrollWidth 1124).
        let (_doc, tree) = build(
            "<div id=cb><span id=s></span></div>",
            "html,body{margin:0} \
             #cb{position:relative;margin-left:874px;width:250px;height:60px} \
             #s{position:absolute;left:0;right:0;width:0;height:50px;margin:0 auto}",
            1024.0,
        );
        assert!((tree.content_size.w - 1124.0).abs() < 1.0, "page width {} (Chromium 1124)", tree.content_size.w);
    }

    #[test]
    fn aspect_ratio_sizes_the_auto_axis() {
        let (doc, tree) = build(
            "<div id=a style='width:200px;aspect-ratio:16/9'></div>",
            "body{margin:0}",
            500.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        assert!((a.h - 112.5).abs() < 0.5, "height {}", a.h);
    }

    #[test]
    fn fixed_height_flex_centers_items() {
        let (doc, tree) = build(
            "<div id=f><div id=a></div></div>",
            "#f{display:flex;height:100px;align-items:center} #a{width:10px;height:20px}",
            300.0,
        );
        let f = tree.boxes[&doc.get_element_by_id("f").unwrap()];
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let expected = f.y + (f.h - a.h) / 2.0;
        assert!((a.y - expected).abs() < 1.0, "centered y {} (expected {expected})", a.y);
    }

    #[test]
    fn half_leading_is_floored_after_rounding_the_font_metrics() {
        let m = FontMetrics { ascent: 14.85, descent: 3.77, line_gap: 0.0 };
        // 24px line: 5px of leading, 2 above and 3 below (Chromium), not 2.5/2.5.
        assert_eq!(text_extents(&m, 24.0), (17.0, 7.0));
        // Negative leading floors too: -1.5 becomes -2 above, -1 below.
        assert_eq!(text_extents(&m, 16.0), (13.0, 3.0));
    }

    #[test]
    fn inline_flex_with_an_icon_first_sits_on_the_icon_bottom() {
        let (doc, tree) = build(
            "<div id=d>x<span id=l><span id=i></span>y</span></div>",
            "body{margin:0;font-size:16px} #l{display:inline-flex;align-items:center} \
             #i{display:inline-block;width:16px;height:16px}",
            400.0,
        );
        let d = tree.boxes[&doc.get_element_by_id("d").unwrap()];
        // Strut 13 up/3 down; the label's baseline is the icon's bottom, 16px
        // below its top, so the line is 16 + 3 tall (not the text's 16).
        assert!((d.h - 19.0).abs() < 0.01, "line height {}", d.h);
    }

    #[test]
    fn row_groups_report_the_box_of_their_rows() {
        let (doc, tree) = build(
            "<table><thead><tr><td>a</td></tr></thead><tbody id=b><tr id=r1><td>b</td></tr><tr id=r2><td>c</td></tr></tbody></table>",
            "body{margin:0}",
            400.0,
        );
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        let r1 = tree.boxes[&doc.get_element_by_id("r1").unwrap()];
        let r2 = tree.boxes[&doc.get_element_by_id("r2").unwrap()];
        assert!(b.h > 0.0 && (b.y - r1.y).abs() < 0.01 && (b.bottom() - r2.bottom()).abs() < 0.01, "{b:?}");
    }

    #[test]
    fn generated_flex_item_measures_its_text_not_the_quoted_value() {
        let (doc, tree) = build(
            "<a id=a></a>",
            "body{margin:0;font-size:16px} #a{display:inline-flex;flex-direction:column} #a::before{content:\"XY\"}",
            400.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let spec = FontSpec { family: "sans-serif".into(), size: 16.0, weight: 400, italic: false, letter_spacing: 0.0 };
        let expected = crate::font::SimpleMeasure.measure("XY", &spec);
        assert!((a.w - expected).abs() < 0.5, "width {} (expected {expected})", a.w);
    }

    #[test]
    fn percentage_max_width_image_contributes_no_min_content() {
        let (doc, tree) = build(
            "<div id=row><div id=a><img src=a.png width=300 height=100 style='height:60px;max-width:96%'></div><div id=b>x</div></div>",
            "body{margin:0} #row{display:flex;width:600px} #a{flex:1;display:flex;flex-direction:column} #b{flex:4}",
            800.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        assert!((a.w - 120.0).abs() < 0.5, "column width {}", a.w);
    }

    #[test]
    fn grid_auto_repeat_fixed_and_bounded_tracks_match_chromium() {
        let (doc, tree) = build(
            "<div id=g><div id=a></div><div id=b></div><div id=c></div></div>\
             <div id=h><div id=d></div><div id=e></div><div id=f></div><div id=k></div></div>",
            "body{margin:0} #g{display:grid;width:350px;gap:10px;grid-template-columns:repeat(auto-fill,100px)} #h{display:grid;width:700px;grid-template-columns:repeat(auto-fill,minmax(100px,200px))} #g>div,#h>div{height:20px}",
            800.0,
        );
        let g = |id: &str| tree.boxes[&doc.get_element_by_id(id).unwrap()];
        let (a, b, c) = (g("a"), g("b"), g("c"));
        assert!((a.w - 100.0).abs() < 0.5 && a.x.abs() < 0.5, "fixed repeat a {a:?}");
        assert!((b.x - 110.0).abs() < 0.5, "fixed repeat b {b:?}");
        assert!((c.x - 220.0).abs() < 0.5, "fixed repeat c {c:?}");
        let (d, e, f, k) = (g("d"), g("e"), g("f"), g("k"));
        assert!((d.w - 200.0).abs() < 0.5 && (e.x - 200.0).abs() < 0.5, "bounded repeat {d:?} {e:?}");
        assert!((f.x - 400.0).abs() < 0.5, "bounded repeat f {f:?}");
        assert!(k.x.abs() < 0.5 && (k.y - d.y - 20.0).abs() < 0.5, "wrapped item {k:?}");
    }

    #[test]
    fn grid_auto_fit_collapses_empty_tracks() {
        let (doc, tree) = build(
            "<div id=g><div id=a></div><div id=b></div></div>",
            "body{margin:0} #g{display:grid;width:350px;gap:10px;grid-template-columns:repeat(auto-fit,minmax(100px,1fr))} #g>div{height:20px}",
            400.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.w - 170.0).abs() < 0.5, "collapsed first track {}", a.w);
        assert!((b.x - 180.0).abs() < 0.5 && (b.w - 170.0).abs() < 0.5, "collapsed second {b:?}");
    }

    #[test]
    fn grid_fr_automatic_minimum_and_intrinsic_widths() {
        let (doc, tree) = build(
            "<div id=g><div id=a></div><div id=b></div></div>\
             <div id=h><div id=c style='width:100px'></div><div id=d style='width:50px'></div></div>\
             <div id=k><div id=e style='width:100px'></div><div id=f style='width:50px'></div></div>",
            "body{margin:0} #g{display:grid;width:300px;gap:10px;grid-template-columns:1fr 1fr} #g>div{height:20px;min-width:200px} #h{display:grid;width:max-content;gap:10px;grid-template-columns:1fr 1fr} #k{display:grid;width:min-content;grid-template-columns:1fr 1fr} #h>div,#k>div{height:20px}",
            800.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.w - 200.0).abs() < 0.5, "automatic minimum {a:?}");
        assert!((b.x - 210.0).abs() < 0.5 && (b.w - 200.0).abs() < 0.5, "automatic minimum b {b:?}");
        let h = tree.boxes[&doc.get_element_by_id("h").unwrap()];
        let c = tree.boxes[&doc.get_element_by_id("c").unwrap()];
        let d = tree.boxes[&doc.get_element_by_id("d").unwrap()];
        assert!((h.w - 210.0).abs() < 0.5, "max-content grid width {}", h.w);
        assert!((c.w - 100.0).abs() < 0.5 && (d.x - 110.0).abs() < 0.5, "max-content flex tracks {c:?} {d:?}");
        let k = tree.boxes[&doc.get_element_by_id("k").unwrap()];
        let e = tree.boxes[&doc.get_element_by_id("e").unwrap()];
        let f = tree.boxes[&doc.get_element_by_id("f").unwrap()];
        assert!((k.w - 150.0).abs() < 0.5, "min-content grid width {}", k.w);
        assert!((e.w - 100.0).abs() < 0.5 && (f.x - 100.0).abs() < 0.5, "min-content flex tracks {e:?} {f:?}");
    }

    #[test]
    fn grid_fr_percentage_width_item_keeps_content_minimum() {
        let (doc, tree) = build(
            "<div id=g><div id=a><div style='width:200px;height:10px'></div></div>\
             <div id=b><div style='width:50px;height:10px'></div></div></div>",
            "body{margin:0} #g{display:grid;width:300px;grid-template-columns:1fr 1fr} #g>div{width:100%;height:20px}",
            400.0,
        );
        let a = tree.boxes[&doc.get_element_by_id("a").unwrap()];
        let b = tree.boxes[&doc.get_element_by_id("b").unwrap()];
        assert!((a.w - 200.0).abs() < 0.5, "percent-width minimum {a:?}");
        assert!((b.x - 200.0).abs() < 0.5 && (b.w - 100.0).abs() < 0.5, "remaining fr track {b:?}");
    }
}

impl LayoutTree {
    /// Releases spare capacity in the layout maps and buffers once layout has settled.
    pub fn shrink_to_fit(&mut self) {
        self.texts.shrink_to_fit();
        self.images.shrink_to_fit();
        self.boxes.shrink_to_fit();
        self.box_paths.shrink_to_fit();
        for p in self.box_paths.values_mut() { p.shrink_to_fit(); }
        self.last_changed_boxes.shrink_to_fit();
        self.last_changed_texts.shrink_to_fit();
        self.last_changed_metrics.shrink_to_fit();
        self.metrics.shrink_to_fit();
        self.grid_tracks.shrink_to_fit();
        self.cell_widths.shrink_to_fit();
        self.row_layouts.shrink_to_fit();
        self.table_geometry.shrink_to_fit();
        self.line_cache.shrink_to_fit();
    }
}
