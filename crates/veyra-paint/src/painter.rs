//! Paints a layout tree onto a canvas: backgrounds, gradients, borders,
//! shadows, images, text, form controls, clipping, scrolling, opacity and
//! 2D transforms.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use veyra_common::{Color, Point, Rect, Size};
use veyra_css::style::{BackgroundClip, BackgroundOrigin, BackgroundRepeat, BackgroundSize, Transform2D};
use veyra_css::style::TextDecoration;
use veyra_css::values::{BorderStyle, ObjectFit, Overflow, Position, TextAlign};
use veyra_dom::NodeId;
use veyra_layout::{FormControlKind, FormInfo, LayoutBox, LayoutTree, MarkerShape, TextFragment, TextMeasure};

use crate::canvas::Canvas;
use crate::fonts::FontSystem;
use crate::images::{Image, ImageCache};

#[derive(Clone, Copy)]
pub struct PaintConfig<'a> {
    pub tree: &'a LayoutTree,
    pub fonts: &'a FontSystem,
    pub images: &'a ImageCache,
    pub viewport: Size,
    pub scroll: Point,
    pub scale: f32,
    pub background: Color,
    /// The focused text field's caret and selection anchor (character
    /// indices), drawn inside that field.
    pub caret: Option<(NodeId, usize, usize)>,
    /// Page text selection highlight rectangles, in page coordinates.
    pub text_selection: Option<&'a [Rect]>,
    /// Caret for a contenteditable element, in page coordinates.
    pub text_caret: Option<Rect>,
    /// Clip for the selection highlight (the owning scroller or viewport).
    /// Backing pixels for script-drawn `<canvas>` elements, keyed by DOM node.
    pub canvases: Option<&'a HashMap<NodeId, Arc<Image>>>,
    /// Reusable whole-tree paint index. The key carries the layout epoch and
    /// the DOM/style epochs; the damage clip is not in the key because the
    /// index is whole-tree and clipping only decides which entries are read.
    pub cache: Option<&'a std::cell::RefCell<PaintCache>>,
    pub paint_key: Option<PaintKey>,
    /// Opaque descendant interiors per box pointer, for a direct damage
    /// repaint: a solid background fill skips them so nested opaque layers
    /// do not paint the same pixels twice.
    pub opaque_holes: Option<&'a HashMap<usize, Vec<Rect>>>,
    /// Opaque box interiors that cover the page background, so a full-frame
    /// paint can skip the background underneath them.
    pub opaque_covers: Option<&'a [Rect]>,
}

impl<'a> PaintConfig<'a> {
    pub fn new(
        tree: &'a LayoutTree,
        fonts: &'a FontSystem,
        images: &'a ImageCache,
        viewport: Size,
    ) -> PaintConfig<'a> {
        PaintConfig {
            tree,
            fonts,
            images,
            viewport,
            scroll: Point::ZERO,
            scale: 1.0,
            background: Color::rgb(255, 255, 255),
            caret: None,
            text_selection: None,
            text_caret: None,
            canvases: None,
            cache: None,
            paint_key: None,
            opaque_holes: None,
            opaque_covers: None,
        }
    }
}

/// The parts of `r` outside `k`, as at most four disjoint rects.
fn subtract_piece(r: Rect, k: &Rect) -> Vec<Rect> {
    let i = r.intersection(k);
    if i.is_empty() {
        return vec![r];
    }
    let mut out = Vec::with_capacity(4);
    let (r_bottom, i_bottom) = (r.y + r.h, i.y + i.h);
    if i.y > r.y {
        out.push(Rect::new(r.x, r.y, r.w, i.y - r.y));
    }
    if i_bottom < r_bottom {
        out.push(Rect::new(r.x, i_bottom, r.w, r_bottom - i_bottom));
    }
    if i.x > r.x {
        out.push(Rect::new(r.x, i.y, i.x - r.x, i.h));
    }
    if i.x + i.w < r.x + r.w {
        out.push(Rect::new(i.x + i.w, i.y, r.x + r.w - (i.x + i.w), i.h));
    }
    out
}

/// Identifies the layout tree and style/mutation state a paint index was
/// built from. A change in any field forces a fresh index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintKey {
    pub layout: u64,
    pub styles: u64,
    pub mutation: u64,
}

/// Whole-tree paint inputs that do not depend on the clip or damage region:
/// text fragments bucketed by owner, and nodes hidden by `clip: rect(0 0 0 0)`.
pub struct PaintSnapshot {
    texts: HashMap<Option<NodeId>, Vec<u32>>,
    hidden: HashSet<NodeId>,
    /// The layout-tree identity and splice count this snapshot represents.
    tree_id: u64,
    edits_applied: usize,
    n_texts: usize,
    /// Layered descendants per stacking context, keyed by the context box's
    /// address. The snapshot is tied to one layout tree, so the paths and
    /// clips stay valid across this tree's paint regions.
    layers: RefCell<HashMap<usize, Rc<Vec<CachedHoist>>>>,
}

impl PaintSnapshot {
    fn build(tree: &LayoutTree) -> Rc<PaintSnapshot> {
        if dbg_paint() {
            DBG_SNAP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            DBG_FRAG.fetch_add(tree.texts.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        let mut texts: HashMap<Option<NodeId>, Vec<u32>> = HashMap::new();
        for (i, t) in tree.texts.iter().enumerate() {
            texts.entry(t.owner).or_default().push(i as u32);
        }
        let mut hidden = HashSet::new();
        if let Some(root) = &tree.root {
            collect_hidden_nodes(root, false, &mut hidden);
        }
        if dbg_paint() {
            DBG_HID.fetch_add(tree_count_boxes(tree) as u64, std::sync::atomic::Ordering::Relaxed);
        }
        Rc::new(PaintSnapshot {
            texts,
            hidden,
            tree_id: tree.paint_tree_id,
            edits_applied: tree.paint_edits.len(),
            n_texts: tree.texts.len(),
            layers: RefCell::new(HashMap::new()),
        })
    }

    /// Updates this layout-tied snapshot from the tree's recorded subtree
    /// splices. Returns false when the tree was replaced, the edit log was
    /// reset, or a splice does not match the snapshot's fragment buckets; the
    /// caller then does a full rebuild.
    fn sync_tree(&mut self, tree: &LayoutTree) -> bool {
        if self.tree_id == 0 || tree.paint_tree_id != self.tree_id {
            return false;
        }
        if self.edits_applied > tree.paint_edits.len() {
            return false;
        }
        if self.edits_applied == tree.paint_edits.len() {
            return true;
        }
        let edits = &tree.paint_edits[self.edits_applied..];
        for edit in edits {
            if !self.apply_edit(edit) {
                return false;
            }
        }
        self.edits_applied = tree.paint_edits.len();
        self.layers.borrow_mut().clear();
        if dbg_paint() {
            DBG_SYNC_EDITS.fetch_add(edits.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        true
    }

    fn apply_edit(&mut self, edit: &veyra_layout::PaintTextEdit) -> bool {
        if edit.hidden_removed.len() + edit.hidden_added.len() > 0 {
            for n in &edit.hidden_removed { self.hidden.remove(n); }
            for n in &edit.hidden_added { self.hidden.insert(*n); }
        }
        let removed = edit.removed_owners.len();
        let inserted = edit.inserted_owners.len();
        if removed == 0 && inserted == 0 {
            return true;
        }
        let Some(old_end) = edit.at.checked_add(removed) else { return false };
        if old_end > self.n_texts {
            return false;
        }
        // Prove the removed range matches the owners recorded by layout before
        // changing anything: every bucket's entries in [at, old_end) must
        // match that owner's count in removed_owners, and no other owner may
        // appear there.
        let mut expected: HashMap<Option<NodeId>, usize> = HashMap::new();
        for owner in &edit.removed_owners {
            *expected.entry(*owner).or_insert(0) += 1;
        }
        for (owner, v) in &self.texts {
            let a = v.partition_point(|&x| (x as usize) < edit.at);
            let b = v.partition_point(|&x| (x as usize) < old_end);
            let got = b - a;
            if got > 0 {
                match expected.get_mut(owner) {
                    Some(exp) if *exp == got => *exp = 0,
                    _ => return false,
                }
            }
        }
        if expected.values().any(|&n| n != 0) {
            return false;
        }
        let delta = inserted as isize - removed as isize;
        for v in self.texts.values_mut() {
            let a = v.partition_point(|&x| (x as usize) < edit.at);
            let b = v.partition_point(|&x| (x as usize) < old_end);
            if a < b {
                v.drain(a..b);
            }
            if delta != 0 {
                for x in v.iter_mut().skip(a) {
                    *x = (*x as isize + delta) as u32;
                }
            }
        }
        for (k, owner) in edit.inserted_owners.iter().enumerate() {
            let idx = (edit.at + k) as u32;
            let v = self.texts.entry(*owner).or_default();
            let pos = v.partition_point(|&x| x < idx);
            v.insert(pos, idx);
        }
        self.texts.retain(|_, v| !v.is_empty());
        self.n_texts = self.n_texts - removed + inserted;
        true
    }

    fn layers_for(&self, key: usize, context: &LayoutBox) -> Rc<Vec<CachedHoist>> {
        if let Some(cached) = self.layers.borrow().get(&key) {
            if dbg_paint() { DBG_LAYER_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
            return cached.clone();
        }
        let mut out = Vec::new();
        let mut visited = 0u64;
        collect_layers_cached(context, &mut Vec::new(), &mut Vec::new(), &mut out, &mut visited);
        if dbg_paint() {
            DBG_LAYER_SCANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            DBG_LAYER_BOXES.fetch_add(visited, std::sync::atomic::Ordering::Relaxed);
            DBG_LAYER_ITEMS.fetch_add(out.len() as u64, std::sync::atomic::Ordering::Relaxed);
            DBG_LAYER_MISSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let cached = Rc::new(out);
        self.layers.borrow_mut().insert(key, cached.clone());
        cached
    }
}

/// One layered descendant of a stacking context: its child-index path from
/// the context and the overflow clips between them.
#[derive(Debug, Clone)]
struct CachedHoist {
    path: Vec<usize>,
    clips: Vec<Rect>,
}

fn resolve_layer_path<'b>(mut b: &'b LayoutBox, path: &[usize]) -> Option<&'b LayoutBox> {
    for &i in path {
        b = b.children.get(i)?;
    }
    Some(b)
}

fn tree_count_boxes(tree: &LayoutTree) -> usize {
    fn walk(b: &LayoutBox) -> usize {
        1 + b.children.iter().map(|c| walk(c)).sum::<usize>()
    }
    tree.root.as_ref().map(walk).unwrap_or(0)
}

pub struct PaintCache {
    key: Option<PaintKey>,
    snapshot: Option<Rc<PaintSnapshot>>,
    /// Reuse a snapshot across in-place subtree reflows; the env switch
    /// gives the before count for the cache guard proof.
    reuse: bool,
}

impl Default for PaintCache {
    fn default() -> Self {
        PaintCache {
            key: None,
            snapshot: None,
            reuse: std::env::var_os("VEYRA_NO_SNAPSHOT_REUSE").is_none(),
        }
    }
}

impl PaintCache {
    /// Returns the index for `key`, rebuilding it only when the layout,
    /// style or mutation epoch changed. When the layout tree kept its identity
    /// and recorded splices, update the existing snapshot in place instead.
    pub fn snapshot(&mut self, key: PaintKey, tree: &LayoutTree) -> Rc<PaintSnapshot> {
        if self.key != Some(key) || self.snapshot.is_none() {
            if self.reuse {
                if let Some(rc) = self.snapshot.as_mut() {
                    if let Some(snap) = Rc::get_mut(rc) {
                        if snap.sync_tree(tree) {
                            self.key = Some(key);
                            return rc.clone();
                        }
                    }
                }
            }
            self.snapshot = Some(PaintSnapshot::build(tree));
            self.key = Some(key);
        }
        self.snapshot.as_ref().expect("snapshot").clone()
    }
}

/// Splits text into runs of a single direction, in visual order. `base` is the
/// embedding level the runs are ordered in (0 left to right, 1 right to left).
fn direction_runs(text: &str, base: u8) -> Vec<(bool, &str)> {
    let mut runs: Vec<(bool, &str)> = Vec::new();
    let mut start = 0;
    let mut current: Option<bool> = None;
    for (i, ch) in text.char_indices() {
        let rtl = veyra_layout::bidi::level_for(ch, base) % 2 == 1;
        match current {
            Some(c) if c == rtl => {}
            Some(c) => {
                runs.push((c, &text[start..i]));
                start = i;
                current = Some(rtl);
            }
            None => current = Some(rtl),
        }
    }
    if let Some(c) = current {
        runs.push((c, &text[start..]));
    }
    if base == 1 {
        // Right-to-left paragraphs place later runs further left.
        runs.reverse();
    }
    runs
}

fn has_background(b: &LayoutBox) -> bool {
    b.style.background_color.a > 0 || !b.style.background_layers.is_empty()
}

/// Whether a paint pass draws the fixed-position boxes of the document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FixedMode {
    Include,
    /// Skip them: a scrolled repaint moves the cached pixels, and a box that
    /// does not move must not be moved with them.
    Skip,
    /// Draw only them, over the backdrop painted by the `Skip` pass.
    Only,
}

/// The colour the canvas is filled with before anything is painted: the root's
/// background, or the body's when the root has none.
pub fn page_background(tree: &LayoutTree, fallback: Color) -> Color {
    if let Some(root) = &tree.root {
        if root.style.background_color.a == 0 {
            if let Some(body) = root.children.iter().find(|b| b.tag == "body") {
                if body.style.background_color.a > 0 {
                    return body.style.background_color;
                }
            }
        }
    }
    fallback
}

fn fill_page_background(canvas: &mut Canvas, bounds: Rect, background: Color, covers: Option<&[Rect]>) {
    let Some(covers) = covers else {
        canvas.fill(background);
        return;
    };
    let mut pieces = vec![bounds];
    for k in covers {
        pieces = pieces.into_iter().flat_map(|p| subtract_piece(p, k)).collect();
        if pieces.is_empty() {
            return;
        }
    }
    for piece in pieces {
        canvas.fill_rect(piece, background, bounds);
    }
}

pub fn paint_page(cfg: &PaintConfig) -> Canvas {
    // 8.0 is the engine's density ceiling (`page::MAX_DPR`): 500% zoom on a
    // 1.0 display and 400% on a 2.0 one still rasterise at the zoom instead of
    // scaling their last stretch.
    let scale = cfg.scale.clamp(0.25, 8.0);
    let width = (cfg.viewport.w * scale).round().max(1.0) as usize;
    let height = (cfg.viewport.h * scale).round().max(1.0) as usize;
    let mut canvas = Canvas::new(width, height);

    let background = page_background(cfg.tree, cfg.background);
    let bounds = canvas.bounds();
    fill_page_background(&mut canvas, bounds, background, cfg.opaque_covers);

    paint_region(cfg, canvas, bounds, FixedMode::Include)
}

/// Records the page as a display list for a GPU renderer: the same walk as
/// `paint_page`, with drawing operations collected instead of rasterised.
pub fn record_page(cfg: &PaintConfig) -> crate::DisplayList {
    let scale = cfg.scale.clamp(0.25, 8.0);
    let width = (cfg.viewport.w * scale).round().max(1.0) as usize;
    let height = (cfg.viewport.h * scale).round().max(1.0) as usize;
    let mut canvas = Canvas::recording(width, height, true);
    let bounds = canvas.bounds();
    fill_page_background(&mut canvas, bounds, page_background(cfg.tree, cfg.background), cfg.opaque_covers);
    paint_region(cfg, canvas, bounds, FixedMode::Include).into_display_list()
}

/// Paints the document into an existing canvas, clipped to `clip`.
///
/// Scrolling reuses the previously painted pixels and has to repaint only the
/// band that scrolled into view, so the painter must be able to draw into a
/// region instead of a fresh canvas.
static DBG_SNAP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_FRAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_HID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_REG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_LAYER_SCANS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_LAYER_BOXES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_LAYER_ITEMS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_LAYER_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_LAYER_MISSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DBG_SYNC_EDITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn dbg_paint() -> bool { std::env::var_os("VEYRA_DEBUG_PC").is_some() }
fn dbg_paint_print() {
    if !dbg_paint() { return; }
    eprintln!("PC reg={} snap={} frag={} hid={} supd={} lscan={} lbox={} litem={} lhit={} lmiss={}",
        DBG_REG.load(std::sync::atomic::Ordering::Relaxed),
        DBG_SNAP.load(std::sync::atomic::Ordering::Relaxed),
        DBG_FRAG.load(std::sync::atomic::Ordering::Relaxed),
        DBG_HID.load(std::sync::atomic::Ordering::Relaxed),
        DBG_SYNC_EDITS.load(std::sync::atomic::Ordering::Relaxed),
        DBG_LAYER_SCANS.load(std::sync::atomic::Ordering::Relaxed),
        DBG_LAYER_BOXES.load(std::sync::atomic::Ordering::Relaxed),
        DBG_LAYER_ITEMS.load(std::sync::atomic::Ordering::Relaxed),
        DBG_LAYER_HITS.load(std::sync::atomic::Ordering::Relaxed),
        DBG_LAYER_MISSES.load(std::sync::atomic::Ordering::Relaxed));
}

pub fn paint_region(cfg: &PaintConfig, canvas: Canvas, clip: Rect, mode: FixedMode) -> Canvas {
    let scale = cfg.scale.clamp(0.25, 8.0);
    let t0 = std::time::Instant::now();
    if dbg_paint() { DBG_REG.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
    // (`VEYRA_DEBUG_PAINT_TIME` prints this region's setup and walk time.)
    let snapshot = match (cfg.cache, cfg.paint_key) {
        (Some(cache), Some(key)) => cache.borrow_mut().snapshot(key, cfg.tree),
        _ => PaintSnapshot::build(cfg.tree),
    };
    let mut painter = Painter {
        canvas,
        fonts: cfg.fonts,
        images: cfg.images,
        scale,
        scroll: cfg.scroll,
        offset: Point::ZERO,
        clip: vec![clip],
        snapshot,
        all_texts: &cfg.tree.texts,
        layer_budget: 6,
        svg_cache: HashMap::new(),
        fixed_mode: mode,
        layer_cache: std::env::var_os("VEYRA_NO_LAYER_CACHE").is_none(),
        cull: std::env::var_os("VEYRA_PAINT_NO_CULL").is_none(),
        caret: cfg.caret,
        root: cfg.tree.root.as_ref().map(|r| r as *const LayoutBox).unwrap_or(std::ptr::null()),
        canvases: cfg.canvases,
        propagated_body_bg: cfg.tree.root.as_ref().is_some_and(|root| {
            root.style.background_color.a == 0
                && root.style.background_layers.is_empty()
                && root.style.mask_image.is_none()
                && root.children.iter().any(|b| {
                    b.tag == "body" && b.style.background_color.a > 0
                })
        }),
        opaque_holes: cfg.opaque_holes,
        opacity_scale: 1.0,
    };
    let t1 = std::time::Instant::now();
    if let Some(root) = &cfg.tree.root {
        painter.paint_box(root, false);
    }
    // Selection highlight and contenteditable caret sit above the text like a
    // browser's own selection layer; the canvas clip keeps them inside the
    // region being painted.
    let canvas_bounds = painter.canvas.bounds();
    if let Some(rects) = cfg.text_selection {
        let s = painter.scale;
        let (sx, sy) = (cfg.scroll.x, cfg.scroll.y);
        let color = Color::rgba(51, 144, 255, 105);
        for r in rects {
            let dev = Rect::new((r.x - sx) * s, (r.y - sy) * s, r.w * s, r.h * s);
            if !dev.intersection(&canvas_bounds).is_empty() {
                painter.canvas.fill_rect(dev, color, canvas_bounds);
            }
        }
    }
    if let Some(r) = cfg.text_caret {
        let s = painter.scale;
        let dev = Rect::new(
            (r.x - cfg.scroll.x) * s,
            (r.y - cfg.scroll.y) * s,
            (r.w * s).max(1.0),
            r.h * s,
        );
        if !dev.intersection(&canvas_bounds).is_empty() {
            painter.canvas.fill_rect(dev, Color::rgb(0, 0, 0), canvas_bounds);
        }
    }
    shadow::flush("region");
    if std::env::var_os("VEYRA_DEBUG_PAINT_TIME").is_some() {
        eprintln!("PAINTTIME setup={:?} walk={:?} clip={clip:?}", t1 - t0, t1.elapsed());
    }
    dbg_paint_print();
    painter.canvas
}

/// Box-shadow instrumentation (`VEYRA_DEBUG_SHADOW`). Counts what the blurred
/// shadow path really touches instead of guessing: one blur is a stack of
/// translucent rounded rects, so the pixel count is the sum over every step.
mod shadow {
    use std::sync::atomic::{AtomicU64, Ordering};

    pub static NS: AtomicU64 = AtomicU64::new(0);
    pub static PX: AtomicU64 = AtomicU64::new(0);
    pub static STEPS: AtomicU64 = AtomicU64::new(0);
    pub static BOXES: AtomicU64 = AtomicU64::new(0);
    pub static BLOBS: AtomicU64 = AtomicU64::new(0);

    pub fn verbose() -> u8 {
        std::env::var("VEYRA_DEBUG_SHADOW")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn flush(what: &str) {
        if verbose() == 0 {
            return;
        }
        let ns = NS.swap(0, Ordering::Relaxed);
        let px = PX.swap(0, Ordering::Relaxed);
        let steps = STEPS.swap(0, Ordering::Relaxed);
        let boxes = BOXES.swap(0, Ordering::Relaxed);
        let blobs = BLOBS.swap(0, Ordering::Relaxed);
        let (builds, hits) = crate::shadows::stats();
        eprintln!(
            "SHADOW {what} boxes={boxes} blobs={blobs} steps={steps} px={px} blur_ms={:.2} raster_builds={builds} raster_hits={hits}",
            ns as f64 / 1e6
        );
        crate::shadows::reset_stats();
    }
}

struct Painter<'a> {
    canvas: Canvas,
    fonts: &'a FontSystem,
    images: &'a ImageCache,
    scale: f32,
    scroll: Point,
    offset: Point,
    clip: Vec<Rect>,
    snapshot: Rc<PaintSnapshot>,
    all_texts: &'a [std::rc::Rc<TextFragment>],
    layer_budget: u32,
    /// Rasterised inline SVG artwork keyed by source identity, pixel size and
    /// colour, so a repeated icon is only drawn once.
    svg_cache: HashMap<(usize, u32, u32, u32, u64), Arc<Image>>,
    fixed_mode: FixedMode,
    layer_cache: bool,
    cull: bool,
    caret: Option<(NodeId, usize, usize)>,
    /// The root box, which is always a stacking context.
    root: *const LayoutBox,
    canvases: Option<&'a HashMap<NodeId, Arc<Image>>>,
    /// True when the root has no background of its own, so the body's
    /// background colour is propagated to the canvas and already covers it.
    propagated_body_bg: bool,
    opaque_holes: Option<&'a HashMap<usize, Vec<Rect>>>,
    /// Opacity for a text-only element painted directly instead of through a
    /// composited layer; glyph alpha is multiplied by this value.
    opacity_scale: f32,
}

/// A box painted in its stacking context's positioned layers rather than
/// where it sits in the tree, with the overflow clips of its ancestors
/// between that stacking context and itself (page coordinates).
/// Painted in a positioned layer: positioned boxes, and boxes that paint
/// as if positioned (opacity below 1, transforms).
fn is_layered(b: &LayoutBox) -> bool {
    b.style.position != Position::Static || b.style.opacity < 0.999 || b.style.transform.is_some()
}

/// The z-index a layered box is ordered by (`auto` sorts with 0).
fn layer_z(b: &LayoutBox) -> i32 {
    if b.style.position != Position::Static && !b.style.z_index_auto {
        b.style.z_index
    } else {
        0
    }
}

impl<'a> Painter<'a> {
    #[inline]
    fn map(&self, r: Rect) -> Rect {
        Rect::new(
            (r.x + self.offset.x - self.scroll.x) * self.scale,
            (r.y + self.offset.y - self.scroll.y) * self.scale,
            r.w * self.scale,
            r.h * self.scale,
        )
    }

    #[inline]
    fn clip_rect(&self) -> Rect {
        *self.clip.last().unwrap_or(&self.canvas.bounds())
    }

    fn paint_box(&mut self, b: &LayoutBox, skip_layer: bool) {
        static DEBUG_BOX: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *DEBUG_BOX.get_or_init(|| std::env::var_os("VEYRA_DEBUG_PAINT_BOX").is_some()) {
            let t = std::time::Instant::now();
            self.paint_box_inner(b, skip_layer);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            if ms > 4.0 {
                eprintln!(
                    "PAINTBOX {ms:.1}ms node={:?} rect={:?} layer={} clip={} kids={} op={} tf={}",
                    b.node, b.rect, skip_layer, b.clip, b.children.len(), b.style.opacity, b.style.transform.is_some()
                );
            }
            return;
        }
        self.paint_box_inner(b, skip_layer)
    }

    fn paint_box_inner(&mut self, b: &LayoutBox, skip_layer: bool) {
        // `clip: rect(0,0,0,0)` takes the box and its subtree out of painting
        // while leaving it in the DOM (and readable to assistive tech).
        if b.style.clip_hidden || b.node.is_some_and(|n| self.snapshot.hidden.contains(&n)) {
            return;
        }
        // Opacity applies to the whole subtree, so nothing under a fully
        // transparent box can show. Painting it into a layer only to composite
        // at zero cost mdBook ~7 ms per hidden code-block toolbar per frame.
        if b.style.opacity <= 0.0 {
            return;
        }
        match self.fixed_mode {
            FixedMode::Include => {}
            FixedMode::Skip if b.style.position == Position::Fixed => return,
            // Fixed boxes are painted separately, after the moving content.
            // Their ancestor clip chain is deliberately ignored: a fixed box is
            // positioned against the viewport, and the region being repainted
            // is already the intersection with the visible canvas.
            FixedMode::Only => {
                if b.style.position != Position::Fixed {
                    // Only the root starts the search: fixed boxes are
                    // painted in z-index order, each with its whole subtree.
                    if std::ptr::eq(b, self.root) {
                        let mut fixed = Vec::new();
                        collect_fixed(b, &mut fixed);
                        fixed.sort_by_key(|f| layer_z(f));
                        for f in fixed {
                            self.fixed_mode = FixedMode::Include;
                            self.paint_box(f, false);
                            self.fixed_mode = FixedMode::Only;
                        }
                    }
                    return;
                }
            }
            FixedMode::Skip => {}
        }
        let clip = self.clip_rect();
        // The subtree's conservative ink reach decides whether anything at
        // all can land in this band. A fixed box is mapped without scroll,
        // exactly as its own paint is.
        let pb = if b.style.position == Position::Fixed {
            Rect::new(
                (b.paint_bounds.x + self.offset.x) * self.scale,
                (b.paint_bounds.y + self.offset.y) * self.scale,
                b.paint_bounds.w * self.scale,
                b.paint_bounds.h * self.scale,
            )
        } else {
            self.map(b.paint_bounds)
        };
        if self.cull && pb.intersection(&clip).is_empty() {
            return;
        }
        let mapped = self.map(b.rect);
        let own_texts = b
            .node
            .and_then(|n| self.snapshot.texts.get(&Some(n)))
            .is_some_and(|v| !v.is_empty());
        if !mapped.intersects(&clip)
            && b.children.is_empty()
            && b.image.is_none()
            && b.svg.is_none()
            && !own_texts
        {
            return;
        }

        let fixed = b.style.position == Position::Fixed;
        let saved_scroll = if fixed {
            let s = self.scroll;
            self.scroll = Point::ZERO;
            Some(s)
        } else {
            None
        };

        let wants_layer = b.style.opacity < 0.999 || b.style.transform.is_some();
        // A box with opacity that paints only plain text needs no layer: each
        // glyph already blends with its own coverage, so the element opacity
        // can multiply the glyph alpha directly. This skips the layer canvas
        // allocation and the full-bounds composite pass over transparent pixels.
        let direct_opacity = !skip_layer
            && b.style.transform.is_none()
            && b.style.opacity > 0.0
            && b.style.opacity < 0.999
            && b.children.is_empty()
            && b.image.is_none()
            && b.svg.is_none()
            && b.form.is_none()
            && b.style.background_color.a == 0
            && b.style.background_layers.is_empty()
            && b.style.box_shadows.is_empty()
            && b.style.mask_image.is_none()
            && b.style.background_clip != BackgroundClip::Text
            && b.border.top <= 0.0
            && b.border.right <= 0.0
            && b.border.bottom <= 0.0
            && b.border.left <= 0.0
            && b.collapsed_edges.is_empty()
            && self
                .canvases
                .and_then(|c| b.node.and_then(|n| c.get(&n)))
                .is_none()
            && b.node
                .and_then(|n| self.snapshot.texts.get(&Some(n)))
                .is_some_and(|v| {
                    !v.is_empty()
                        && v.iter().all(|&i| {
                            self.all_texts
                                .get(i as usize)
                                .is_some_and(|t| t.decoration == TextDecoration::None)
                        })
                });
        if !skip_layer && wants_layer && self.layer_budget > 0 && !direct_opacity {
            self.paint_layer(b);
            if let Some(s) = saved_scroll {
                self.scroll = s;
            }
            return;
        }
        let saved_opacity_scale = self.opacity_scale;
        if direct_opacity {
            self.opacity_scale *= b.style.opacity;
        }

        // `overflow` on the root element or on body propagates to the
        // viewport; it must not clip the box itself (CSS Overflow 3). A
        // `body { overflow-y: scroll }` with height 0 otherwise hides the
        // whole page even though its flow content is visible.
        let clips_self = b.clip && b.tag != "html" && b.tag != "body";
        if clips_self {
            self.clip.push(self.map(b.padding_box()).intersection(&clip));
        }

        self.paint_shadows(b);
        if self.can_combine_border(b) {
            self.paint_background_border_combined(b);
        } else {
            self.paint_background(b);
            self.paint_borders(b);
        }

        if let Some(form) = b.form.clone() {
            self.paint_form(b, &form);
        }

        if let Some(url) = &b.image {
            if let Some(img) = self.images.get(url) {
                let dst = self.map(b.content);
                let radius = b.style.border_radius * self.scale;
                let clip = self.clip_rect();
                let scaled = dst.w < img.width as f32 || dst.h < img.height as f32;
                self.canvas
                    .draw_image_shared(&img, dst, clip, radius, b.style.opacity, scaled);
            }
        }

        if let Some(node) = b.node {
            if let Some(img) = self.canvases.and_then(|c| c.get(&node)) {
                let content = self.map(b.content);
                if content.w >= 0.5 && content.h >= 0.5 && b.content.w > 0.0 && b.content.h > 0.0 {
                    let nw = img.width.max(1) as f32;
                    let nh = img.height.max(1) as f32;
                    let (cw, ch) = (b.content.w, b.content.h);
                    // object-fit, in CSS pixels; the natural size is the frame's
                    // pixel size, which is also its CSS size for video.
                    let (fw, fh) = match b.style.object_fit {
                        ObjectFit::Fill => (cw, ch),
                        ObjectFit::Contain => {
                            let s = (cw / nw).min(ch / nh);
                            (nw * s, nh * s)
                        }
                        ObjectFit::Cover => {
                            let s = (cw / nw).max(ch / nh);
                            (nw * s, nh * s)
                        }
                        ObjectFit::None => (nw, nh),
                        ObjectFit::ScaleDown => {
                            let s = (cw / nw).min(ch / nh).min(1.0);
                            (nw * s, nh * s)
                        }
                    };
                    let (px, py) = b.style.object_position;
                    let ox = px.resolve_or(cw - fw, (cw - fw) * 0.5);
                    let oy = py.resolve_or(ch - fh, (ch - fh) * 0.5);
                    let fitted = Rect::new(b.content.x + ox, b.content.y + oy, fw, fh);
                    let dst = self.map(fitted);
                    // Content never paints outside the element's content box.
                    let inside = fitted.x >= b.content.x - 0.01
                        && fitted.y >= b.content.y - 0.01
                        && fitted.x + fitted.w <= b.content.x + b.content.w + 0.01
                        && fitted.y + fitted.h <= b.content.y + b.content.h + 0.01;
                    let clip = if inside { self.clip_rect() } else { self.clip_rect().intersection(&content) };
                    let radius = if inside { b.style.border_radius * self.scale } else { 0.0 };
                    if dst.w >= 0.5 && dst.h >= 0.5 && clip.w > 0.0 && clip.h > 0.0 {
                        self.canvas.draw_image_shared(img, dst, clip, radius, b.style.opacity, true);
                    }
                }
            }
        }

        if let Some(svg) = &b.svg {
            let dst = self.map(b.content);
            if dst.w >= 1.0 && dst.h >= 1.0 {
                let img = self.inline_svg_image(&svg.markup, dst.w, dst.h, b.style.color, &svg.styles);
                if let Some(img) = img {
                    let clip = self.clip_rect();
                    let radius = b.style.border_radius * self.scale;
                    self.canvas
                        .draw_image_shared(&img, dst, clip, radius, b.style.opacity, true);
                }
            }
        }

        if self.is_stacking_context(b) {
            self.paint_stacking_context(b);
        } else {
            self.paint_flow_children(b);
            self.paint_own_text(b);
        }
        // Collapsed table borders belong above every cell background, so the
        // table paints them after its children, once each, on the shared grid
        // line rather than four times from four neighbouring cells.
        if !b.collapsed_edges.is_empty() {
            self.paint_collapsed_edges(b);
        }

        if clips_self {
            self.clip.pop();
        }
        if let Some(s) = saved_scroll {
            self.scroll = s;
        }
        self.opacity_scale = saved_opacity_scale;
    }

    /// Rasterises (and caches) an inline `<svg>` subtree at its painted size.
    /// Oversized artwork is rendered at a bounded resolution and scaled by the
    /// draw call so a full-bleed illustration cannot blow up memory.
    fn inline_svg_image(
        &mut self,
        markup: &Rc<str>,
        w: f32,
        h: f32,
        color: Color,
        styles: &[veyra_layout::SvgStyleOverride],
    ) -> Option<Arc<Image>> {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(styles, &mut hasher);
        let style_hash = std::hash::Hasher::finish(&hasher);
        let key = (
            Rc::as_ptr(markup) as *const u8 as usize,
            w.round().max(1.0) as u32,
            h.round().max(1.0) as u32,
            ((color.r as u32) << 24) | ((color.g as u32) << 16) | ((color.b as u32) << 8) | color.a as u32,
            style_hash,
        );
        if let Some(img) = self.svg_cache.get(&key) {
            return Some(img.clone());
        }
        let (mut rw, mut rh) = (w.round().max(1.0) as usize, h.round().max(1.0) as usize);
        let max_pixels = 4_000_000usize;
        if rw.saturating_mul(rh) > max_pixels {
            let factor = (max_pixels as f32 / (rw * rh) as f32).sqrt();
            rw = ((rw as f32 * factor).round() as usize).max(1);
            rh = ((rh as f32 * factor).round() as usize).max(1);
        }
        let img = Arc::new(crate::svg::render_with_fonts_styles(
            markup,
            rw,
            rh,
            color,
            Some(self.fonts),
            styles,
        )?);
        if self.svg_cache.len() > 512 {
            self.svg_cache.clear();
        }
        self.svg_cache.insert(key, img.clone());
        Some(img)
    }

    fn paint_own_text(&mut self, b: &LayoutBox) {
        if let Some(node) = b.node {
            let all = self.all_texts;
            let n = self.snapshot.texts.get(&Some(node)).map_or(0, |v| v.len());
            if n == 0 {
                return;
            }
            if b.style.background_clip == BackgroundClip::Text && has_background(b) {
                let frags: Vec<&TextFragment> = self
                    .snapshot
                    .texts
                    .get(&Some(node))
                    .map(|v| v.iter().map(|&i| all[i as usize].as_ref()).collect())
                    .unwrap_or_default();
                self.paint_clipped_text(b, &frags);
            } else {
                for k in 0..n {
                    let idx = match self.snapshot.texts.get(&Some(node)).and_then(|v| v.get(k)) {
                        Some(&i) => i as usize,
                        None => break,
                    };
                    self.paint_text(&all[idx]);
                }
            }
        }
    }

    /// Stacking contexts: the root, positioned boxes with a z-index, fixed
    /// and sticky boxes, and boxes with opacity or a transform.
    fn is_stacking_context(&self, b: &LayoutBox) -> bool {
        std::ptr::eq(b, self.root)
            || matches!(b.style.position, Position::Fixed | Position::Sticky)
            || (b.style.position != Position::Static && !b.style.z_index_auto)
            || b.style.opacity < 0.999
            || b.style.transform.is_some()
    }

    /// The in-flow children; layered ones belong to the stacking context.
    fn paint_flow_children(&mut self, b: &LayoutBox) {
        for c in &b.children {
            if !is_layered(c) {
                self.paint_box(c, false);
            }
        }
    }

    /// CSS 2 Appendix E within one stacking context: layered descendants
    /// with negative z-index, then the in-flow content, then layered
    /// descendants with z-index auto/0 in tree order, then positive z-index.
    /// Positioned boxes are gathered from the whole context, not only from
    /// siblings, so a `z-index: 3` search box nested in an early wrapper
    /// still paints over a later `position: fixed` photo.
    fn paint_stacking_context(&mut self, b: &LayoutBox) {
        let key = b as *const LayoutBox as usize;
        let cached: Rc<Vec<CachedHoist>> = if self.layer_cache {
            self.snapshot.layers_for(key, b)
        } else {
            // Diagnostic path for counting what the scan does: build the same
            // list without storing it.
            let mut out = Vec::new();
            let mut visited = 0u64;
            collect_layers_cached(b, &mut Vec::new(), &mut Vec::new(), &mut out, &mut visited);
            if dbg_paint() {
                DBG_LAYER_SCANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                DBG_LAYER_BOXES.fetch_add(visited, std::sync::atomic::Ordering::Relaxed);
                DBG_LAYER_ITEMS.fetch_add(out.len() as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Rc::new(out)
        };
        let mut negative: Vec<(&LayoutBox, &CachedHoist)> = Vec::new();
        let mut zero: Vec<(&LayoutBox, &CachedHoist)> = Vec::new();
        let mut positive: Vec<(&LayoutBox, &CachedHoist)> = Vec::new();
        for h in cached.iter() {
            let layer_b = resolve_layer_path(b, &h.path).expect("cached layer path is in this tree");
            let z = layer_z(layer_b);
            if z < 0 {
                negative.push((layer_b, h));
            } else if z == 0 {
                zero.push((layer_b, h));
            } else {
                positive.push((layer_b, h));
            }
        }
        negative.sort_by_key(|(layer_b, _)| layer_z(layer_b));
        positive.sort_by_key(|(layer_b, _)| layer_z(layer_b));
        for (layer_b, h) in &negative {
            self.paint_hoisted(layer_b, &h.clips);
        }
        self.paint_flow_children(b);
        self.paint_own_text(b);
        for (layer_b, h) in zero.iter().chain(positive.iter()) {
            self.paint_hoisted(layer_b, &h.clips);
        }
    }

    fn paint_hoisted(&mut self, layer_b: &LayoutBox, clips: &[Rect]) {
        let depth = self.clip.len();
        for r in clips {
            let mapped = self.map(*r).intersection(&self.clip_rect());
            self.clip.push(mapped);
        }
        self.paint_box(layer_b, false);
        self.clip.truncate(depth);
    }

    fn paint_shadows(&mut self, b: &LayoutBox) {
        let clip = self.clip_rect();
        // An outer shadow is drawn only outside the border box (CSS
        // Backgrounds §7.1). Dawn draws its input and button outlines as
        // `0 0 0 1px` shadows on transparent `::after` boxes; filling the
        // whole shadow rectangle painted those boxes solid grey. The excluded
        // area is a plus of whole pixels inside the box; the corner squares of
        // a rounded box are still painted (approximation inside the curve).
        // Under an opaque background this is pixel-identical to painting the
        // full shadow and covering it, and skips the hidden work.
        let inner = Some((self.map(b.rect), b.style.border_radius * self.scale));
        let debug = shadow::verbose();
        for sh in &b.style.box_shadows {
            if sh.inset {
                continue;
            }
            shadow::BOXES.fetch_add(1, Ordering::Relaxed);
            if debug >= 2 {
                eprintln!(
                    "SHADOWBOX {:.0}x{:.0} blur={:.1} spread={:.1} a={} scale={}",
                    b.rect.w * self.scale,
                    b.rect.h * self.scale,
                    sh.blur * self.scale,
                    sh.spread * self.scale,
                    sh.color.a,
                    self.scale
                );
            }
            let base = Rect::new(
                b.rect.x + sh.x - sh.spread,
                b.rect.y + sh.y - sh.spread,
                (b.rect.w + sh.spread * 2.0).max(1.0),
                (b.rect.h + sh.spread * 2.0).max(1.0),
            );
            let radius = (b.style.border_radius + sh.spread).max(0.0) * self.scale;
            let blur = sh.blur * self.scale;
            let mapped = self.map(base);
            if blur <= 0.5 {
                if let Some(inner) = inner {
                    self.shadow_outside(mapped, radius, sh.color, clip, inner);
                } else {
                    self.canvas.fill_round_rect(mapped, radius, sh.color, clip);
                }
            } else {
                // A real Gaussian, built once and blitted from the cache: the
                // shadow's own pixels do not depend on the scroll offset, so a
                // frame that only moved the viewport reuses them.
                let shape = self.map(base);
                // Timed from here, so a cache miss shows its build cost too.
                let t = std::time::Instant::now();
                let raster = crate::shadows::cached_clipped(
                    shape,
                    radius,
                    blur / 2.0,
                    self.map(b.rect),
                    b.style.border_radius * self.scale,
                    clip,
                );
                let (rx, ry) = raster.origin(shape.x, shape.y);
                self.canvas.blit_shadow(
                    &raster.alpha,
                    raster.w,
                    raster.h,
                    rx,
                    ry,
                    sh.color,
                    clip,
                    1.0,
                    self.map(b.rect),
                    b.style.border_radius * self.scale,
                );
                if debug > 0 {
                    let ns = t.elapsed().as_nanos() as u64;
                    let px = (raster.w * raster.h) as u64;
                    shadow::NS.fetch_add(ns, Ordering::Relaxed);
                    shadow::PX.fetch_add(px, Ordering::Relaxed);
                    shadow::STEPS.fetch_add(1, Ordering::Relaxed);
                    if debug >= 2 {
                        eprintln!(
                            "SHADOWSTEP blurred box={:.0}x{:.0} sigma={:.1} px={px} us={:.0}",
                            raster.w as f32, raster.h as f32, blur / 2.0, ns as f64 / 1000.0
                        );
                    }
                }
            }
        }
    }

    /// Paints a shadow over `clip` but outside the opaque plus of a rounded
    /// background: a central vertical strip and the left/right middle bands.
    /// The four corner squares stay in, because the rounded background does
    /// not cover them. The plus uses inward-rounded pixel edges so adjacent
    /// strips never blend a boundary pixel twice.
    fn shadow_outside(&mut self, r: Rect, radius: f32, color: Color, clip: Rect, (box_r, box_radius): (Rect, f32)) {
        let rad = box_radius.min(box_r.w / 2.0).min(box_r.h / 2.0).max(0.0);
        let x0 = (box_r.x + rad).ceil();
        let x1 = (box_r.right() - rad).floor();
        let y0 = (box_r.y + rad).ceil();
        let y1 = (box_r.bottom() - rad).floor();
        let top = Rect::new(clip.x, clip.y, clip.w, (y0 - clip.y).max(0.0));
        let bottom = Rect::new(clip.x, y1, clip.w, (clip.bottom() - y1).max(0.0));
        let left = Rect::new(clip.x, y0, (x0 - clip.x).max(0.0), (y1 - y0).max(0.0));
        let right = Rect::new(x1, y0, (clip.right() - x1).max(0.0), (y1 - y0).max(0.0));
        for part in [top, bottom, left, right] {
            let part = part.intersection(&clip);
            if !part.is_empty() {
                self.canvas.fill_round_rect(r, radius, color, part);
            }
        }
    }

    fn paint_background(&mut self, b: &LayoutBox) {
        // `background-clip: text` is deferred to the text pass, where the
        // background is masked by the glyphs instead of filling the box.
        if b.style.background_clip == BackgroundClip::Text {
            return;
        }
        self.paint_background_geometry(b);
    }

    fn paint_background_geometry(&mut self, b: &LayoutBox) {
        let (clip_rect, radius) = self.background_clip_box(b);
        let clip = self.clip_rect();
        // A masked element's background shows only where the mask image is
        // opaque. Icons (Wikipedia's header buttons, chevrons) are a solid
        // `background-color` under an SVG mask, so the mask is painted as an
        // image of that colour with the mask's alpha, sized and placed by
        // `mask-size`/`mask-position`/`mask-repeat`. Until the mask loads,
        // nothing paints rather than a solid block.
        if let Some(url) = &b.style.mask_image {
            let color = b.style.background_color;
            if color.a == 0 {
                return;
            }
            if let Some(mask) = self.images.get(url) {
                let tinted = tinted_mask(&mask, color);
                self.paint_background_image(
                    &tinted,
                    b.padding_box(),
                    clip_rect,
                    radius,
                    b.style.mask_position,
                    b.style.mask_size,
                    b.style.mask_repeat,
                );
            }
            return;
        }
        // The canvas is cleared to the propagated body background, so painting
        // that same colour again on the body box is pure overdraw (and in a
        // damage region it repeats the backdrop fill underneath opaque content).
        let body_color_propagated = self.propagated_body_bg
            && b.tag == "body"
            && b.style.background_color.a > 0;
        if b.style.background_color.a > 0 && !body_color_propagated {
            // `background_clip_box` is in document coordinates; the canvas
            // draw call needs the scrolled, scaled rect. Without `map` the
            // colour stayed at the document origin and scrolling tore it away
            // from its box (only a full repaint at a non-zero scroll showed it).
            let mapped = self.map(clip_rect);
            let holes = self
                .opaque_holes
                .and_then(|m| m.get(&(b as *const LayoutBox as usize)));
            if let Some(hs) = holes.filter(|hs| !hs.is_empty()) {
                let mut pieces = vec![clip];
                for h in hs {
                    pieces = pieces
                        .into_iter()
                        .flat_map(|p| subtract_piece(p, h))
                        .collect();
                    if pieces.is_empty() {
                        break;
                    }
                }
                for piece in pieces {
                    self.canvas
                        .fill_round_rect(mapped, radius, b.style.background_color, piece);
                }
            } else {
                self.canvas
                    .fill_round_rect(mapped, radius, b.style.background_color, clip);
            }
        }
        // Later layers paint first, so the first layer ends up on top.
        for (i, layer) in b.style.background_layers.iter().enumerate().rev() {
            let area = self.background_area(b, i);
            let position = b.style.background_position_at(i);
            let size = b.style.background_size_at(i);
            if let Some((angle, stops)) = &layer.gradient {
                let dst = self.background_layer_rect(area, size, position);
                let layer_radius = if Self::same_rect(dst, clip_rect) {
                    radius
                } else {
                    0.0
                };
                if let Some(style) = &layer.gradient_style {
                    self.canvas.fill_gradient_style(
                        self.map(dst),
                        style,
                        clip,
                        layer_radius,
                    );
                } else {
                    self.canvas.fill_gradient(
                        self.map(dst),
                        *angle,
                        stops,
                        clip,
                        layer_radius,
                    );
                }
            }
            if let Some(url) = &layer.image {
                if let Some(img) = self.images.get(url) {
                    let repeat = b.style.background_repeat_at(i);
                    self.paint_background_image(
                        &img,
                        area,
                        clip_rect,
                        radius,
                        position,
                        size,
                        repeat,
                    );
                }
            }
        }
    }

    /// The box a background is clipped to, before the scroll clip. The
    /// radius shrinks with the box so a padding-box background does not leak
    /// past the rounded border.
    fn background_clip_box(&self, b: &LayoutBox) -> (Rect, f32) {
        let radius = b.style.border_radius * self.scale;
        let border = b.border.top.max(b.border.right).max(b.border.bottom).max(b.border.left);
        match b.style.background_clip {
            BackgroundClip::PaddingBox => (b.padding_box(), (radius - border).max(0.0)),
            BackgroundClip::ContentBox => {
                let pad = b
                    .padding
                    .top
                    .max(b.padding.right)
                    .max(b.padding.bottom)
                    .max(b.padding.left);
                (b.content, (radius - border - pad).max(0.0))
            }
            _ => (b.rect, radius),
        }
    }

    /// The area `background-position` and percentage sizes resolve against.
    fn background_area(&self, b: &LayoutBox, i: usize) -> Rect {
        match b.style.background_origin_at(i) {
            BackgroundOrigin::BorderBox => b.rect,
            BackgroundOrigin::ContentBox => b.content,
            BackgroundOrigin::PaddingBox => b.padding_box(),
        }
    }

    fn same_rect(a: Rect, b: Rect) -> bool {
        (a.x - b.x).abs() < 0.01
            && (a.y - b.y).abs() < 0.01
            && (a.w - b.w).abs() < 0.01
            && (a.h - b.h).abs() < 0.01
    }

    /// Destination rect for a gradient layer. A gradient has no intrinsic
    /// dimensions, so `auto` is the positioning area; an explicit size still
    /// applies, and one auto axis follows the area.
    fn background_layer_rect(
        &self,
        area: Rect,
        size: BackgroundSize,
        position: (veyra_css::values::Length, veyra_css::values::Length),
    ) -> Rect {
        let (iw, ih) = match size {
            BackgroundSize::Auto | BackgroundSize::Cover | BackgroundSize::Contain => {
                (area.w.max(1.0), area.h.max(1.0))
            }
            BackgroundSize::Explicit(w, h) => {
                let wv = w.resolve(area.w);
                let hv = h.resolve(area.h);
                (wv.unwrap_or(area.w).max(0.0), hv.unwrap_or(area.h).max(0.0))
            }
        };
        let px = position.0.resolve(area.w - iw).unwrap_or(0.0);
        let py = position.1.resolve(area.h - ih).unwrap_or(0.0);
        Rect::new(area.x + px, area.y + py, iw, ih)
    }

    fn paint_background_image(
        &mut self,
        img: &Arc<Image>,
        area: Rect,
        clip_box: Rect,
        radius: f32,
        position: (veyra_css::values::Length, veyra_css::values::Length),
        size: BackgroundSize,
        repeat: BackgroundRepeat,
    ) {
        let avail_w = area.w.max(1.0);
        let avail_h = area.h.max(1.0);
        let (iw0, ih0) = (img.width as f32, img.height as f32);
        if iw0 <= 0.0 || ih0 <= 0.0 {
            return;
        }
        let (mut iw, mut ih) = match size {
            BackgroundSize::Cover => {
                let s = (avail_w / iw0).max(avail_h / ih0);
                (iw0 * s, ih0 * s)
            }
            BackgroundSize::Contain => {
                let s = (avail_w / iw0).min(avail_h / ih0);
                (iw0 * s, ih0 * s)
            }
            BackgroundSize::Explicit(w, h) => {
                let wv = w.resolve(avail_w);
                let hv = h.resolve(avail_h);
                match (wv, hv) {
                    (Some(w), Some(h)) => (w, h),
                    (Some(w), None) => (w, w * ih0 / iw0),
                    (None, Some(h)) => (h * iw0 / ih0, h),
                    (None, None) => (iw0, ih0),
                }
            }
            BackgroundSize::Auto => (iw0, ih0),
        };
        if iw <= 0.0 || ih <= 0.0 {
            return;
        }
        if size == BackgroundSize::Contain {
            iw = iw.min(avail_w);
            ih = ih.min(avail_h);
        }
        let px = position.0.resolve(avail_w - iw).unwrap_or(0.0);
        let py = position.1.resolve(avail_h - ih).unwrap_or(0.0);

        let repeat_x = matches!(
            repeat,
            BackgroundRepeat::Repeat | BackgroundRepeat::RepeatX
        );
        let repeat_y = matches!(
            repeat,
            BackgroundRepeat::Repeat | BackgroundRepeat::RepeatY
        );
        let mapped_clip = self.map(clip_box).intersection(&self.clip_rect());
        if !repeat_x && !repeat_y {
            let dst = self.map(Rect::new(area.x + px, area.y + py, iw, ih));
            let layer_radius = if Self::same_rect(
                Rect::new(area.x + px, area.y + py, iw, ih),
                clip_box,
            ) {
                radius
            } else {
                0.0
            };
            self.canvas
                .draw_image_shared(img, dst, self.clip_rect(), layer_radius, 1.0, true);
            return;
        }
        // A repeated layer's tile lattice starts at the background position
        // and extends in both directions, so a positive position does not
        // leave a strip of the background colour at the left/top edge.
        let start_x = if repeat_x {
            px - iw * (px / iw).ceil()
        } else {
            px
        };
        let start_y = if repeat_y {
            py - ih * (py / ih).ceil()
        } else {
            py
        };
        let mut tiles = 0;
        let mut y = start_y;
        while y < avail_h && tiles < 400 {
            let mut x = start_x;
            while x < avail_w && x + iw > 0.0 && tiles < 400 {
                let dst = self.map(Rect::new(area.x + x, area.y + y, iw, ih));
                self.canvas
                    .draw_image_shared(img, dst, mapped_clip, 0.0, 1.0, true);
                tiles += 1;
                if !repeat_x {
                    break;
                }
                x += iw;
            }
            if !repeat_y {
                break;
            }
            y += ih;
        }
    }

    /// A solid opaque rounded background with a solid opaque rounded border can
    /// be painted in one pass: the border colour replaces the background under
    /// fully covered border pixels instead of painting both. This needs a plain
    /// border-box background with no layers, mask, form-control border, or
    /// opaque descendant holes.
    fn can_combine_border(&self, b: &LayoutBox) -> bool {
        if !b.paint_border || b.tag == "body" {
            return false;
        }
        if b.style.background_clip != BackgroundClip::BorderBox
            || b.style.background_color.a != 255
            || b.style.background_layers.iter().any(|l| l.gradient.is_some() || l.image.is_some())
            || b.style.mask_image.is_some()
        {
            return false;
        }
        let radius = b.style.border_radius * self.scale;
        if radius <= 0.5 {
            return false;
        }
        let widths = [
            b.border.top * self.scale,
            b.border.right * self.scale,
            b.border.bottom * self.scale,
            b.border.left * self.scale,
        ];
        let width = widths.iter().cloned().fold(0.0, f32::max);
        if width <= 0.0 || b.style.border_color[0].a != 255 {
            return false;
        }
        if b.form.is_some() || b.tag == "button" {
            let st = b.style.border_style;
            if st.iter().all(|s| matches!(s, BorderStyle::Inset | BorderStyle::Outset))
                && widths.iter().all(|w| (*w - 2.0 * self.scale).abs() < 0.01)
            {
                return false;
            }
        }
        // Holes must stay inside the padding area, away from the border ring,
        // so the combined pieces cover the full ring geometry.
        let mapped = self.map(b.rect);
        let inner = Rect::new(
            mapped.x + width,
            mapped.y + width,
            mapped.w - 2.0 * width,
            mapped.h - 2.0 * width,
        );
        self.opaque_holes
            .and_then(|m| m.get(&(b as *const LayoutBox as usize)))
            .is_none_or(|hs| {
                hs.iter().all(|h| {
                    h.x >= inner.x - 0.01
                        && h.y >= inner.y - 0.01
                        && h.right() <= inner.right() + 0.01
                        && h.bottom() <= inner.bottom() + 0.01
                })
            })
    }

    fn paint_background_border_combined(&mut self, b: &LayoutBox) {
        let clipped = self.clip_rect();
        let mapped = self.map(b.rect);
        let radius = b.style.border_radius * self.scale;
        let width = b
            .border
            .top
            .max(b.border.right)
            .max(b.border.bottom)
            .max(b.border.left)
            * self.scale;
        let holes = self
            .opaque_holes
            .and_then(|m| m.get(&(b as *const LayoutBox as usize)));
        let outer = mapped.intersection(&clipped);
        if outer.is_empty() {
            return;
        }
        if let Some(hs) = holes.filter(|hs| !hs.is_empty()) {
            let mut pieces = vec![clipped];
            for h in hs {
                pieces = pieces
                    .into_iter()
                    .flat_map(|p| subtract_piece(p, h))
                    .collect();
                if pieces.is_empty() {
                    break;
                }
            }
            for piece in pieces {
                if !mapped.intersection(&piece).is_empty() {
                    self.canvas.fill_round_rect_with_border(
                        mapped,
                        radius,
                        b.style.background_color,
                        width,
                        b.style.border_color[0],
                        piece,
                    );
                }
            }
        } else {
            self.canvas.fill_round_rect_with_border(
                mapped,
                radius,
                b.style.background_color,
                width,
                b.style.border_color[0],
                clipped,
            );
        }
        // Same stroke painted-area bookkeeping as the separate border path.
        self.canvas.track_stroke_area(outer);
    }

    fn paint_borders(&mut self, b: &LayoutBox) {
        if !b.paint_border {
            return;
        }
        let clip = self.clip_rect();
        let rect = self.map(b.rect);
        let widths = [
            b.border.top * self.scale,
            b.border.right * self.scale,
            b.border.bottom * self.scale,
            b.border.left * self.scale,
        ];
        if widths.iter().all(|w| *w <= 0.0) {
            return;
        }
        // A form control's default 2px inset/outset border is drawn the way
        // Chromium's native controls draw it: a 1px #767676 outline with
        // slightly rounded corners, the background showing in the rest.
        if b.form.is_some() || b.tag == "button" {
            let st = b.style.border_style;
            if st.iter().all(|s| matches!(s, BorderStyle::Inset | BorderStyle::Outset))
                && widths.iter().all(|w| (*w - 2.0 * self.scale).abs() < 0.01)
            {
                self.canvas.stroke_round_rect(
                    rect,
                    2.0 * self.scale,
                    self.scale,
                    Color::rgb(118, 118, 118),
                    clip,
                );
                return;
            }
        }
        let radius = b.style.border_radius * self.scale;
        if radius > 0.5 {
            let max = widths.iter().cloned().fold(0.0, f32::max);
            self.canvas
                .stroke_round_rect(rect, radius, max, b.style.border_color[0], clip);
            return;
        }
        for side in 0..4 {
            let width = widths[side];
            let style = b.style.border_style[side];
            if width <= 0.0 || matches!(style, BorderStyle::None | BorderStyle::Hidden) {
                continue;
            }
            let color = b.style.border_color[side];
            let r = match side {
                0 => Rect::new(rect.x, rect.y, rect.w, width),
                1 => Rect::new(rect.right() - width, rect.y, width, rect.h),
                2 => Rect::new(rect.x, rect.bottom() - width, rect.w, width),
                _ => Rect::new(rect.x, rect.y, width, rect.h),
            };
            match style {
                BorderStyle::Dashed => {
                    let along_x = side == 0 || side == 2;
                    let dash = (width * 3.0).max(4.0);
                    let gap = (width * 2.0).max(4.0);
                    let total = if along_x { r.w } else { r.h };
                    let mut t = 0.0;
                    while t < total {
                        let len = dash.min(total - t);
                        let d = if along_x {
                            Rect::new(r.x + t, r.y, len, r.h)
                        } else {
                            Rect::new(r.x, r.y + t, r.w, len)
                        };
                        self.canvas.fill_rect(d, color, clip);
                        t += dash + gap;
                    }
                }
                BorderStyle::Dotted => {
                    let along_x = side == 0 || side == 2;
                    let step = (width * 2.0).max(3.0);
                    let total = if along_x { r.w } else { r.h };
                    let mut t = 0.0;
                    while t < total {
                        let (cx, cy) = if along_x {
                            (r.x + t + width / 2.0, r.y + r.h / 2.0)
                        } else {
                            (r.x + r.w / 2.0, r.y + t + width / 2.0)
                        };
                        self.canvas.fill_circle(cx, cy, width / 2.0, color, clip);
                        t += step;
                    }
                }
                BorderStyle::Double => {
                    let w = (width / 3.0).max(1.0);
                    let inner = match side {
                        0 => Rect::new(r.x, r.bottom() - w, r.w, w),
                        1 => Rect::new(r.x, r.y, w, r.h),
                        2 => Rect::new(r.x, r.y, r.w, w),
                        _ => Rect::new(r.right() - w, r.y, w, r.h),
                    };
                    self.canvas.fill_rect(r, color, clip);
                    self.canvas.fill_rect(inner, color, clip);
                }
                BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge => {
                    let light = color.mix(Color::WHITE, 0.35);
                    let dark = color.mix(Color::BLACK, 0.35);
                    let (a, b2) = if matches!(style, BorderStyle::Inset | BorderStyle::Groove) {
                        (dark, light)
                    } else {
                        (light, dark)
                    };
                    let half = if matches!(style, BorderStyle::Double | BorderStyle::Groove | BorderStyle::Ridge) {
                        width / 2.0
                    } else {
                        width
                    };
                    self.canvas.fill_rect(r, color, clip);
                    let inner = match side {
                        0 => Rect::new(r.x, r.y, r.w, half),
                        1 => Rect::new(r.right() - half, r.y, half, r.h),
                        2 => Rect::new(r.x, r.bottom() - half, r.w, half),
                        _ => Rect::new(r.x, r.y, half, r.h),
                    };
                    self.canvas.fill_rect(inner, a, clip);
                    if half < width {
                        let other = match side {
                            0 => Rect::new(r.x, r.y + half, r.w, width - half),
                            1 => Rect::new(r.right() - width, r.y, width - half, r.h),
                            2 => Rect::new(r.x, r.bottom() - width, r.w, width - half),
                            _ => Rect::new(r.x, r.y, width - half, r.h),
                        };
                        self.canvas.fill_rect(other, b2, clip);
                    }
                }
                _ => self.canvas.fill_rect(r, color, clip),
            }
        }
    }

    fn paint_collapsed_edges(&mut self, b: &LayoutBox) {
        let clip = self.clip_rect();
        for e in &b.collapsed_edges {
            let r = self.map(e.rect);
            if r.w <= 0.0 || r.h <= 0.0 {
                continue;
            }
            match e.style {
                BorderStyle::None | BorderStyle::Hidden => {}
                BorderStyle::Dashed => {
                    let along_x = e.horizontal;
                    let total = if along_x { r.w } else { r.h };
                    let dash = (e.width * 3.0 * self.scale).max(4.0);
                    let gap = (e.width * 2.0 * self.scale).max(4.0);
                    let mut t = 0.0;
                    while t < total {
                        let len = dash.min(total - t);
                        let d = if along_x {
                            Rect::new(r.x + t, r.y, len, r.h)
                        } else {
                            Rect::new(r.x, r.y + t, r.w, len)
                        };
                        self.canvas.fill_rect(d, e.color, clip);
                        t += dash + gap;
                    }
                }
                BorderStyle::Dotted => {
                    let along_x = e.horizontal;
                    let total = if along_x { r.w } else { r.h };
                    let step = (e.width * 2.0 * self.scale).max(3.0);
                    let mut t = 0.0;
                    while t < total {
                        let (cx, cy) = if along_x {
                            (r.x + t + r.w.min(step) / 2.0, r.y + r.h / 2.0)
                        } else {
                            (r.x + r.w / 2.0, r.y + t + step / 2.0)
                        };
                        let radius = if along_x { r.h / 2.0 } else { r.w / 2.0 };
                        self.canvas.fill_circle(cx, cy, radius, e.color, clip);
                        t += step;
                    }
                }
                BorderStyle::Double => {
                    let t = (r.h / 3.0).max(1.0 / self.scale);
                    if e.horizontal {
                        self.canvas
                            .fill_rect(Rect::new(r.x, r.y, r.w, t), e.color, clip);
                        self.canvas.fill_rect(
                            Rect::new(r.x, r.bottom() - t, r.w, t),
                            e.color,
                            clip,
                        );
                    } else {
                        self.canvas
                            .fill_rect(Rect::new(r.x, r.y, t, r.h), e.color, clip);
                        self.canvas.fill_rect(
                            Rect::new(r.right() - t, r.y, t, r.h),
                            e.color,
                            clip,
                        );
                    }
                }
                _ => self.canvas.fill_rect(r, e.color, clip),
            }
        }
    }

    /// Paint a box's background through its own text (CSS `background-clip:
    /// text`), which is how gradient headline text is usually built.
    fn paint_clipped_text(&mut self, b: &LayoutBox, frags: &[&TextFragment]) {
        if frags.is_empty() {
            return;
        }
        let clip = self.clip_rect();
        let mapped = self.map(b.rect);
        let area = mapped.intersection(&clip);
        if area.w < 1.0 || area.h < 1.0 {
            return;
        }
        let pw = area.w.ceil() as usize;
        let ph = area.h.ceil() as usize;
        if pw == 0 || ph == 0 || pw.saturating_mul(ph) > 20_000_000 {
            return;
        }
        let local = Rect::new(0.0, 0.0, pw as f32, ph as f32);
        let saved_canvas = std::mem::replace(&mut self.canvas, Canvas::transparent(pw, ph));
        let saved_clip = std::mem::replace(&mut self.clip, vec![local]);
        let saved_offset = self.offset;
        let saved_scroll = self.scroll;
        self.offset = Point::new(
            self.offset.x - self.scroll.x - area.x / self.scale,
            self.offset.y - self.scroll.y - area.y / self.scale,
        );
        self.scroll = Point::ZERO;

        // 1. The box's background, in the same local space as the mask.
        self.paint_background_geometry(b);
        let bg = std::mem::replace(&mut self.canvas, saved_canvas);

        // 2. Glyph mask, drawn white so only its coverage matters.
        let page_canvas = std::mem::replace(&mut self.canvas, Canvas::transparent(pw, ph));
        for t in frags {
            let mut white = (*t).clone();
            white.color = Color::WHITE;
            white.decoration_color = None;
            self.paint_text(&white);
        }
        let mask = std::mem::replace(&mut self.canvas, page_canvas);
        self.offset = saved_offset;
        self.scroll = saved_scroll;
        self.clip = saved_clip;

        // 3. Composite: background colour where the glyphs are.
        let ox = area.x.floor() as i32;
        let oy = area.y.floor() as i32;
        if self.canvas.is_recording() {
            // Masking needs both pixel buffers, so it stays on the CPU; the
            // result joins the recording as one layer of pixels.
            let mut island = Canvas::transparent(pw, ph);
            for y in 0..ph {
                for x in 0..pw {
                    let m = mask.get(x, y);
                    let c = bg.get(x, y);
                    if m.a == 0 || c.a == 0 {
                        continue;
                    }
                    let alpha = ((c.a as u32 * m.a as u32) / 255) as u8;
                    island.blend(x as i32, y as i32, Color::rgba(c.r, c.g, c.b, alpha), 1.0);
                }
            }
            let dst = Rect::new(ox as f32, oy as f32, pw as f32, ph as f32);
            let bounds = self.canvas.bounds();
            self.canvas.composite(&island, dst, 1.0, bounds);
            return;
        }
        for y in 0..ph {
            for x in 0..pw {
                let m = mask.get(x, y);
                if m.a == 0 {
                    continue;
                }
                let c = bg.get(x, y);
                if c.a == 0 {
                    continue;
                }
                let alpha = ((c.a as u32 * m.a as u32) / 255) as u8;
                self.canvas.blend(
                    ox + x as i32,
                    oy + y as i32,
                    Color::rgba(c.r, c.g, c.b, alpha),
                    1.0,
                );
            }
        }
    }

    /// Fills a device-space triangle with one fractional rectangle per pixel
    /// row. Each row uses the horizontal span at its vertical midpoint, so the
    /// edges are antialiased by `fill_rect`'s coverage and the operation stays
    /// a recorded `Rect` (shared by software, GPU and display lists).
    fn fill_triangle(&mut self, p: [(f32, f32); 3], color: Color, clip: Rect) {
        let min_y = p[0].1.min(p[1].1).min(p[2].1);
        let max_y = p[0].1.max(p[1].1).max(p[2].1);
        let y0 = min_y.floor() as i32;
        let y1 = max_y.ceil() as i32;
        for y in y0..y1 {
            let top = (y as f32).max(min_y);
            let bottom = ((y + 1) as f32).min(max_y);
            if bottom <= top {
                continue;
            }
            let cy = (top + bottom) * 0.5;
            let mut xs = [0.0f32; 2];
            let mut n = 0;
            for i in 0..3 {
                let a = p[i];
                let b = p[(i + 1) % 3];
                if (a.1 <= cy) != (b.1 <= cy) {
                    let t = (cy - a.1) / (b.1 - a.1);
                    if n < 2 {
                        xs[n] = a.0 + t * (b.0 - a.0);
                        n += 1;
                    }
                }
            }
            if n < 2 {
                continue;
            }
            let lo = xs[0].min(xs[1]);
            let hi = xs[0].max(xs[1]);
            if hi - lo > 1e-4 {
                self.canvas.fill_rect(Rect::new(lo, top, hi - lo, bottom - top), color, clip);
            }
        }
    }

    fn paint_text(&mut self, t: &TextFragment) {
        let clip = self.clip_rect();
        let x = (t.rect.x + self.offset.x - self.scroll.x) * self.scale;
        let baseline = (t.baseline + self.offset.y - self.scroll.y) * self.scale;
        if let Some(shape) = t.marker_shape {
            let s = t.font.size * 0.66 * self.scale;
            if s <= 0.0 {
                return;
            }
            let alpha = (t.color.a as f32 * t.opacity * self.opacity_scale).clamp(0.0, 255.0);
            if alpha < 0.5 {
                return;
            }
            let color = Color::rgba(t.color.r, t.color.g, t.color.b, alpha.round() as u8);
            let top = baseline - s;
            let points = match shape {
                // Blink's canonical disclosure paths in the 0.66em symbol box:
                // right arrow (closed) and down arrow (open).
                MarkerShape::DisclosureClosed => {
                    [(x, top), (x + 0.86 * s, top + 0.5 * s), (x, top + s)]
                }
                MarkerShape::DisclosureOpen => [
                    (x, top + 0.07 * s),
                    (x + 0.5 * s, top + 0.93 * s),
                    (x + s, top + 0.07 * s),
                ],
            };
            self.fill_triangle(points, color, clip);
            return;
        }
        // Text off the canvas costs a glyph lookup, a kern pair and a clip test
        // per character, which is most of paint time on a long document: skip
        // a fragment whose box cannot reach the clip before touching glyphs.
        let size = t.font.size * self.scale;
        let ink = Rect::new(
            x - 2.0,
            baseline - size * 1.4,
            (t.rect.w * self.scale).max(0.0) + size * 0.5 + 4.0,
            size * 1.9,
        );
        if !ink.intersects(&clip) {
            return;
        }
        let mut spec = t.font.clone();
        spec.size *= self.scale;
        spec.letter_spacing *= self.scale;
        if spec.size < 1.0 {
            return;
        }
        let mut pen = x;
        // Runs of one direction are drawn in visual order; a right-to-left run
        // starts at its right edge and walks leftwards, so a combining mark
        // still lands on the letter it belongs to.
        let base = if t.rtl { 1 } else { 0 };
        for (run_rtl, run) in direction_runs(&t.text, base) {
            let run_w = self.fonts.measure(run, &spec);
            self.draw_run(run, pen, run_w, baseline, &spec, t.color, t.opacity * self.opacity_scale, clip, run_rtl);
            pen += run_w;
        }
        let width = ((pen - x) / self.scale).max(t.rect.w);
        let color = t.decoration_color.unwrap_or(t.color);
        let thickness = (spec.size / 14.0).max(1.0);
        let lead = t.deco_lead * self.scale;
        let mut line = |offset: f32| {
            let y = (baseline + offset).round();
            self.canvas.fill_rect(
                Rect::new(x - lead, y, width * self.scale + lead, thickness),
                color,
                clip,
            );
        };
        if t.decoration == TextDecoration::Underline {
            line(spec.size * 0.14);
        }
        if t.decoration == TextDecoration::Overline {
            line(-spec.size * 0.8);
        }
        if t.decoration == TextDecoration::LineThrough {
            line(-spec.size * 0.3);
        }
    }

    /// Draws one directional run of glyphs inside `[left, left + width]`.
    #[allow(clippy::too_many_arguments)]
    fn draw_run(
        &mut self,
        text: &str,
        left: f32,
        width: f32,
        baseline: f32,
        spec: &veyra_layout::FontSpec,
        color: Color,
        opacity: f32,
        clip: Rect,
        rtl: bool,
    ) {
        let _ = width;
        // HarfBuzz shapes the run (kerning, ligatures, complex scripts,
        // variable axes) and returns glyphs in visual order, left to right,
        // for both directions; FreeType hints their base advances.
        let mut pen = left;
        for sg in self.fonts.shape_run(text, spec, rtl) {
            let g = self.fonts.glyph_by_id(spec, sg.face, sg.glyph_id);
            let gx = (pen + sg.x_offset + g.xmin as f32).round() as i32;
            let gy = (baseline - sg.y_offset - g.ymin as f32 - g.height as f32).round() as i32;
            self.canvas.draw_glyph(&g, gx, gy, color, clip, opacity);
            pen += sg.x_advance;
        }
    }

    fn paint_form(&mut self, b: &LayoutBox, form: &FormInfo) {
        let clip = self.clip_rect();
        let content = self.map(b.content);
        let spec = {
            let mut f = veyra_layout::FontSpec {
                family: b.style.font_family.clone(),
                size: b.style.font_size * self.scale,
                weight: b.style.font_weight,
                italic: b.style.font_style == veyra_css::style::FontStyle::Italic,
                letter_spacing: b.style.letter_spacing * self.scale,
            };
            if f.size < 1.0 {
                f.size = 13.0 * self.scale;
            }
            f
        };
        match form.kind {
            FormControlKind::Checkbox => {
                let size = 13.0 * self.scale;
                let x = content.x + 1.0;
                let y = content.y + (content.h - size) / 2.0;
                let r = Rect::new(x, y, size, size);
                let border = if b.style.border_color[0].a > 0 {
                    b.style.border_color[0]
                } else {
                    Color::rgb(118, 118, 118)
                };
                self.canvas.fill_rect(r, Color::WHITE, clip);
                self.canvas.stroke_round_rect(r, 2.0 * self.scale, 1.0 * self.scale, border, clip);
                if form.checked {
                    let pen = 2.0 * self.scale;
                    self.canvas.draw_line(
                        x + pen,
                        y + size * 0.55,
                        x + size * 0.42,
                        y + size * 0.8,
                        pen,
                        Color::rgb(0, 90, 200),
                        clip,
                    );
                    self.canvas.draw_line(
                        x + size * 0.42,
                        y + size * 0.8,
                        x + size - pen,
                        y + size * 0.22,
                        pen,
                        Color::rgb(0, 90, 200),
                        clip,
                    );
                }
            }
            FormControlKind::Radio => {
                let size = 13.0 * self.scale;
                let cx = content.x + size / 2.0 + 1.0;
                let cy = content.y + content.h / 2.0;
                let border = if b.style.border_color[0].a > 0 {
                    b.style.border_color[0]
                } else {
                    Color::rgb(118, 118, 118)
                };
                self.canvas.fill_circle(cx, cy, size / 2.0, Color::WHITE, clip);
                self.canvas.stroke_round_rect(
                    Rect::new(cx - size / 2.0, cy - size / 2.0, size, size),
                    size / 2.0,
                    1.0 * self.scale,
                    border,
                    clip,
                );
                if form.checked {
                    self.canvas.fill_circle(cx, cy, size * 0.24, Color::rgb(0, 90, 200), clip);
                }
            }
            FormControlKind::Range => {
                let track_h = (4.0 * self.scale).max(2.0);
                let cy = content.y + content.h / 2.0;
                let track = Rect::new(content.x + 4.0, cy - track_h / 2.0, (content.w - 8.0).max(1.0), track_h);
                self.canvas.fill_round_rect(track, track_h / 2.0, Color::rgb(200, 200, 200), clip);
                let thumb_x = content.x + content.w * 0.5;
                self.canvas
                    .fill_circle(thumb_x, cy, (7.0 * self.scale).max(4.0), Color::rgb(0, 120, 215), clip);
            }
            FormControlKind::File => {
                // A "Choose File" button followed by the chosen file's name.
                let label = "Choose File";
                let (asc, _) = self.fonts.ascent_descent(&spec);
                let bw = self.fonts.measure(label, &spec) + 16.0 * self.scale;
                let bh = content.h.min(21.0 * self.scale);
                let by = content.y + (content.h - bh) / 2.0;
                let button = Rect::new(content.x, by, bw, bh);
                self.canvas.fill_round_rect(button, 2.0 * self.scale, Color::rgb(239, 239, 239), clip);
                self.canvas.stroke_round_rect(button, 2.0 * self.scale, self.scale, Color::rgb(118, 118, 118), clip);
                let baseline = by + (bh - spec.size) / 2.0 + asc;
                self.draw_text(label, content.x + 8.0 * self.scale, baseline, &spec, b.style.color, 1.0, clip);
                let tx = content.x + bw + 4.0 * self.scale;
                self.draw_text(&form.value, tx, baseline, &spec, b.style.color, 1.0, clip);
            }
            FormControlKind::Color => {
                // The chosen colour as a swatch with a thin grey frame.
                let color = veyra_css::values::parse_color_value(form.value.trim(), Color::rgb(0, 0, 0))
                    .unwrap_or(Color::rgb(0, 0, 0));
                let inset = 2.0 * self.scale;
                let sw = Rect::new(content.x + inset, content.y + inset, (content.w - 2.0 * inset).max(0.0), (content.h - 2.0 * inset).max(0.0));
                self.canvas.fill_rect(sw, Color::rgb(119, 119, 119), clip);
                let inner = Rect::new(sw.x + self.scale, sw.y + self.scale, (sw.w - 2.0 * self.scale).max(0.0), (sw.h - 2.0 * self.scale).max(0.0));
                self.canvas.fill_rect(inner, color, clip);
            }
            FormControlKind::Listbox => {
                // Every visible option on its own row; selected ones carry
                // Chromium's unfocused selection grey.
                let (asc, desc) = self.fonts.ascent_descent(&spec);
                let row_h = ((b.style.font_size * 1.2).round() + 1.0) * self.scale;
                for (i, opt) in form.options.iter().enumerate().take(form.size.max(1) as usize) {
                    let y = content.y + i as f32 * row_h;
                    if form.selected.get(i).copied().unwrap_or(false) {
                        self.canvas.fill_rect(Rect::new(content.x, y, content.w, row_h), Color::rgb(206, 206, 206), clip);
                    }
                    let baseline = y + (row_h - (asc + desc)) / 2.0 + asc;
                    self.draw_text(opt, content.x + 2.0 * self.scale, baseline, &spec, b.style.color, 1.0, clip);
                }
            }
            FormControlKind::Button | FormControlKind::Submit => {
                let text = if form.value.is_empty() {
                    if form.kind == FormControlKind::Submit {
                        "Submit".to_string()
                    } else {
                        "Button".to_string()
                    }
                } else {
                    form.value.clone()
                };
                let (asc, _) = self.fonts.ascent_descent(&spec);
                let w = self.fonts.measure(&text, &spec);
                let x = content.x + (content.w - w).max(0.0) / 2.0;
                let baseline = content.y + (content.h - spec.size) / 2.0 + asc;
                self.draw_text(&text, x, baseline, &spec, b.style.color, 1.0, clip);
            }
            FormControlKind::Other => {}
            _ => {
                let mut text = form.value.clone();
                let is_placeholder = text.is_empty();
                if is_placeholder {
                    text = form.placeholder.clone();
                }
                if form.kind == FormControlKind::PasswordInput && !text.is_empty() {
                    text = "•".repeat(text.chars().count());
                }
                // The focused field draws its own caret and selection.
                let caret = match (self.caret, b.node) {
                    (Some((n, c, a)), Some(bn)) if n == bn => {
                        let (c, a) = if is_placeholder { (0, 0) } else { (c, a) };
                        Some((c, a))
                    }
                    _ => None,
                };
                if let Some((c, a)) = caret {
                    if form.kind != FormControlKind::Select {
                        self.paint_field_with_caret(b, &spec, content, clip, &text, is_placeholder, c, a, form.kind == FormControlKind::Textarea);
                        return;
                    }
                }
                if text.is_empty() {
                    return;
                }
                let color = if is_placeholder {
                    Color::rgba(117, 117, 117, 220)
                } else {
                    b.style.color
                };
                let (asc, desc) = self.fonts.ascent_descent(&spec);
                let line_h = asc + desc;
                let pad = 2.0 * self.scale;
                let wrap = form.kind == FormControlKind::Textarea;
                let max_w = (content.w - pad * 2.0).max(1.0);
                let y = content.y + pad;
                let baseline = y + asc;
                if wrap {
                    let mut line = String::new();
                    let mut line_w = 0.0;
                    let mut lines: Vec<(String, f32)> = Vec::new();
                    for ch in text.chars() {
                        if ch == '\n' {
                            lines.push((line.clone(), line_w));
                            line.clear();
                            line_w = 0.0;
                            continue;
                        }
                        let cw = self.fonts.measure(&ch.to_string(), &spec);
                        if line_w + cw > max_w && !line.is_empty() {
                            lines.push((line.clone(), line_w));
                            line.clear();
                            line_w = 0.0;
                        }
                        line.push(ch);
                        line_w += cw;
                    }
                    if !line.is_empty() {
                        lines.push((line, line_w));
                    }
                    for (i, (l, _)) in lines.iter().enumerate() {
                        let bl = baseline + i as f32 * line_h;
                        if bl > content.bottom() {
                            break;
                        }
                        self.draw_text(l, content.x + pad, bl, &spec, color, 1.0, clip);
                    }
                } else {
                    let max_chars = text.chars().count();
                    let mut shown = text.clone();
                    while self.fonts.measure(&shown, &spec) > max_w && shown.chars().count() > 1 {
                        let keep = shown.chars().count().saturating_sub(1);
                        shown = shown.chars().take(keep).collect();
                    }
                    let _ = max_chars;
                    self.draw_text(&shown, content.x + pad, baseline, &spec, color, 1.0, clip);
                }
                if matches!(form.kind, FormControlKind::Date | FormControlKind::Time) {
                    // The picker indicator at the right edge: a calendar or
                    // a clock, in the text colour.
                    let s = self.scale;
                    let ic = b.style.color;
                    let cx = content.right() - 9.0 * s;
                    let cy = content.y + content.h / 2.0;
                    if form.kind == FormControlKind::Date {
                        let r = Rect::new(cx - 6.0 * s, cy - 6.0 * s, 12.0 * s, 12.0 * s);
                        self.canvas.stroke_round_rect(r, 1.0 * s, 1.5 * s, ic, clip);
                        self.canvas.fill_rect(Rect::new(r.x, r.y, r.w, 3.0 * s), ic, clip);
                    } else {
                        self.canvas.draw_line(cx, cy, cx, cy - 4.0 * s, 1.5 * s, ic, clip);
                        self.canvas.draw_line(cx, cy, cx + 3.0 * s, cy, 1.5 * s, ic, clip);
                        let r = Rect::new(cx - 6.0 * s, cy - 6.0 * s, 12.0 * s, 12.0 * s);
                        self.canvas.stroke_round_rect(r, 6.0 * s, 1.5 * s, ic, clip);
                    }
                }
                if form.kind == FormControlKind::Select && !b.style.appearance_none {
                    let cx = content.right() - 8.0 * self.scale;
                    let cy = content.y + content.h / 2.0;
                    let s = 3.0 * self.scale;
                    let c = Color::rgba(90, 90, 90, 255);
                    self.canvas.draw_line(cx - s, cy - s * 0.4, cx, cy + s * 0.6, 1.0 * self.scale, c, clip);
                    self.canvas.draw_line(cx, cy + s * 0.6, cx + s, cy - s * 0.4, 1.0 * self.scale, c, clip);
                }
            }
        }
    }

    /// Draws a focused text field's contents with its selection highlight
    /// and caret, scrolling a single-line field horizontally so the caret
    /// stays in view.
    #[allow(clippy::too_many_arguments)]
    fn paint_field_with_caret(
        &mut self,
        b: &LayoutBox,
        spec: &veyra_layout::FontSpec,
        content: Rect,
        clip: Rect,
        text: &str,
        is_placeholder: bool,
        caret: usize,
        anchor: usize,
        multiline: bool,
    ) {
        let (asc, desc) = self.fonts.ascent_descent(spec);
        let line_h = asc + desc;
        let pad = 2.0 * self.scale;
        let inner = Rect::new(content.x + pad, content.y, (content.w - pad * 2.0).max(1.0), content.h);
        let field_clip = clip.intersection(&Rect::new(content.x, content.y, content.w, content.h));
        let color = if is_placeholder { Color::rgba(117, 117, 117, 220) } else { b.style.color };
        let chars: Vec<char> = text.chars().collect();
        let width_of = |fonts: &FontSystem, s: &[char]| fonts.measure(&s.iter().collect::<String>(), spec);
        // Lay the text out as (line start index, line end index) pairs.
        let mut lines: Vec<(usize, usize)> = Vec::new();
        if multiline {
            let mut start = 0usize;
            let mut w = 0.0f32;
            for (i, ch) in chars.iter().enumerate() {
                if *ch == '\n' {
                    lines.push((start, i));
                    start = i + 1;
                    w = 0.0;
                    continue;
                }
                let cw = self.fonts.measure(&ch.to_string(), spec);
                if w + cw > inner.w && i > start {
                    lines.push((start, i));
                    start = i;
                    w = 0.0;
                }
                w += cw;
            }
            lines.push((start, chars.len()));
        } else {
            lines.push((0, chars.len()));
        }
        let (sel_a, sel_b) = (caret.min(anchor), caret.max(anchor));
        let top = if multiline { content.y + pad } else { content.y + ((content.h - line_h) / 2.0).max(0.0) };
        // Horizontal scroll for a single line: keep the caret inside.
        let scroll_x = if multiline {
            0.0
        } else {
            let caret_x = width_of(self.fonts, &chars[..caret.min(chars.len())]);
            (caret_x - inner.w + 2.0 * self.scale).max(0.0)
        };
        let selection = Color::rgba(51, 144, 255, 90);
        for (li, (start, end)) in lines.iter().enumerate() {
            let y = top + li as f32 * line_h;
            if y > content.bottom() {
                break;
            }
            let x0 = inner.x - scroll_x;
            if !is_placeholder && sel_a < sel_b && sel_b > *start && sel_a < (*end).max(*start + 1) {
                let a = sel_a.max(*start);
                let bnd = sel_b.min(*end);
                let xa = x0 + width_of(self.fonts, &chars[*start..a]);
                let xb = x0 + width_of(self.fonts, &chars[*start..bnd]);
                self.canvas.fill_rect(Rect::new(xa, y, (xb - xa).max(2.0 * self.scale), line_h), selection, field_clip);
            }
            let line: String = chars[*start..*end].iter().collect();
            if !line.is_empty() {
                self.draw_text(&line, x0, y + asc, spec, color, 1.0, field_clip);
            }
            let on_line = caret >= *start && (caret < *end || (caret == *end && (li + 1 == lines.len() || chars.get(*end) == Some(&'\n'))));
            if on_line && (sel_a == sel_b || is_placeholder) {
                let cx = (x0 + width_of(self.fonts, &chars[*start..caret.min(*end)])).round();
                self.canvas.fill_rect(Rect::new(cx, y, (1.0 * self.scale).max(1.0), line_h), b.style.color, field_clip);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        text: &str,
        x: f32,
        baseline: f32,
        spec: &veyra_layout::FontSpec,
        color: Color,
        opacity: f32,
        clip: Rect,
    ) {
        let mut pen = x;
        for sg in self.fonts.shape_run(text, spec, false) {
            let g = self.fonts.glyph_by_id(spec, sg.face, sg.glyph_id);
            let gx = (pen + sg.x_offset + g.xmin as f32).round() as i32;
            let gy = (baseline - sg.y_offset - g.ymin as f32 - g.height as f32).round() as i32;
            self.canvas.draw_glyph(&g, gx, gy, color, clip, opacity);
            pen += sg.x_advance;
        }
    }

    fn paint_layer(&mut self, b: &LayoutBox) {
        let bounds = self.subtree_bounds(b);
        let blur_pad = b
            .style
            .box_shadows
            .iter()
            .map(|s| s.blur + s.spread.abs())
            .fold(0.0, f32::max);
        let pad = 4.0 + blur_pad;
        let bounds = Rect::new(bounds.x - pad, bounds.y - pad, bounds.w + pad * 2.0, bounds.h + pad * 2.0);
        let pw = ((bounds.w * self.scale).ceil() as usize).saturating_add(2);
        let ph = ((bounds.h * self.scale).ceil() as usize).saturating_add(2);
        if pw < 2 || ph < 2 || pw.saturating_mul(ph) > 40_000_000 {
            return;
        }

        let layer_canvas = self.canvas.new_layer(pw, ph);
        let saved_canvas = std::mem::replace(&mut self.canvas, layer_canvas);
        let saved_offset = self.offset;
        let saved_scroll = self.scroll;
        let saved_clip =
            std::mem::replace(&mut self.clip, vec![Rect::new(0.0, 0.0, pw as f32, ph as f32)]);
        self.offset = Point::new(-bounds.x, -bounds.y);
        self.scroll = Point::ZERO;
        self.layer_budget = self.layer_budget.saturating_sub(1);
        self.paint_box(b, true);
        self.layer_budget += 1;
        self.offset = saved_offset;
        self.scroll = saved_scroll;
        self.clip = saved_clip;
        let layer = std::mem::replace(&mut self.canvas, saved_canvas);

        let opacity = b.style.opacity.clamp(0.0, 1.0);
        match b.style.transform.map(|t| t.resolve(b.rect.w, b.rect.h)) {
            Some(t) if !t.is_identity() => {
                let ox = b.rect.x
                    + b.style
                        .transform_origin
                        .0
                        .resolve(b.rect.w)
                        .unwrap_or(b.rect.w / 2.0);
                let oy = b.rect.y
                    + b.style
                        .transform_origin
                        .1
                        .resolve(b.rect.h)
                        .unwrap_or(b.rect.h / 2.0);
                let tt = Transform2D::translate(ox, oy)
                    .multiply(&t)
                    .multiply(&Transform2D::translate(-ox, -oy));
                self.composite_transformed(&layer, bounds, &tt, opacity);
            }
            _ => {
                let dst = self.map(bounds);
                let clip = self.clip_rect();
                self.canvas.composite(&layer, dst, opacity, clip);
            }
        }
    }

    fn subtree_bounds(&self, b: &LayoutBox) -> Rect {
        // The subtree's nodes are collected once: testing each of the page's
        // text fragments with its own subtree walk was quadratic, and mdBook's
        // transformed sidebar (hundreds of links) cost ~100 ms per scroll frame.
        let mut out = b.rect;
        let mut nodes: HashSet<NodeId> = HashSet::new();
        let mut stack = vec![b];
        while let Some(cur) = stack.pop() {
            out = union(out, cur.rect);
            if let Some(n) = cur.node {
                nodes.insert(n);
            }
            for c in &cur.children {
                stack.push(c);
            }
        }
        for t in self.all_texts {
            if t.owner.is_some_and(|o| nodes.contains(&o)) {
                out = union(out, t.rect);
            }
        }
        out
    }

    fn composite_transformed(&mut self, layer: &Canvas, bounds: Rect, t: &Transform2D, opacity: f32) {
        let inv = match t.inverse() {
            Some(i) => i,
            None => return,
        };
        let clip = self.clip_rect();
        let scale = self.scale;
        let corners = [
            (bounds.x, bounds.y),
            (bounds.right(), bounds.y),
            (bounds.x, bounds.bottom()),
            (bounds.right(), bounds.bottom()),
        ];
        let (mut min_x, mut min_y) = (f32::MAX, f32::MAX);
        let (mut max_x, mut max_y) = (f32::MIN, f32::MIN);
        for (x, y) in corners {
            let (tx, ty) = t.apply(x, y);
            let dx = (tx + self.offset.x - self.scroll.x) * scale;
            let dy = (ty + self.offset.y - self.scroll.y) * scale;
            min_x = min_x.min(dx);
            min_y = min_y.min(dy);
            max_x = max_x.max(dx);
            max_y = max_y.max(dy);
        }
        let area = Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
            .intersection(&clip)
            .intersection(&self.canvas.bounds());
        if area.is_empty() {
            return;
        }
        if self.canvas.is_recording() {
            // The per-pixel mapping below is affine, so it is recorded as
            // coefficients: evaluate it at three points.
            let (ox, oy, sx, sy, bx, by) = (self.offset.x, self.offset.y, self.scroll.x, self.scroll.y, bounds.x, bounds.y);
            let to_layer = |px: f32, py: f32| {
                let (qx, qy) = inv.apply(px / scale - ox + sx, py / scale - oy + sy);
                ((qx - bx) * scale, (qy - by) * scale)
            };
            let (u0, v0) = to_layer(0.0, 0.0);
            let (u1, v1) = to_layer(1.0, 0.0);
            let (u2, v2) = to_layer(0.0, 1.0);
            let map = [u1 - u0, u2 - u0, u0, v1 - v0, v2 - v0, v0];
            self.canvas.record_transformed_layer(layer, map, area, opacity);
            return;
        }
        for y in (area.y.floor() as i32)..(area.bottom().ceil() as i32) {
            for x in (area.x.floor() as i32)..(area.right().ceil() as i32) {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                if px < area.x || px > area.right() || py < area.y || py > area.bottom() {
                    continue;
                }
                let page_x = px / scale - self.offset.x + self.scroll.x;
                let page_y = py / scale - self.offset.y + self.scroll.y;
                let (qx, qy) = inv.apply(page_x, page_y);
                let u = (qx - bounds.x) * scale;
                let v = (qy - bounds.y) * scale;
                if u < 0.0 || v < 0.0 || u >= layer.width as f32 || v >= layer.height as f32 {
                    continue;
                }
                let c = layer.get(u as usize, v as usize);
                if c.a > 0 {
                    self.canvas.blend(x, y, c, opacity);
                }
            }
        }
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = a.right().max(b.right());
    let bottom = a.bottom().max(b.bottom());
    Rect::new(x, y, right - x, bottom - y)
}

/// Convenience: the clipping policy for a scroll container.
pub fn clips_content(style: &veyra_css::ComputedStyle) -> bool {
    !matches!(style.overflow_x, Overflow::Visible) || !matches!(style.overflow_y, Overflow::Visible)
}

/// Convenience for text alignment, used by the shell when drawing selection.
pub fn alignment_offset(align: TextAlign, line_width: f32, available: f32) -> f32 {
    match align {
        TextAlign::Center | TextAlign::WebkitCenter => ((available - line_width) / 2.0).max(0.0),
        TextAlign::Right | TextAlign::End => (available - line_width).max(0.0),
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use veyra_common::Url;
    use veyra_css::StyleEngine;
    use veyra_html::parse_document;
    use veyra_layout::{layout_document, NoImages};

    fn render(html: &str, css: &str) -> Canvas {
        render_with_images(html, css, &ImageCache::new())
    }

    fn render_with_images(html: &str, css: &str, images: &ImageCache) -> Canvas {
        let base = Url::parse("https://example.test/").unwrap();
        let (doc, _) = parse_document(html, base);
        let mut styles = StyleEngine::new();
        styles.set_viewport(600.0, 400.0);
        styles.add_stylesheet(css, &doc.base_url);
        styles.compute(&doc);
        let fonts = FontSystem::new();
        let tree = layout_document(&doc, &styles, &fonts, &NoImages, Size::new(600.0, 400.0));
        let cfg = PaintConfig {
            tree: &tree,
            fonts: &fonts,
            images,
            viewport: Size::new(600.0, 400.0),
            scroll: Point::ZERO,
            scale: 1.0,
            background: Color::rgb(255, 255, 255),
            caret: None,
            text_selection: None,
            text_caret: None,
            canvases: None,
            cache: None,
            paint_key: None,
            opaque_holes: None,
            opaque_covers: None,
        };
        paint_page(&cfg)
    }

    /// The same page painted at a scroll offset, which is what a scroll frame
    /// does: the boxes do not move in the document, only on the canvas.
    fn paint_scrolled(html: &str, css: &str, scroll_y: f32) -> Canvas {
        let base = Url::parse("https://example.test/").unwrap();
        let (doc, _) = parse_document(html, base);
        let mut styles = StyleEngine::new();
        styles.set_viewport(600.0, 400.0);
        styles.add_stylesheet(css, &doc.base_url);
        styles.compute(&doc);
        let fonts = FontSystem::new();
        let images = ImageCache::new();
        let tree = layout_document(&doc, &styles, &fonts, &NoImages, Size::new(600.0, 400.0));
        let cfg = PaintConfig {
            tree: &tree,
            fonts: &fonts,
            images: &images,
            viewport: Size::new(600.0, 400.0),
            scroll: Point::new(0.0, scroll_y),
            scale: 1.0,
            background: Color::rgb(255, 255, 255),
            caret: None,
            text_selection: None,
            text_caret: None,
            canvases: None,
            cache: None,
            paint_key: None,
            opaque_holes: None,
            opaque_covers: None,
        };
        paint_page(&cfg)
    }

    const SHADOW_CSS: &str = "body{margin:0;background:#fff}
        .box{width:200px;height:120px;margin:20px;background:#fff;border-radius:8px;
             box-shadow:0 6px 20px rgba(0,0,0,.5)}";
    const SHADOW_HTML: &str =
        "<body><div class='box'></div><div class='box'></div><div class='box'></div></body>";

    #[test]
    fn a_scroll_only_repaint_reuses_the_shadow_raster() {
        crate::shadows::clear_cache();
        crate::shadows::reset_stats();
        let first = paint_scrolled(SHADOW_HTML, SHADOW_CSS, 0.0);
        let (builds, hits) = crate::shadows::stats();
        // Three boxes, one shape. The two that fit inside the viewport share
        // one raster; the third runs past the bottom of it, so its raster is
        // built for the visible window only (round 34: a shadow taller than
        // the viewport used to blur every pixel of itself).
        assert_eq!((builds, hits), (2, 1));

        // The same viewport again: nothing changed, so nothing is re-blurred.
        let second = paint_scrolled(SHADOW_HTML, SHADOW_CSS, 0.0);
        let (builds2, hits2) = crate::shadows::stats();
        assert_eq!(builds2, builds, "a repaint with the same geometry must not rebuild");
        assert_eq!(hits2, hits + 3, "every shadow comes from the cache");
        assert_eq!(first.pixels, second.pixels);

        // Scrolling moves the boxes on the canvas, not in the document, so the
        // rasters still apply: no reopen, no re-blur, same alpha per shadow.
        let scrolled = paint_scrolled(SHADOW_HTML, SHADOW_CSS, 40.0);
        let (builds3, hits3) = crate::shadows::stats();
        // The two whole shadows still come from the cache. The clipped one
        // shows a different window after the scroll, so it is built again:
        // that is the trade for not blurring the part below the fold.
        assert_eq!(builds3, builds + 1, "only the clipped shadow rebuilds on a scroll");
        assert_eq!(hits3, hits2 + 2);
        assert_ne!(scrolled.pixels, first.pixels, "the shadows moved on the canvas");
    }

    #[test]
    fn a_blurred_shadow_fades_in_small_steps_and_ends() {
        let c = render(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}
             .box{width:200px;height:120px;margin:100px;background:#fff;box-shadow:0 0 20px #000}",
        );
        // Straight down from the box's bottom edge, through the falloff.
        let column: Vec<i32> = (221..=250).map(|y| c.get(200, y).r as i32).collect();
        for w in column.windows(2) {
            assert!(w[1] >= w[0], "the falloff must be monotonic: {column:?}");
            assert!(w[1] - w[0] <= 12, "no jumps in the falloff: {column:?}");
        }
        // A stacked-rectangle fake produces a few plateaus and then stops; a
        // real blur uses most of the 8-bit range.
        let distinct = column.iter().collect::<std::collections::HashSet<_>>().len();
        assert!(distinct >= 20, "the falloff must be smooth, not stepped: {column:?}");
        assert!(column[0] < 150, "the shadow is dark at the edge: {column:?}");
        assert_eq!(column[column.len() - 1], 255, "the shadow ends well before 3 sigma: {column:?}");
    }

    fn solid_image(color: Color) -> Arc<Image> {
        let mut pixels = Vec::with_capacity(16);
        for _ in 0..4 {
            pixels.extend_from_slice(&[color.r, color.g, color.b, color.a]);
        }
        Arc::new(Image::from_rgba(2, 2, pixels))
    }

    fn ink(c: &Canvas) -> usize {
        c.pixels
            .chunks_exact(4)
            .filter(|p| p[0] < 200 && p[3] > 0)
            .count()
    }

    #[test]
    fn body_overflow_scroll_does_not_clip_page_content() {
        // YouTube sets `body { overflow-y: scroll }` while its app shell is an
        // out-of-flow box, so body's own height is 0. The viewport overflow
        // must not clip the page through that zero-height box.
        let c = render(
            "<body><div class='app'></div></body>",
            "body{margin:0;overflow-y:scroll;background:#fff}.app{position:absolute;left:0;top:0;width:200px;height:120px;background:#ff0000}",
        );
        assert_eq!(c.get(20, 20), Color::rgb(255, 0, 0), "page content must paint above body's scroll box");
        assert_eq!(c.get(250, 20), Color::rgb(255, 255, 255));
    }

    #[test]
    fn paints_text_and_background() {
        let c = render(
            "<body><h1>Hello Veyra</h1><p>layout and paint</p></body>",
            "body{margin:0;background:#ffffff}h1{color:#102a43;font-size:32px}p{color:#334e68}",
        );
        assert!(ink(&c) > 200, "expected glyph ink, got {}", ink(&c));
        assert_eq!(c.get(5, 5), Color::rgb(255, 255, 255));
    }

    #[test]
    fn renders_gradients_rounded_corners() {
        let c = render(
            "<body><div class='card'></div></body>",
            "body{margin:0;background:#fff}.card{width:200px;height:100px;margin:20px;background:linear-gradient(90deg,#ff0000,#00ff00);border-radius:20px}",
        );
        let left = c.get(40, 70);
        let right = c.get(180, 70);
        assert!(left.r > right.r, "left {left:?} right {right:?}");
        assert!(right.g > left.g);
        assert!(c.get(21, 21).r > 240, "corner should stay white");
    }

    #[test]
    fn renders_box_shadows_and_borders() {
        let c = render(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}.box{width:160px;height:80px;margin:40px;background:#fff;border:2px solid #2563eb;box-shadow:0 8px 20px rgba(0,0,0,.5)}",
        );
        assert!(c.get(43, 43).b > 200, "border should be blue");
        let below = c.get(120, 126);
        assert!(below.r < 250, "shadow should darken below the box: {below:?}");
    }

    #[test]
    fn opacity_and_transform_layer() {
        let c = render(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}.box{width:100px;height:100px;margin:100px;background:#0000ff;transform:rotate(45deg)}",
        );
        // The rotated diamond extends above the original box.
        let above_ink = (80..98).any(|y| (145..155).any(|x| c.get(x, y).b > 180));
        assert!(above_ink, "rotated content should appear above the box");
        assert!(c.get(100, 100).r > 240, "untransformed corner should be clear");
    }

    #[test]
    fn background_layers_paint_first_on_top_and_keep_the_gradient_underlay() {
        let mut images = ImageCache::new();
        images.insert("https://example.test/red.png", solid_image(Color::rgb(255, 0, 0)));
        images.insert("https://example.test/blue.png", solid_image(Color::rgb(0, 0, 255)));
        let c = render_with_images(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}.box{width:40px;height:40px;margin:10px;background-color:#0f0;background-image:url(red.png),url(blue.png);background-size:40px 40px;background-repeat:no-repeat;background-position:0 0}",
            &images,
        );
        assert_eq!(c.get(30, 30), Color::rgb(255, 0, 0), "second image painted over the first");

        let c = render_with_images(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}.box{width:40px;height:40px;margin:10px;background-color:#00f;background-image:url(red.png),linear-gradient(90deg,#0f0,#0f0);background-size:10px 10px,auto;background-repeat:no-repeat,no-repeat;background-position:0 0}",
            &images,
        );
        assert_eq!(c.get(15, 15), Color::rgb(255, 0, 0), "texture layer should cover the gradient");
        assert_eq!(c.get(40, 40), Color::rgb(0, 255, 0), "gradient underlay should show around the texture");
    }

    #[test]
    fn clip_rect_zero_removes_the_box_and_its_text() {
        let c = render(
            "<body><div class='hide'>Skip to content</div></body>",
            "body{margin:0;background:#fff}.hide{position:absolute;left:20px;top:20px;width:120px;height:40px;font-size:20px;background:#fff;clip:rect(0 0 0 0)}",
        );
        let ink = c
            .pixels
            .chunks_exact(4)
            .filter(|p| p[0] < 200 || p[1] < 200 || p[2] < 200)
            .count();
        assert_eq!(ink, 0, "clip: rect(0 0 0 0) should paint nothing");
    }

    #[test]
    fn failed_background_image_leaves_the_colour_visible() {
        let images = ImageCache::new();
        let c = render_with_images(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}.box{width:40px;height:40px;margin:10px;background-color:#00f;background-image:url(missing.png);background-repeat:no-repeat}",
            &images,
        );
        assert_eq!(c.get(30, 30), Color::rgb(0, 0, 255));
    }

    #[test]
    fn background_clip_and_origin_use_border_padding_and_content_boxes() {
        let c = render_with_images(
            "<body><div class='pad'></div><div class='border'></div></body>",
            "body{margin:0;background:#fff}.pad{width:40px;height:40px;margin:20px;border:5px solid transparent;padding:10px;background:#f00;background-clip:padding-box}.border{width:40px;height:40px;margin:40px;border:5px solid transparent;padding:10px;background:#f00;background-clip:border-box}",
            &ImageCache::new(),
        );
        // padding-box leaves the 5px border area transparent
        assert_eq!(c.get(22, 22), Color::rgb(255, 255, 255));
        assert_eq!(c.get(27, 27), Color::rgb(255, 0, 0));
        // border-box paints under the transparent border
        assert_eq!(c.get(42, 42), Color::rgb(255, 0, 0));
    }

    #[test]
    fn background_origin_controls_the_positioning_box() {
        let mut images = ImageCache::new();
        images.insert("https://example.test/red.png", solid_image(Color::rgb(255, 0, 0)));
        let c = render_with_images(
            "<body><div class='default'></div><div class='border'></div></body>",
            "body{margin:0;background:#fff}.default,.border{width:50px;height:50px;margin:20px;border:5px solid transparent;padding:10px;background-color:#00f;background-image:url(red.png);background-repeat:no-repeat;background-position:0 0;background-size:10px 10px}.border{background-origin:border-box}",
            &images,
        );
        // padding-box origin: the 10px tile starts inside the border
        assert_eq!(c.get(22, 22), Color::rgb(0, 0, 255));
        assert_eq!(c.get(27, 27), Color::rgb(255, 0, 0));
        // border-box origin: it starts at the border edge of the second box
        assert_eq!(c.get(22, 122), Color::rgb(255, 0, 0));
    }

    #[test]
    fn repeated_background_position_starts_the_lattice_at_the_position() {
        let mut images = ImageCache::new();
        images.insert("https://example.test/red.png", solid_image(Color::rgb(255, 0, 0)));
        let c = render_with_images(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}.box{width:40px;height:40px;margin:10px;background-color:#00f;background-image:url(red.png);background-size:10px 10px;background-repeat:repeat;background-position:5px 0}",
            &images,
        );
        assert_eq!(c.get(10, 15), Color::rgb(255, 0, 0), "repeat left a gap before the first tile");
    }

    #[test]
    fn background_image_is_clipped_to_rounded_corners() {
        let mut images = ImageCache::new();
        images.insert("https://example.test/red.png", solid_image(Color::rgb(255, 0, 0)));
        let c = render_with_images(
            "<body><div class='box'></div></body>",
            "body{margin:0;background:#fff}.box{width:40px;height:40px;margin:10px;border-radius:20px;background-color:#00f;background-image:url(red.png);background-size:40px 40px;background-repeat:no-repeat}",
            &images,
        );
        assert_eq!(c.get(11, 11), Color::rgb(255, 255, 255), "image ignored the rounded corner");
        assert_eq!(c.get(30, 30), Color::rgb(255, 0, 0));
    }

    #[test]
    fn background_clip_text_paints_gradient_through_glyphs() {
        let base = Url::parse("https://example.test/").unwrap();
        let (doc, _) = parse_document(
            "<body><span class='g'>MAG</span></body>",
            base.clone(),
        );
        let mut styles = StyleEngine::new();
        styles.set_viewport(600.0, 400.0);
        styles.add_stylesheet(
            "body{margin:0;background:#fff}.g{display:inline-block;font-size:64px;background:linear-gradient(90deg,#ff0000,#0000ff);-webkit-background-clip:text;background-clip:text;color:transparent}",
            &base,
        );
        styles.compute(&doc);
        let span = doc.query_selector(doc.root, ".g").expect("span");
        assert_eq!(
            styles.style_rc(span).background_clip,
            veyra_css::style::BackgroundClip::Text,
            "background-clip: text should be parsed"
        );

        let fonts = FontSystem::new();
        let images = ImageCache::new();
        let tree = layout_document(&doc, &styles, &fonts, &NoImages, Size::new(600.0, 400.0));
        let cfg = PaintConfig {
            tree: &tree,
            fonts: &fonts,
            images: &images,
            viewport: Size::new(600.0, 400.0),
            scroll: Point::ZERO,
            scale: 1.0,
            background: Color::rgb(255, 255, 255),
            caret: None,
            text_selection: None,
            text_caret: None,
            canvases: None,
            cache: None,
            paint_key: None,
            opaque_holes: None,
            opaque_covers: None,
        };
        let c = paint_page(&cfg);
        let mut red = 0;
        let mut blue = 0;
        for p in c.pixels.chunks_exact(4) {
            let (r, g, b) = (p[0], p[1], p[2]);
            if r > 140 && b < 120 && r > g + 40 {
                red += 1;
            }
            if b > 140 && r < 120 && b > g + 40 {
                blue += 1;
            }
        }
        assert!(
            red > 20 && blue > 20,
            "gradient should show through the text: red {red}, blue {blue}"
        );
    }
}

/// Marks every node in a `clip: rect(0 0 0 0)` subtree, including the box
/// that carries the declaration.
fn collect_hidden_nodes(b: &LayoutBox, inherited: bool, out: &mut HashSet<NodeId>) {
    let hidden = inherited || b.style.clip_hidden;
    if hidden {
        if let Some(n) = b.node {
            out.insert(n);
        }
    }
    for c in &b.children {
        collect_hidden_nodes(c, hidden, out);
    }
}

/// Layered descendants of a stacking context in tree order, not looking
/// inside nested stacking contexts (they paint their own), each with the
/// overflow clips between the context and itself. Paths are child indices
/// from the context so the result can be cached in the layout-tied snapshot.
fn collect_layers_cached(
    b: &LayoutBox,
    clips: &mut Vec<Rect>,
    path: &mut Vec<usize>,
    out: &mut Vec<CachedHoist>,
    visited: &mut u64,
) {
    for (i, c) in b.children.iter().enumerate() {
        *visited += 1;
        path.push(i);
        if is_layered(c) {
            out.push(CachedHoist { path: path.clone(), clips: clips.clone() });
            let nested_context = matches!(c.style.position, Position::Fixed | Position::Sticky)
                || (c.style.position != Position::Static && !c.style.z_index_auto)
                || c.style.opacity < 0.999
                || c.style.transform.is_some();
            if nested_context {
                path.pop();
                continue;
            }
        }
        // A positioned box with z-index auto is not a stacking context: its
        // positioned descendants still belong to this one.
        if c.clip && c.tag != "html" && c.tag != "body" {
            clips.push(c.padding_box());
            collect_layers_cached(c, clips, path, out, visited);
            clips.pop();
        } else {
            collect_layers_cached(c, clips, path, out, visited);
        }
        path.pop();
    }
}

/// The outermost fixed boxes, in tree order.
fn collect_fixed<'b>(b: &'b LayoutBox, out: &mut Vec<&'b LayoutBox>) {
    for c in &b.children {
        if c.style.position == Position::Fixed {
            out.push(c);
        } else {
            collect_fixed(c, out);
        }
    }
}

/// `color` with the alpha of `mask`, cached per mask image and colour so a
/// repaint reuses the same image (the GPU path keys its textures on it).
fn tinted_mask(mask: &Arc<Image>, color: Color) -> Arc<Image> {
    use std::collections::HashMap;
    thread_local! {
        static CACHE: std::cell::RefCell<HashMap<(usize, u32), (std::sync::Weak<Image>, Arc<Image>)>> =
            std::cell::RefCell::new(HashMap::new());
    }
    let key = (
        Arc::as_ptr(mask) as usize,
        u32::from_be_bytes([color.r, color.g, color.b, color.a]),
    );
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((src, img)) = c.get(&key) {
            if src.upgrade().is_some_and(|s| Arc::ptr_eq(&s, mask)) {
                return img.clone();
            }
        }
        if c.len() > 512 {
            c.retain(|_, (src, _)| src.strong_count() > 0);
        }
        let mut pixels = Vec::with_capacity(mask.pixels.len());
        for px in mask.pixels.chunks_exact(4) {
            let a = (px[3] as u32 * color.a as u32 + 127) / 255;
            pixels.extend_from_slice(&[color.r, color.g, color.b, a as u8]);
        }
        let img = Arc::new(Image {
            width: mask.width,
            height: mask.height,
            pixels,
            intrinsic: mask.intrinsic,
            ratio: mask.ratio,
        });
        c.insert(key, (Arc::downgrade(mask), img.clone()));
        img
    })
}
