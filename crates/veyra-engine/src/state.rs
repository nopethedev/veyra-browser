//! Shared mutable state between the page controller and the JavaScript DOM
//! bindings. Everything here is single-threaded, like a browser's main thread.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use veyra_common::{Point, Rect, Size, Url};
use veyra_css::StyleEngine;
use veyra_dom::{Document, NodeId, NodeMap, NodeSet};
use veyra_js::value::PromiseData;
use veyra_js::Value;
use veyra_paint::{Image, ImageCache};
use veyra_paint::fonts::FontSystem;

use std::sync::Arc;

/// Nodes queued for a subtree restyle before the next one falls back to the
/// whole document. Queued nodes collapse to their outermost queued ancestors
/// at restyle time; more than 256 such subtrees also restyles everything.
const DIRTY_QUEUE_MAX: usize = 4096;

/// The event target that stands for `window` in listener lists and event
/// paths: the last stop after the document, and the target of `load`,
/// `resize`, `message` and the other window events. Never a real node.
pub const WINDOW: NodeId = NodeId(u32::MAX);

#[derive(Clone)]
pub struct Listener {
    pub node: NodeId,
    pub event: String,
    pub callback: Value,
    pub once: bool,
    pub capture: bool,
    /// The interpreter world that registered the callback. A dispatch runs
    /// only its own world's listeners: a content script's function object
    /// lives in another heap and cannot be called from the page's.
    pub world: u64,
}

#[derive(Clone)]
pub struct Observer {
    pub id: u64,
    pub target: NodeId,
    pub callback: Value,
    pub owner: Option<Value>,
    pub subtree: bool,
    pub child_list: bool,
    pub attributes: bool,
    pub character_data: bool,
    pub attribute_filter: Option<Vec<String>>,
    pub attribute_old_value: bool,
    pub character_data_old_value: bool,
}

/// One `IntersectionObserver.observe(target)` registration. Delivery
/// compares the target's intersection with the root after every layout or
/// scroll and queues an entry whenever its threshold state changes.
#[derive(Clone)]
pub struct IntersectionTarget {
    pub observer: u64,
    pub node: NodeId,
    pub target: Value,
    pub callback: Value,
    pub owner: Value,
    /// Sorted thresholds (`[0]` by default).
    pub thresholds: Vec<f64>,
    /// `rootMargin` as top, right, bottom, left: (value, is_percent).
    pub margin: [(f32, bool); 4],
    /// Explicit root element; `None` is the viewport.
    pub root: Option<NodeId>,
    /// (isIntersecting, thresholds crossed) at the last delivery; `None`
    /// until the first one, which is always delivered.
    pub last: Option<(bool, usize)>,
}

/// One `ResizeObserver.observe(target)` registration; an entry is delivered
/// on observe and whenever the observed box's size changes after layout.
#[derive(Clone)]
pub struct ResizeTarget {
    pub observer: u64,
    pub node: NodeId,
    pub target: Value,
    pub callback: Value,
    pub owner: Value,
    /// `box: 'border-box'` instead of the default content box.
    pub border_box: bool,
    pub last: Option<(f32, f32)>,
}

/// A mutation record waiting for its observer's callback.
#[derive(Clone)]
pub struct QueuedRecord {
    pub mutation: Mutation,
    pub old_value: Option<String>,
}

#[derive(Clone)]
pub struct Mutation {
    pub kind: &'static str,
    pub target: NodeId,
    pub added: Vec<NodeId>,
    pub removed: Vec<NodeId>,
    pub attribute: Option<String>,
}

pub struct DomState {
    pub doc: Document,
    pub styles: StyleEngine,
    pub images: ImageCache,
    /// Canvas 2D text uses the same FontSystem as layout painting.
    pub canvas_fonts: Option<Rc<FontSystem>>,
    /// Backing pixels of script-drawn `<canvas>` elements, keyed by node.
    pub canvas_images: HashMap<NodeId, Arc<Image>>,
    /// Media elements and Media Source objects.
    pub media: crate::media_api::MediaHub,
    /// The context object per canvas, so repeated `getContext('2d')` calls
    /// return the same state.
    pub canvas_contexts: HashMap<NodeId, Value>,
    /// Which context type each canvas has already returned (`2d`/`webgl`).
    pub canvas_context_types: HashMap<NodeId, String>,
    pub base: Url,
    /// Browser profile storage directory, if this page has one. Used by
    /// IndexedDB and the Origin Private File System.
    pub storage_dir: Option<std::path::PathBuf>,
    /// Author stylesheets fetched from `<link rel=stylesheet>`.
    /// Fetched stylesheets as (URL, text). A sheet whose `<link>` is
    /// `disabled` is left out of the cascade.
    pub net_css: Vec<(String, String)>,
    pub extra_css: Vec<String>,
    /// Constructed sheets adopted on the document (`None`) or a shadow root.
    pub adopted_sheets: Vec<(Option<NodeId>, String)>,
    pub wrappers: HashMap<NodeId, Value>,
    /// `element.style` objects. Chromium returns the same object on every
    /// access; rebuilding it cost 60 property accessors per read, which is
    /// tens of microseconds — the top cost in renderer-driven pages.
    pub style_objects: HashMap<NodeId, Value>,
    /// WebGL contexts by canvas, and the canvases drawn to since their
    /// pixels were last copied out. Reading a frame back stalls on the GPU,
    /// so it happens when something needs the pixels (painting, toDataURL,
    /// drawImage), not after every draw call.
    pub gl_canvases: HashMap<NodeId, Rc<RefCell<veyra_gpu::webgl::WebGLState>>>,
    pub gl_pending: HashSet<NodeId>,
    /// Shared DOM API objects, one per (node kind and tag, class
    /// prototype). A wrapper inherits its methods and accessors from one
    /// instead of carrying ~200 own closures: creating those per node cost
    /// ~86us and ~15 KB, and a script that builds 64,000 table cells (IANA)
    /// spent seconds and a gigabyte on them.
    pub dom_api_objects: HashMap<(String, usize), veyra_js::value::ObjRef>,
    /// Live Web Animations objects and effects, keyed by (kind byte, id).
    pub waapi_objects: HashMap<(u8, u64), Value>,
    pub waapi_effects: HashMap<(u8, u64), Value>,
    pub waapi_promises: HashMap<(u8, u64), Value>,
    /// Pending `animation.finished` promises as (kind, id, animation, promise).
    pub waapi_waiters: Vec<(u8, u64, Value, Rc<RefCell<PromiseData>>)>,
    pub listeners: Vec<Listener>,
    pub observers: Vec<Observer>,
    pub next_observer: u64,
    pub intersection_targets: Vec<IntersectionTarget>,
    pub resize_targets: Vec<ResizeTarget>,
    pub dirty: bool,
    /// Bumped by every DOM/CSSOM mutation, and the sequence number of the DOM
    /// state the cached computed styles were built from. `getComputedStyle`
    /// restyles when they differ, so a style written during the same script
    /// turn is visible immediately (as browsers guarantee).
    pub mutation_seq: u64,
    pub styles_seq: u64,
    /// Set when a custom element is defined or upgraded, so the next pump
    /// turn runs the connection walk even without a DOM mutation.
    pub lifecycle_dirty: bool,
    /// Last author style sources the cascade was built from.
    pub style_sources_cache: Option<(Vec<String>, Vec<(String, NodeId)>)>,
    /// Nodes whose style is stale after a DOM change, and whether the change
    /// affects the whole document (sheet or media changes). Lets a mid-turn
    /// `getComputedStyle` restyle just what changed instead of the document.
    pub dirty_nodes: std::collections::HashSet<NodeId>,
    /// Queued nodes whose change only their own selector matches can see
    /// (`ClassReach::Subject`): restyled alone, descendants only if the
    /// element's style changed. Any other queueing of the node clears it.
    pub element_only: std::collections::HashSet<NodeId>,
    /// Attribute names the loaded stylesheets observe, with the sheets
    /// fingerprint they were computed for.
    pub referenced_attrs: Option<(u64, std::collections::HashSet<String>)>,
    /// Bumped by every change that can move a box: DOM structure, text,
    /// attributes layout reads directly, stylesheets, and restyles that are
    /// not paint-only. A layout built at the current epoch is still valid.
    pub geom_epoch: u64,
    /// Epoch the last computed geometry (`boxes`/`metrics`) belongs to.
    pub boxes_epoch: u64,
    /// Elements restyled since the paint tree was built whose new styles only
    /// change pixels; the paint tree takes their styles without a relayout.
    pub paint_patch: HashSet<NodeId>,
    /// Elements whose restyle needs geometry: the nearest common layout root
    /// can reflow just their subtree instead of the whole document. Emptied by
    /// every layout, whether or not the subtree path accepted it.
    pub layout_dirty: HashSet<NodeId>,
    /// A geometry change whose pixels cannot be described by the union of the
    /// changed boxes (a stacking or transform change, a changed pseudo box, a
    /// new stylesheet): the next repaint has to cover the viewport. This is a
    /// paint fact only; it does not by itself mean the box tree is stale.
    pub layout_full: bool,
    /// A style change (transform, stacking, clip, opacity, pseudo box) whose
    /// pixels cannot be described by the changed boxes: the next repaint must
    /// cover the viewport. Cleared by the rebuild that consumes it.
    pub paint_full: bool,
    /// A transition frame changed geometry: the incremental width-preserving
    /// subtree path must be skipped for this rebuild so animated widths and
    /// heights reach the box tree.
    pub transition_layout_frame: bool,
    pub full_restyle: bool,
    /// A `<style>` inside a shadow tree changed (see `update_scoped_sheets`).
    pub sheets_dirty: bool,
    /// Caret and selection anchor (character indices) of form fields that
    /// have been edited or focused.
    pub carets: HashMap<NodeId, (usize, usize)>,
    /// Page (non-field) text selection, in flat selectable-fragment chars.
    pub page_sel: Option<crate::textsel::PageSelection>,
    /// A document `<style>` or stylesheet changed (see `update_document_sheets`).
    pub doc_sheets_dirty: bool,
    /// Restyle counts and time, split by the full cascade and the targeted
    /// subtree path, so a page's `style_ms` can be attributed.
    pub full_restyles: u64,
    pub subtree_restyles: u64,
    pub full_restyle_ns: u64,
    pub subtree_restyle_ns: u64,
    /// Elements examined by the restyle snapshot, cumulative and largest
    /// single restyle frame. `restyle_frames` counts both full and subtree
    /// restyles.
    pub restyled_elements: u64,
    /// Old style entries actually saved by full and targeted restyles.
    pub restyle_snapshots: u64,
    pub restyled_elements_max: u64,
    /// Largest restyle in a rebuild frame (full-document pass excluded).
    pub restyled_elements_incremental_max: u64,
    pub restyle_frames: u64,
    /// Heap containers created in the style phase per rebuild, and the most in
    /// one rebuild. Counters for the per-frame overhead of the restyle path.
    pub style_frame_allocs: u64,
    pub style_frame_allocs_max: u64,
    /// Style/pseudo map entries visited by full-map scans per rebuild.
    pub style_map_scans: u64,
    pub style_map_scans_max: u64,
    /// Dirty roots handled by incremental restyle passes per rebuild.
    pub style_restyle_roots: u64,
    pub style_restyle_roots_max: u64,
    /// Geometry-read flushes (`clientWidth`, `scrollTop`, ...): active
    /// calls, how many needed a full layout, and their style/layout times.
    pub flush_layout_calls: u64,
    pub flush_layout_full: u64,
    pub flush_layout_ns: u64,
    pub flush_style_ns: u64,
    pub flush_layout_only_ns: u64,
    /// Reused buffers for the incremental restyle loop, so a frame that
    /// touches a few nodes does not allocate fresh containers each time.
    restyle_nodes_buf: Vec<NodeId>,
    restyle_patched_buf: Vec<NodeId>,
    restyle_patch_buf: Vec<NodeId>,
    restyle_changed_buf: Vec<NodeId>,
    restyle_snapshots_buf: Vec<StyleSnap>,
    restyle_stack_buf: Vec<NodeId>,
    /// A `<link>` was inserted, removed or had `rel`/`href`/`media` changed,
    /// so the stylesheet link set has to be read again. The pump used to walk
    /// every element to recount links on every frame; this flag replaces it.
    pub css_links_dirty: bool,
    pub boxes: NodeMap<Rect>,
    /// Used column and row track sizes of each grid container from layout.
    pub grid_tracks: HashMap<NodeId, (Vec<f32>, Vec<f32>)>,
    /// Per-owner text bounds, fragment count and content hash from the last
    /// rebuild. Synchronous geometry reads leave this damage baseline intact.
    pub text_owner_sigs: HashMap<NodeId, (Rect, usize, u64)>,
    /// Bounding boxes of the elements inside each `<svg>`, in document order,
    /// measured from its markup whenever layout changes.
    pub svg_boxes: HashMap<NodeId, Vec<veyra_paint::svg::SvgBox>>,
    /// Border box, borders and overflow extent per element, so
    /// `clientWidth`/`scrollWidth` answer from what layout actually produced.
    pub metrics: NodeMap<veyra_layout::ElementMetrics>,
    /// Font system for text measurement, shared with `Page` so a script that
    /// reads geometry can force a reflow the way a real browser does.
    pub fonts: Option<Rc<veyra_paint::FontSystem>>,
    /// `(mutation_seq, styles_seq)` the boxes were computed for; a mismatch
    /// means geometry reads must lay out again first.
    pub layout_key: Option<(u64, u64)>,
    /// Layout tree kept by synchronous geometry flushes (`getBoundingClientRect`
    /// and friends) so a sequence of reads after small DOM edits can reflow
    /// with the incremental subtree path instead of laying out the whole page
    /// each time. Cleared whenever a pump rebuild replaces the painted layout.
    pub flush_tree: Option<(u64, veyra_layout::LayoutTree)>,
    /// Layout dirty roots added since the last synchronous geometry flush.
    pub flush_dirty: NodeSet,
    /// Nodes whose computed style changed only in transform/transform-origin
    /// since the last layout flush. Their layout boxes are unchanged; geometry
    /// reads apply the transform lazily unless a scroll extent needs it.
    pub transform_dirty: HashSet<NodeId>,
    /// Pending geometry mutations since the last real layout are only
    /// childList changes under these element parents, so a read of a
    /// fixed-size clipping block container's scroll metrics can be answered
    /// from the cached tree without a flush. Any style/attribute geometry
    /// change, text edit or other mutation clears this.
    pub quick_childlist_ok: bool,
    pub quick_childlist_roots: HashSet<NodeId>,
    pub quick_style_pending: bool,
    /// Geometry epoch for which the quick childList path collapsed pending
    /// transforms the way a real flush would, so repeated pending childList
    /// edits clear once and a later transform edit in the same epoch stays.
    pub quick_cleared_geom_epoch: u64,
    /// Layout boxes built by synchronous geometry flushes (full layouts count
    /// every box; incremental flushes count rebuilt boxes).
    pub flush_boxes_laid: u64,
    /// Thread CPU time spent in synchronous geometry flushes.
    pub flush_layout_cpu_ns: u64,
    pub flush_copy_box_entries: u64,
    pub flush_copy_metric_entries: u64,
    pub flush_copy_skipped: u64,
    /// Scrollable size of the document (viewport or the overflow bounds).
    pub content_size: Size,
    pub viewport: Size,
    /// Device pixels per CSS pixel for this page. Layout never sees it;
    /// painting, screenshots and `devicePixelRatio` do.
    pub dpr: f32,
    pub scroll: Point,
    /// Scroll offsets of nested scroll containers (scroller node -> offset).
    pub element_scroll: HashMap<NodeId, Point>,
    pub storage: HashMap<String, String>,
    pub session_storage: HashMap<String, String>,
    pub focused: Option<NodeId>,
    pub navigation: Option<Url>,
    /// A click on a link whose `target` is `_blank`: the shell opens this in a
    /// window of its own instead of navigating this document.
    pub new_window: Option<Url>,
    pub reload: bool,
    pub title: String,
    pub form_values: HashMap<NodeId, String>,
    pub checked: HashMap<NodeId, bool>,
    pub media_dark: bool,
    pub current_script: Option<NodeId>,
    /// URL of the classic script currently executing, used as the base for
    /// `import()` inside it.
    pub script_base: Option<String>,
    /// Cookies set through `document.cookie` (name, value). Only used when the
    /// page has no network client; otherwise the jar below is the authority.
    pub cookies: Vec<(String, String)>,
    /// Network cookie jar, so `document.cookie` exposes the cookies the server
    /// set and cookies a page writes travel with its requests (a session id, a
    /// visitor id) instead of living only inside the page.
    pub client: Option<std::sync::Arc<veyra_net::Client>>,
    /// Dedicated worker threads owned by this page.
    pub workers: Rc<RefCell<crate::worker::WorkerRegistry>>,
    /// Shared ServiceWorker registry for the browser session.
    pub service_workers: Option<std::sync::Arc<crate::service_worker::ServiceWorkerRegistry>>,
    /// Client id this page uses in the ServiceWorker registry.
    pub sw_client_id: u64,
    /// Blob URLs made by the page or its workers.
    pub blob_urls: std::sync::Arc<crate::blob_urls::BlobUrls>,
    /// Set when script assigns a new image `src`; the page fetches it at the
    /// next pump.
    pub images_dirty: bool,
    /// Registered custom element constructors (tag name -> constructor).
    pub custom_elements: HashMap<String, Value>,
    /// Pending `customElements.whenDefined()` calls, resolved by `define`.
    pub custom_element_waiters: HashMap<String, Vec<Rc<RefCell<PromiseData>>>>,
    /// Elements whose constructor has already run.
    pub upgraded_elements: HashSet<NodeId>,
    /// Wrapper of the element whose custom-element constructor is running.
    /// `super()` must resolve to that wrapper even when the page's polyfills
    /// sit between the element class and `HTMLElement`.
    pub constructing_element: Option<Value>,
    /// Elements whose `connectedCallback` is currently active.
    pub connected_elements: HashSet<NodeId>,
    /// Observed attributes per upgraded element.
    pub observed_attributes: HashMap<NodeId, Vec<String>>,
    /// Attribute changes queued for `attributeChangedCallback`.
    pub attribute_changes: Vec<(NodeId, String, Option<String>, Option<String>)>,
    /// Shadow root modes (`open`/`closed`) by root node.
    pub shadow_modes: HashMap<NodeId, String>,
    /// Constructor `prototype` objects exposed to page scripts, keyed by the
    /// interface name (`Element`, `Node`, `HTMLDivElement`, ...).
    pub interface_protos: HashMap<String, Value>,
    /// Element wrapper prototype by lowercase tag name.
    pub element_protos: HashMap<String, Value>,
    /// Prototypes of SVG-namespace elements by local name (`path` is an
    /// SVGPathElement, while an HTML-namespace `a` stays HTMLAnchorElement).
    pub svg_element_protos: HashMap<String, Value>,
    /// Slotted light-DOM children detached while their host had no stamped
    /// slot yet (ShadyDOM clears light DOM before it appends the template).
    /// They are re-inserted into the matching slot once it exists.
    pub pending_slotted: HashMap<NodeId, Vec<NodeId>>,
    /// Explicit `node.host` assignments (ShadyDOM's ShadowRoot shim stores its
    /// host as a plain property on the upgraded fragment).
    pub host_overrides: HashMap<NodeId, NodeId>,
    /// Scripts inserted by page code (`document.head.appendChild(script)`).
    /// The initial parser scripts are run in one batch, but dynamic module
    /// loaders depend on each inserted script executing and firing `load`.
    pub pending_scripts: Vec<NodeId>,
    pub executed_scripts: HashSet<NodeId>,
    /// Errors from scripts executed synchronously inside DOM calls.
    pub script_errors: Vec<String>,
    /// `<img>` elements whose `load`/`error` event already fired, with the
    /// URL it fired for, so a later source swap fires again.
    pub image_events: HashMap<NodeId, String>,
    /// `<img>` elements whose source script set; detached ones (`new
    /// Image()` preloaders) are fetched and kept alive until their event.
    pub script_images: HashSet<NodeId>,
    /// Bumped whenever an image fetch settles, to know when to look for
    /// image events to fire.
    pub images_settled: u64,
    /// Records queued per MutationObserver (by observer id), filtered by
    /// the options each one observes with.
    pub observer_queues: HashMap<u64, Vec<QueuedRecord>>,
    /// The value an attribute or character data had before the change being
    /// reported (set by the writer right before `note_mutation`).
    pub next_old_value: Option<String>,
    /// Records are waiting for the next microtask checkpoint.
    pub mutation_delivery_pending: bool,
    /// The delivery microtask is already queued.
    pub mutation_microtask_queued: bool,
    /// Elements `createElementNS` made in the SVG namespace: a detached
    /// `<path>` has no `<svg>` ancestor to tell its namespace by.
    pub svg_nodes: HashSet<NodeId>,
    /// Mutations since the last garbage sweep. A mutation can detach nodes
    /// without listing them (`innerHTML` replaces a subtree and reports no
    /// `removed` nodes), so every one of them is a hint that a sweep may have
    /// something to release.
    pub garbage_hint: usize,
}

impl DomState {
    /// Geometry boxes from the live flush tree. The per-flush copy into
    /// `self.boxes` is gone; readers use the maintained tree directly and fall
    /// back to the old map only before the first layout exists.
    pub(crate) fn layout_boxes(&self) -> &NodeMap<Rect> {
        self.flush_tree
            .as_ref()
            .map(|(_, tree)| &tree.boxes)
            .unwrap_or(&self.boxes)
    }

    pub(crate) fn layout_metrics(&self) -> &NodeMap<veyra_layout::ElementMetrics> {
        self.flush_tree
            .as_ref()
            .map(|(_, tree)| &tree.metrics)
            .unwrap_or(&self.metrics)
    }

    pub fn new(doc: Document, viewport: Size) -> DomState {
        let base = doc.base_url.clone();
        let mut styles = StyleEngine::new();
        styles.set_viewport(viewport.w, viewport.h);
        let title = doc.title.clone();
        DomState {
            doc,
            styles,
            images: ImageCache::new(),
            canvas_fonts: None,
            canvas_images: HashMap::new(),
            media: crate::media_api::MediaHub::new(),
            canvas_contexts: HashMap::new(),
            canvas_context_types: HashMap::new(),
            base,
            net_css: Vec::new(),
            extra_css: Vec::new(),
            adopted_sheets: Vec::new(),
            wrappers: HashMap::new(),
            gl_canvases: HashMap::new(),
            gl_pending: HashSet::new(),
            dom_api_objects: HashMap::new(),
            waapi_objects: HashMap::new(),
            waapi_effects: HashMap::new(),
            waapi_promises: HashMap::new(),
            waapi_waiters: Vec::new(),
            constructing_element: None,
            listeners: Vec::new(),
            observers: Vec::new(),
            intersection_targets: Vec::new(),
            resize_targets: Vec::new(),
            next_observer: 1,
            dirty: true,
            mutation_seq: 1,
            lifecycle_dirty: false,
            styles_seq: 0,
            style_sources_cache: None,
            dirty_nodes: std::collections::HashSet::new(),
            element_only: std::collections::HashSet::new(),
            referenced_attrs: None,
            geom_epoch: 1,
            boxes_epoch: 0,
            paint_patch: HashSet::new(),
            layout_dirty: HashSet::new(),
            layout_full: false,
            paint_full: false,
            transition_layout_frame: false,
            style_objects: HashMap::new(),
            full_restyle: true,
            sheets_dirty: false,
            carets: HashMap::new(),
            page_sel: None,
            doc_sheets_dirty: false,
            full_restyles: 0,
            subtree_restyles: 0,
            full_restyle_ns: 0,
            subtree_restyle_ns: 0,
            restyled_elements: 0,
            restyle_snapshots: 0,
            restyled_elements_max: 0,
            restyled_elements_incremental_max: 0,
            restyle_frames: 0,
            style_frame_allocs: 0,
            style_frame_allocs_max: 0,
            style_map_scans: 0,
            style_map_scans_max: 0,
            style_restyle_roots: 0,
            style_restyle_roots_max: 0,
            flush_layout_calls: 0,
            flush_layout_full: 0,
            flush_layout_ns: 0,
            flush_style_ns: 0,
            flush_layout_only_ns: 0,
            restyle_nodes_buf: Vec::new(),
            restyle_patched_buf: Vec::new(),
            restyle_patch_buf: Vec::new(),
            restyle_changed_buf: Vec::new(),
            restyle_snapshots_buf: Vec::new(),
            restyle_stack_buf: Vec::new(),
            css_links_dirty: false,
            boxes: NodeMap::default(),
            grid_tracks: HashMap::new(),
            text_owner_sigs: HashMap::new(),
            svg_boxes: HashMap::new(),
            metrics: NodeMap::default(),
            fonts: None,
            layout_key: None,
            flush_tree: None,
            flush_dirty: NodeSet::default(),
            transform_dirty: HashSet::new(),
            quick_childlist_ok: true,
            quick_childlist_roots: HashSet::new(),
            quick_style_pending: false,
            quick_cleared_geom_epoch: 0,
            flush_boxes_laid: 0,
            flush_layout_cpu_ns: 0,
            flush_copy_box_entries: 0,
            flush_copy_metric_entries: 0,
            flush_copy_skipped: 0,
            content_size: Size::ZERO,
            viewport,
            dpr: 1.0,
            scroll: Point::ZERO,
            element_scroll: HashMap::new(),
            storage: HashMap::new(),
            session_storage: HashMap::new(),
            storage_dir: None,
            focused: None,
            navigation: None,
            new_window: None,
            reload: false,
            title,
            form_values: HashMap::new(),
            checked: HashMap::new(),
            media_dark: false,
            current_script: None,
            script_base: None,
            cookies: Vec::new(),
            client: None,
            workers: Rc::new(RefCell::new(crate::worker::WorkerRegistry::default())),
            service_workers: None,
            sw_client_id: 0,
            blob_urls: std::sync::Arc::new(crate::blob_urls::BlobUrls::new()),
            images_dirty: false,
            custom_elements: HashMap::new(),
            custom_element_waiters: HashMap::new(),
            upgraded_elements: HashSet::new(),
            connected_elements: HashSet::new(),
            observed_attributes: HashMap::new(),
            attribute_changes: Vec::new(),
            shadow_modes: HashMap::new(),
            interface_protos: HashMap::new(),
            element_protos: HashMap::new(),
            svg_element_protos: HashMap::new(),
            pending_slotted: HashMap::new(),
            host_overrides: HashMap::new(),
            pending_scripts: Vec::new(),
            executed_scripts: HashSet::new(),
            script_errors: Vec::new(),
            image_events: HashMap::new(),
            script_images: HashSet::new(),
            images_settled: 0,
            observer_queues: HashMap::new(),
            next_old_value: None,
            mutation_delivery_pending: false,
            mutation_microtask_queued: false,
            svg_nodes: HashSet::new(),
            garbage_hint: 0,
        }
    }

    /// Drops the state a detached node can never be observed through again.
    ///
    /// Every element script touches gets a wrapper object whose native methods
    /// capture this state; listeners and observers point at nodes the same way.
    /// Without a tracing GC nothing ever unregisters them, so a page that
    /// re-renders a list - the normal shape of an app - accumulates a wrapper
    /// per element it ever created, each with dozens of closures.
    ///
    /// A wrapper held by nothing but the cache has no JavaScript reference, so
    /// removing it cannot be observed: identity is only comparable through a
    /// reference that does not exist. A listener whose node is detached and
    /// unwrapped can never fire again, and the node cannot be re-inserted
    /// without a reference to it.
    pub fn sweep_dead_references(&mut self) -> usize {
        self.garbage_hint = 0;
        let root = self.doc.root;
        let doc = &self.doc;
        let pending_images = &self.script_images;
        self.wrappers.retain(|node, value| {
            if *node == root || doc.is_in_document(*node) || pending_images.contains(node) {
                return true;
            }
            match value.as_object() {
                Some(obj) => Rc::strong_count(obj) > 1,
                None => true,
            }
        });
        let wrappers = &self.wrappers;
        let doc = &self.doc;
        let reachable = |node: &NodeId| {
            *node == root || *node == WINDOW || wrappers.contains_key(node) || doc.is_in_document(*node)
        };
        let before = self.listeners.len() + self.observers.len();
        self.listeners.retain(|l| reachable(&l.node));
        self.observers.retain(|o| reachable(&o.target));
        self.attribute_changes.retain(|(node, ..)| reachable(node));
        self.image_events.retain(|node, _| reachable(node));
        before - (self.listeners.len() + self.observers.len())
    }

    /// One element's own styles changed (an inline `style`, a form value):
    /// restyle its subtree instead of the whole document. A script that
    /// alternates `el.style.x = …` with `getComputedStyle` reads restyled
    /// every element of the page per read, which kept microsoft.com loading
    /// for minutes.
    pub fn mark_node_dirty(&mut self, node: NodeId) {
        self.geom_epoch += 1;
        self.quick_childlist_ok = false;
        self.quick_childlist_roots.clear();
        self.layout_dirty.insert(node);
        self.flush_dirty.insert(node);
        self.mark_style_dirty(node);
    }

    /// A class or inline-style change on `node`: restyle its subtree like
    /// `mark_node_dirty`, but let the restyle decide whether geometry moved,
    /// so recoloring an element on scroll does not relayout the page.
    pub fn mark_style_dirty(&mut self, node: NodeId) {
        if std::env::var_os("VEYRA_DEBUG_DIRTY").is_some() {
            let bt = std::backtrace::Backtrace::force_capture().to_string();
            let site = bt
                .lines()
                .filter(|l| l.contains("veyra_engine::") && !l.contains("state::"))
                .take(3)
                .map(|l| l.trim().to_string())
                .collect::<Vec<_>>()
                .join(" <- ");
            eprintln!(
                "[dirty] style {node:?} <{}> class={:?} from {site}",
                self.doc.tag_name(node),
                self.doc.attr(node, "class")
            );
        }
        self.dirty = true;
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        self.quick_style_pending = true;
        self.element_only.remove(&node);
        if self.dirty_nodes.len() < DIRTY_QUEUE_MAX {
            self.dirty_nodes.insert(node);
        } else {
            self.full_restyle = true;
        }
    }

    /// Like `mark_node_dirty`, for a change selectors can see from siblings
    /// too (`.open + .panel`, `:checked ~ label`): restyles from the parent.
    pub fn mark_sibling_scope_dirty(&mut self, node: NodeId) {
        let scope = self.doc.parent(node).unwrap_or(node);
        self.mark_node_dirty(scope);
    }

    /// A class change on `node` (its class attribute was `old`). Restyles
    /// only as far as the loaded selectors can carry the classes that were
    /// added or removed (`StyleEngine::class_reach`): Dawn toggles a class on
    /// `<body>` while scrolling, and restyling from `<html>` every frame cost
    /// ~50 ms for a change no visible selector depended on.
    pub fn mark_class_dirty(&mut self, node: NodeId, old: &str) {
        let new = self.doc.attr(node, "class").unwrap_or("").to_string();
        let old_set: HashSet<&str> = old.split_ascii_whitespace().collect();
        let new_set: HashSet<&str> = new.split_ascii_whitespace().collect();
        let reach = old_set
            .symmetric_difference(&new_set)
            .map(|c| self.styles.class_reach(c))
            .max()
            .unwrap_or(veyra_css::ClassReach::None);
        // An empty list and a non-empty one differ to `[class]` and
        // `:not([class])` too, which `class_reach` does not track.
        let reach = if old_set.is_empty() != new_set.is_empty() {
            reach.max(veyra_css::ClassReach::Siblings)
        } else {
            reach
        };
        if std::env::var_os("VEYRA_DEBUG_DIRTY").is_some() {
            eprintln!("[dirty] class {node:?} {old:?} -> {new:?} reach={reach:?}");
        }
        match reach {
            veyra_css::ClassReach::None => {}
            veyra_css::ClassReach::Subject => {
                self.mark_style_dirty(node);
                self.element_only.insert(node);
            }
            veyra_css::ClassReach::Subtree => {
                self.mark_style_dirty(node);
                self.element_only.remove(&node);
            }
            veyra_css::ClassReach::Siblings => {
                let scope = self.doc.parent(node).unwrap_or(node);
                self.mark_style_dirty(scope);
                self.element_only.remove(&scope);
            }
        }
    }

    /// A stylesheet was added to the document (a `<link>` finished loading).
    #[track_caller]
    pub fn mark_sheets_dirty(&mut self) {
        if std::env::var_os("VEYRA_DEBUG_DIRTY").is_some() {
            eprintln!("[dirty] mark_sheets_dirty from {}", std::panic::Location::caller());
        }
        self.dirty = true;
        self.doc_sheets_dirty = true;
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
    }

    /// A CSS rule was added to or removed from a `<style>` element through
    /// CSSOM (`sheet.insertRule`/`deleteRule`). Unlike a whole new `<link>` or
    /// `<style>`, this can often be applied incrementally: restyle treats it as
    /// a sheet change and invalidates only the elements the new rule matches,
    /// and layout stays incremental when their boxes move. Polymer's ShadyCSS
    /// inserts component rules one at a time while a page boots; forcing the
    /// full cascade and a full layout for each rule made every pump of a large
    /// app pay a whole-document layout.
    pub fn mark_rule_dirty(&mut self) {
        self.dirty = true;
        self.doc_sheets_dirty = true;
        self.full_restyle = false;
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
    }

    #[track_caller]
    pub fn mark_dirty(&mut self) {
        if std::env::var_os("VEYRA_DEBUG_DIRTY").is_some() {
            eprintln!("[dirty] mark_dirty (full restyle) from {}", std::panic::Location::caller());
        }
        if std::env::var_os("VEYRA_DEBUG_LOAD").is_some() {
            eprintln!("[restyle] mark_dirty forces the full cascade");
        }
        self.dirty = true;
        self.full_restyle = true;
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
    }

    /// Signature of the author style sources currently in the document, so a
    /// restyle can skip re-parsing CSS when only attributes or nodes changed.
    fn style_sources(&self) -> (Vec<String>, Vec<(String, NodeId)>) {
        let mut sources: Vec<String> = Vec::new();
        let mut shadow_sources: Vec<(String, NodeId)> = Vec::new();
        let doc = &self.doc;
        // `link.disabled = true` turns a sheet off (mdBook disables the
        // highlight themes it is not using; applying them painted inline
        // code as black boxes). A URL stays on while any enabled link names it.
        let mut disabled: Vec<String> = Vec::new();
        let mut enabled: Vec<String> = Vec::new();
        for n in doc.elements_in_document_order() {
            if doc.tag_name(n) != "link" {
                continue;
            }
            let Some(href) = doc.attr(n, "href") else { continue };
            let url = self.base.resolve(href).to_string();
            if doc.attr(n, "disabled").is_some() {
                disabled.push(url);
            } else {
                enabled.push(url);
            }
        }
        sources.extend(
            self.net_css
                .iter()
                .filter(|(url, _)| !disabled.contains(url) || enabled.contains(url))
                .map(|(_, css)| css.clone()),
        );
        for n in doc.elements_in_document_order() {
            if doc.tag_name(n) == "style" {
                sources.push(doc.text_content(n));
            }
        }
        for (_host, root) in doc.shadow_roots.clone() {
            let mut stack = vec![root];
            while let Some(n) = stack.pop() {
                if doc.tag_name(n) == "style" {
                    shadow_sources.push((doc.text_content(n), root));
                }
                stack.extend(doc.children(n).iter().copied());
            }
        }
        sources.extend(self.extra_css.iter().cloned());
        for (scope, css) in &self.adopted_sheets {
            if scope.is_none() && !css.trim().is_empty() {
                sources.push(css.clone());
            }
        }
        for (scope, css) in &self.adopted_sheets {
            if let Some(host) = scope {
                if css.trim().is_empty() {
                    continue;
                }
                if let Some((_, root)) = doc.shadow_roots.iter().find(|(h, _)| h == &host) {
                    shadow_sources.push((css.clone(), *root));
                }
            }
        }
        (sources, shadow_sources)
    }

    /// Brings computed styles up to date after DOM changes: a targeted restyle
    /// when only nodes changed, the full cascade when sheets changed.
    /// Copies the default framebuffer of every WebGL canvas drawn to since
    /// the last copy into `canvas_images`.
    pub fn flush_gl_canvases(&mut self) {
        if self.gl_pending.is_empty() {
            return;
        }
        let pending: Vec<NodeId> = self.gl_pending.drain().collect();
        for node in pending {
            let Some(gl) = self.gl_canvases.get(&node).cloned() else { continue };
            let Ok(g) = gl.try_borrow() else {
                self.gl_pending.insert(node);
                continue;
            };
            let (w, h, pixels) = (g.drawing_buffer_width(), g.drawing_buffer_height(), g.default_framebuffer_pixels());
            drop(g);
            let image = veyra_paint::images::Image::from_rgba(w as usize, h as usize, pixels);
            self.canvas_images.insert(node, std::sync::Arc::new(image));
        }
    }

    /// Advances CSS transitions by one frame: queues every node whose
    /// displayed value can change into the normal dirty-subtree restyle path,
    /// so transitions reuse the same layout, damage and paint machinery as any
    /// other style change. Returns pending transition events for dispatch.
    pub fn tick_transitions(&mut self) -> (bool, Vec<veyra_css::cascade::TransitionEvent>) {
        let now = std::time::Instant::now();
        let nodes = self.styles.rendering_transition_nodes(now);
        let events = self.styles.advance_transitions(now);
        let mut render = false;
        for node in nodes {
            if self.doc.is_in_document(node) {
                self.dirty_nodes.insert(node);
                self.element_only.remove(&node);
                render = true;
            }
        }
        if render {
            self.mutation_seq = self.mutation_seq.wrapping_add(1);
            self.dirty = true;
            self.transition_layout_frame = true;
        }
        (render, events)
    }

    /// Recomputes transitioned values for a style read without consuming the
    /// event queue; the frame loop dispatches the events on its next turn.
    pub fn render_transitions_now(&mut self) {
        let now = std::time::Instant::now();
        let nodes = self.styles.rendering_transition_nodes(now);
        let mut render = false;
        for node in nodes {
            if self.doc.is_in_document(node) {
                self.dirty_nodes.insert(node);
                self.element_only.remove(&node);
                render = true;
            }
        }
        if render {
            self.mutation_seq = self.mutation_seq.wrapping_add(1);
            self.dirty = true;
            self.transition_layout_frame = true;
        }
    }

    pub fn tick_animations(&mut self) -> (bool, Vec<veyra_css::cascade::AnimationEvent>) {
        let now = std::time::Instant::now();
        let nodes = self.styles.rendering_animation_nodes(now);
        let events = self.styles.advance_animations(now);
        let mut render = false;
        for node in nodes {
            if self.doc.is_in_document(node) {
                self.dirty_nodes.insert(node);
                self.element_only.remove(&node);
                render = true;
            }
        }
        if render {
            self.mutation_seq = self.mutation_seq.wrapping_add(1);
            self.dirty = true;
            self.transition_layout_frame = true;
        }
        (render, events)
    }

    /// Refreshes animated computed values for a style read without consuming
    /// the animation event queue.
    pub fn render_animations_now(&mut self) {
        let now = std::time::Instant::now();
        let nodes = self.styles.rendering_animation_nodes(now);
        let mut render = false;
        for node in nodes {
            if self.doc.is_in_document(node) {
                self.dirty_nodes.insert(node);
                self.element_only.remove(&node);
                render = true;
            }
        }
        if render {
            self.mutation_seq = self.mutation_seq.wrapping_add(1);
            self.dirty = true;
            self.transition_layout_frame = true;
        }
    }

    /// Sets the page scroll offset. On pages that use anchor positioning, the
    /// layout is marked stale so anchored boxes follow their anchors.
    pub fn set_scroll_offset(&mut self, p: Point) {
        self.scroll = p;
        if self.styles.uses_anchor_positioning() {
            self.geom_epoch += 1;
            self.layout_full = true;
            self.dirty = true;
            self.layout_key = None;
        }
    }

    /// Updates live scroll offsets in the style engine's timeline geometry
    /// and marks animated targets dirty when a scroll-driven timeline moved.
    pub fn notify_timeline_scroll(
        &mut self,
        root: Option<Point>,
        node: Option<(NodeId, Point)>,
    ) -> bool {
        let mut changed = false;
        if let Some(p) = root {
            changed |= self.styles.set_root_scroll(p);
        }
        if let Some((n, p)) = node {
            changed |= self.styles.set_node_scroll(n, p);
        }
        if !changed {
            return false;
        }
        let targets = self.styles.scroll_timeline_animation_nodes();
        for n in &targets {
            self.mark_style_dirty(*n);
        }
        !targets.is_empty()
    }

    pub fn restyle_dirty(&mut self) {
        if self.styles_seq == self.mutation_seq {
            return;
        }
        if self.doc_sheets_dirty && !self.full_restyle && !self.update_document_sheets() {
            if std::env::var_os("VEYRA_DEBUG_LOAD").is_some() {
                eprintln!("[restyle] document sheet change needs the full cascade");
            }
            self.full_restyle = true;
        }
        self.doc_sheets_dirty = false;
        if self.sheets_dirty && !self.full_restyle && !self.update_scoped_sheets() {
            self.full_restyle = true;
        }
        self.sheets_dirty = false;
        let restyle_started = std::time::Instant::now();
        let mut frame_scans = 0u64;
        let mut frame_allocs = 0u64;
        let mut frame_roots = 0u64;
        // A node whose ancestor is also queued is restyled with it. Scripts
        // that build a table or list insert hundreds of rows under one
        // parent; they collapse to that parent's subtree here instead of
        // restyling the whole document (IANA's DataTables, Dawn's theme).
        let mut nodes = std::mem::take(&mut self.restyle_nodes_buf);
        nodes.clear();
        if !self.full_restyle {
            for &n in &self.dirty_nodes {
                let mut cur = self.doc.parent(n);
                let mut covered = false;
                while let Some(p) = cur {
                    // An element-only restyle does not cover its subtree.
                    if self.dirty_nodes.contains(&p) && !self.element_only.contains(&p) {
                        covered = true;
                        break;
                    }
                    cur = self.doc.parent(p);
                }
                if !covered {
                    if nodes.len() == nodes.capacity() {
                        frame_allocs += 1;
                    }
                    nodes.push(n);
                }
            }
        }
        if self.full_restyle || nodes.len() > 256 {
            if std::env::var_os("VEYRA_DEBUG_DIRTY").is_some() || std::env::var_os("VEYRA_DEBUG_LOAD").is_some() {
                eprintln!(
                    "[restyle] full (flag={} nodes={} subtrees={})",
                    self.full_restyle,
                    self.dirty_nodes.len(),
                    nodes.len()
                );
            }
            let old_styles = self.styles.styles.clone();
            self.restyle_snapshots += old_styles.len() as u64;
            let pending: Vec<NodeId> = self
                .layout_dirty
                .iter()
                .chain(self.flush_dirty.iter())
                .copied()
                .collect();
            self.refresh_styles();
            self.full_restyles += 1;
            let full_elements = self.doc.elements_in_document_order().len() as u64;
            self.restyled_elements += full_elements;
            self.restyled_elements_max = self.restyled_elements_max.max(full_elements);
            self.restyle_frames += 1;
            self.full_restyle_ns += restyle_started.elapsed().as_nanos() as u64;
            self.dirty_nodes.clear();
            self.element_only.clear();
            self.layout_dirty.clear();
            self.flush_dirty.clear();
            self.full_restyle = false;
            // A full restyle replaces the whole style map and clears the
            // dirty roots. Diff old/new computed styles so only nodes whose
            // layout inputs actually changed become roots; a paint-only full
            // restyle keeps boxes current and does not bump the geometry
            // epoch. Pending text/DOM roots are kept as well.
            for (n, old_style) in old_styles.iter() {
                match self.styles.styles.get(n) {
                    Some(new_style)
                        if Rc::ptr_eq(old_style, new_style) || **old_style == **new_style => {}
                    Some(new_style) if old_style.same_layout(new_style) => {}
                    _ => {
                        self.layout_dirty.insert(*n);
                        self.flush_dirty.insert(*n);
                    }
                }
            }
            for n in self.styles.styles.keys() {
                if !old_styles.contains_key(n) {
                    self.layout_dirty.insert(*n);
                    self.flush_dirty.insert(*n);
                }
            }
            for n in pending {
                self.layout_dirty.insert(n);
                self.flush_dirty.insert(n);
            }
            if !self.layout_dirty.is_empty() {
                self.geom_epoch += 1;
                self.layout_full = true;
            }
            self.paint_full = true;
            self.dirty = true;
            self.restyle_nodes_buf = nodes;
            return;
        }
        frame_roots += nodes.len() as u64;
        // `:has()` answers are cached per style pass; this is a new one.
        veyra_dom::selector::clear_has_cache();
        let queued_len = self.dirty_nodes.len();
        self.dirty_nodes.clear();
        let element_only = std::mem::take(&mut self.element_only);
        if std::env::var_os("VEYRA_DEBUG_DIRTY").is_some() {
            eprintln!("[restyle] subtrees={} queued={}", nodes.len(), queued_len);
        }
        let seq = self.mutation_seq;
        // Compare old and new styles so a restyle that only changes pixels
        // keeps the current geometry. Shadow trees are restyled through their
        // hosts in ways this walk does not follow, so they always relayout.
        // (Narrowing this to the dirty roots that actually touch a shadow tree
        // was tried on 2026-12-09 and changed nothing: `relayout_subtree`
        // declined for its own reasons, so the testsite still rebuilt every
        // layout in full. Left as it was rather than carrying an unmeasured
        // branch.)
        let mut geom = false;
        // Only a shadow tree that is still in the document needs the full
        // layout: its content is styled through the host in ways this walk
        // does not follow. `shadow_roots` keeps an entry after its host leaves
        // the document (testsite's Shadow DOM test removes the host it built),
        // and counting that entry forced every later restyle on the page into
        // a full-document layout: 84 of 175 rebuilds in a 4 s wait.
        frame_scans += self.doc.shadow_roots.len() as u64;
        let mut full = self
            .doc
            .shadow_roots
            .keys()
            .any(|host| self.doc.is_in_document(*host));
        let mut patched = std::mem::take(&mut self.restyle_patched_buf);
        patched.clear();
        let mut snapshots = std::mem::take(&mut self.restyle_snapshots_buf);
        snapshots.clear();
        let mut stack = std::mem::take(&mut self.restyle_stack_buf);
        stack.clear();
        let mut node_patch = std::mem::take(&mut self.restyle_patch_buf);
        node_patch.clear();
        let mut node_changed = std::mem::take(&mut self.restyle_changed_buf);
        node_changed.clear();
        let dbg_t = std::env::var_os("VEYRA_DEBUG_PUMP").is_some().then(std::time::Instant::now);
        let (mut t_snap, mut t_restyle, mut t_cmp) = (std::time::Duration::ZERO, std::time::Duration::ZERO, std::time::Duration::ZERO);
        let mut restyled_elements = 0usize;
        let dbg_counts = std::env::var_os("VEYRA_DEBUG_COUNTS").is_some();
        if dbg_counts {
            let roots: Vec<String> = nodes
                .iter()
                .map(|n| format!("<{}{}>", self.doc.tag_name(*n), self.doc.attr(*n, "id").map(|v| format!("#{v}")).unwrap_or_default()))
                .collect();
            eprintln!("[frame] restyle roots={} {}", nodes.len(), roots.join(","));
        }
        for &node in &nodes {
            // A text node has no style of its own: its characters are laid out
            // in its parent element, so that element is the dirty root for
            // layout. Without this a text edit (`textContent = ...`) or an
            // added text node marked only the text node, the restyle found
            // nothing to do and the rebuild fell back to a full document
            // layout: most of testsite's remaining full layouts.
            if !self.doc.is_element(node) {
                if let Some(parent) = self.doc.parent(node) {
                    if self.doc.is_element(parent) {
                        self.layout_dirty.insert(parent);
                        self.flush_dirty.insert(parent);
                    }
                }
            }
            let ts = std::time::Instant::now();
            snapshots.clear();
            let elem_only_root = element_only.contains(&node);
            let has_snapshot = if elem_only_root {
                self.style_snapshot_self(node, &mut snapshots, &mut frame_allocs);
                true
            } else {
                self.style_snapshot(node, &mut snapshots, &mut stack, &mut frame_allocs)
            };
            t_snap += ts.elapsed();
            restyled_elements += snapshots.len();
            self.restyle_snapshots += snapshots.len() as u64;
            if !has_snapshot {
                if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                    eprintln!(
                        "[damage] full: no style snapshot for {node:?} <{}> id={:?} class={:?}",
                        self.doc.tag_name(node),
                        self.doc.attr(node, "id"),
                        self.doc.attr(node, "class")
                    );
                }
                geom = true;
                full = true;
            }
            let ts = std::time::Instant::now();
            let DomState { styles, doc, .. } = self;
            if elem_only_root {
                styles.restyle_element(doc, node);
            } else {
                styles.restyle_subtree(doc, node);
            }
            t_restyle += ts.elapsed();
            let ts = std::time::Instant::now();
            if has_snapshot {
                node_patch.clear();
                node_changed.clear();
                if self.paint_only_change(&snapshots, &mut node_patch, &mut node_changed) {
                    if patched.len() + node_patch.len() > patched.capacity() {
                        frame_allocs += 1;
                    }
                    patched.extend_from_slice(&node_patch);
                } else {
                    // Even when the batch needs a relayout, every element whose
                    // style changed still has to be repainted, so its box goes
                    // into the damage set.
                    if patched.len() + node_changed.len() > patched.capacity() {
                        frame_allocs += 1;
                    }
                    patched.extend_from_slice(&node_changed);
                    self.layout_dirty.extend(node_changed.iter().copied());
                    self.flush_dirty.extend(node_changed.iter().copied());
                    geom = true;
                    // Rectangle damage can only describe moved boxes. A change
                    // to stacking, a transform or the box's positioning
                    // repaints where no rect says it should, and a changed
                    // ::before/::after has no box entry at all: those need a
                    // full repaint.
                    use veyra_css::cascade::PseudoElement;
                    for snap in &snapshots {
                        if let (Some(old), Some(new)) = (&snap.style, self.styles.styles.get(&snap.node)) {
                            if !Rc::ptr_eq(old, new)
                                && (old.z_index != new.z_index
                                    || old.transform != new.transform
                                    || old.position != new.position
                                    // Clipping and hiding remove pixels from
                                    // where no moved box says to repaint, and
                                    // opacity changes what mixes beneath a box.
                                    || old.overflow_x != new.overflow_x
                                    || old.overflow_y != new.overflow_y
                                    || old.clip_hidden != new.clip_hidden
                                    || old.opacity != new.opacity
                                    || old.visibility != new.visibility)
                            {
                                if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                                    let mut which: Vec<&str> = Vec::new();
                                    if old.z_index != new.z_index { which.push("z-index"); }
                                    if old.transform != new.transform { which.push("transform"); }
                                    if old.position != new.position { which.push("position"); }
                                    if old.overflow_x != new.overflow_x || old.overflow_y != new.overflow_y { which.push("overflow"); }
                                    if old.clip_hidden != new.clip_hidden { which.push("clip"); }
                                    if old.opacity != new.opacity { which.push("opacity"); }
                                    if old.visibility != new.visibility { which.push("visibility"); }
                                    eprintln!(
                                        "[damage] full: {} changed on <{}> id={:?} class={:?} (root {node:?})",
                                        which.join(","),
                                        self.doc.tag_name(snap.node),
                                        self.doc.attr(snap.node, "id"),
                                        self.doc.attr(snap.node, "class"),
                                    );
                                }
                                full = true;
                            }
                        }
                        let same = |a: &Option<Rc<veyra_css::ComputedStyle>>, b: Option<&Rc<veyra_css::ComputedStyle>>| match (a, b) {
                            (None, None) => true,
                            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || **a == **b,
                            _ => false,
                        };
                        if !same(&snap.before, self.styles.pseudo.get(&(snap.node, PseudoElement::Before)))
                            || !same(&snap.after, self.styles.pseudo.get(&(snap.node, PseudoElement::After)))
                            || !same(&snap.marker, self.styles.pseudo.get(&(snap.node, PseudoElement::Marker)))
                        {
                            if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                                eprintln!(
                                    "[damage] full: pseudo box changed on <{}> id={:?} class={:?} before={} after={} marker={} (root {node:?})",
                                    self.doc.tag_name(snap.node),
                                    self.doc.attr(snap.node, "id"),
                                    self.doc.attr(snap.node, "class"),
                                    !same(&snap.before, self.styles.pseudo.get(&(snap.node, PseudoElement::Before))),
                                    !same(&snap.after, self.styles.pseudo.get(&(snap.node, PseudoElement::After))),
                                    !same(&snap.marker, self.styles.pseudo.get(&(snap.node, PseudoElement::Marker))),
                                );
                            }
                            full = true;
                        }
                    }
                }
            }
            t_cmp += ts.elapsed();
        }
        if dbg_counts {
            eprintln!("[frame] restyled elements={restyled_elements} full={full} geom={geom}");
        }
        if let Some(t) = dbg_t {
            if t.elapsed() > std::time::Duration::from_millis(10) {
                eprintln!(
                    "RESTYLE total={:?} snapshot={t_snap:?} restyle={t_restyle:?} compare={t_cmp:?} elements={restyled_elements} geom={geom} full={full}",
                    t.elapsed()
                );
            }
        }
        if full {
            self.paint_full = true;
        }
        if geom {
            self.geom_epoch += 1;
            if self.quick_style_pending {
                self.quick_childlist_ok = false;
                self.quick_childlist_roots.clear();
            }
            // `full` here means the changed styles need a full repaint (a
            // transform, opacity, stacking, position or pseudo-element change
            // can move pixels outside the changed box). It does not mean the
            // whole document must be laid out again: the changed nodes are in
            // `layout_dirty`, and the incremental pass relayouts their
            // subtrees (or declines and page.rs falls back to a full layout
            // when a change really does reach the whole tree). Setting
            // `layout_full` here made every player UI update (a transform
            // animation or a pseudo-element appearing) pay a full-document
            // layout on a 10,000-element page.
            // A changed element with no box of its own (an SVG's contents) is
            // repainted through the nearest ancestor box, which the paint pass
            // resolves from these ids.
            self.paint_patch.extend(patched.iter().copied());
        } else {
            self.paint_patch.extend(patched.iter().copied());
        }
        self.quick_style_pending = false;
        self.restyle_patched_buf = patched;
        self.restyle_snapshots_buf = snapshots;
        self.restyle_stack_buf = stack;
        self.restyle_patch_buf = node_patch;
        self.restyle_changed_buf = node_changed;
        self.restyle_nodes_buf = nodes;
        self.styles_seq = seq;
        self.subtree_restyles += 1;
        self.restyled_elements += restyled_elements as u64;
        self.restyled_elements_max = self.restyled_elements_max.max(restyled_elements as u64);
        self.restyled_elements_incremental_max = self
            .restyled_elements_incremental_max
            .max(restyled_elements as u64);
        self.restyle_frames += 1;
        self.style_frame_allocs += frame_allocs;
        self.style_frame_allocs_max = self.style_frame_allocs_max.max(frame_allocs);
        self.style_map_scans += frame_scans;
        self.style_map_scans_max = self.style_map_scans_max.max(frame_scans);
        self.style_restyle_roots += frame_roots;
        self.style_restyle_roots_max = self.style_restyle_roots_max.max(frame_roots);
        let restyle_total = restyle_started.elapsed();
        let restyle_total_ns = restyle_total.as_nanos() as u64;
        if veyra_layout::layout::profile_on() {
            eprintln!(
                "PROF restyle_dirty total_ns={} snapshot_ns={} recalc_ns={} compare_ns={} elements={} full={} geom={}",
                restyle_total_ns,
                t_snap.as_nanos() as u64,
                t_restyle.as_nanos() as u64,
                t_cmp.as_nanos() as u64,
                restyled_elements,
                full,
                geom
            );
        }
        self.subtree_restyle_ns += restyle_total_ns;
    }

    /// Styles of `node` alone, for an element-only restyle that never walks
    /// its descendants. Walking the whole subtree just to list elements the
    /// restyle will not touch was most of the per-frame snapshot cost on a
    /// growing table.
    fn style_snapshot_self(
        &self,
        node: NodeId,
        out: &mut Vec<StyleSnap>,
        allocs: &mut u64,
    ) {
        use veyra_css::cascade::PseudoElement;
        if !self.doc.is_element(node) {
            return;
        }
        if out.len() == out.capacity() {
            *allocs += 1;
        }
        out.push(StyleSnap {
            node,
            style: self.styles.styles.get(&node).cloned(),
            before: self.styles.pseudo.get(&(node, PseudoElement::Before)).cloned(),
            after: self.styles.pseudo.get(&(node, PseudoElement::After)).cloned(),
            marker: self.styles.pseudo.get(&(node, PseudoElement::Marker)).cloned(),
        });
    }

    /// Styles of `node`'s element subtree (with `::before`/`::after`), or
    /// None when it is too large to be worth comparing or holds SVG, whose
    /// paint data is resolved at layout time.
    fn style_snapshot(
        &self,
        node: NodeId,
        out: &mut Vec<StyleSnap>,
        stack: &mut Vec<NodeId>,
        allocs: &mut u64,
    ) -> bool {
        use veyra_css::cascade::PseudoElement;
        stack.clear();
        if stack.len() == stack.capacity() {
            *allocs += 1;
        }
        stack.push(node);
        while let Some(n) = stack.pop() {
            if !self.doc.is_element(n) {
                continue;
            }
            if out.len() >= 2000 {
                return false;
            }
            if out.len() == out.capacity() {
                *allocs += 1;
            }
            out.push(StyleSnap {
                node: n,
                style: self.styles.styles.get(&n).cloned(),
                before: self.styles.pseudo.get(&(n, PseudoElement::Before)).cloned(),
                after: self.styles.pseudo.get(&(n, PseudoElement::After)).cloned(),
                marker: self.styles.pseudo.get(&(n, PseudoElement::Marker)).cloned(),
            });
            for &child in self.doc.children(n) {
                if stack.len() == stack.capacity() {
                    *allocs += 1;
                }
                stack.push(child);
            }
        }
        true
    }

    /// True when every restyled element of `snapshot` kept its layout; the
    /// ones whose pixels changed are added to `patched`.
    fn paint_only_change(
        &mut self,
        snapshot: &[StyleSnap],
        patched: &mut Vec<NodeId>,
        changed: &mut Vec<NodeId>,
    ) -> bool {
        use veyra_css::cascade::PseudoElement;
        fn same(a: &Option<Rc<veyra_css::ComputedStyle>>, b: Option<&Rc<veyra_css::ComputedStyle>>) -> bool {
            match (a, b) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b) || **a == **b,
                _ => false,
            }
        }
        let mut transform_nodes: Vec<NodeId> = Vec::new();
        for snap in snapshot {
            let new = self.styles.styles.get(&snap.node);
            match (&snap.style, new) {
                (Some(old), Some(new)) => {
                    if !Rc::ptr_eq(old, new) {
                        if !old.same_layout(new) {
                            // A transform changes only derived geometry: the
                            // layout boxes are the same, so pending transform
                            // changes must not force a geometry flush. Keep
                            // the node in `transform_dirty` and apply it to
                            // derived boxes lazily on reads (or before paint).
                            if old.transform != new.transform
                                || old.transform_origin != new.transform_origin
                            {
                                let mut normalized = (**old).clone();
                                normalized.transform = new.transform.clone();
                                Rc::make_mut(&mut normalized.extras).transform_functions = new.transform_functions.clone();
                                normalized.transform_origin = new.transform_origin;
                                if normalized.same_layout(new) {
                                    transform_nodes.push(snap.node);
                                    patched.push(snap.node);
                                    continue;
                                }
                            }
                            changed.extend(transform_nodes.drain(..));
                            changed.push(snap.node);
                            if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                                eprintln!(
                                    "[damage] layout-affecting change on <{}> id={:?} class={:?} style={:?} -> {:?}",
                                    self.doc.tag_name(snap.node),
                                    self.doc.attr(snap.node, "id"),
                                    self.doc.attr(snap.node, "class"),
                                    self.doc.attr(snap.node, "style"),
                                    self.doc.attr(snap.node, "hidden")
                                );
                            }
                            return false;
                        }
                        patched.push(snap.node);
                    }
                }
                (None, None) => {}
                _ => {
                    changed.extend(transform_nodes.drain(..));
                    changed.push(snap.node);
                    return false;
                }
            }
            let before_changed = !same(&snap.before, self.styles.pseudo.get(&(snap.node, PseudoElement::Before)));
            let after_changed = !same(&snap.after, self.styles.pseudo.get(&(snap.node, PseudoElement::After)));
            let marker_changed = !same(&snap.marker, self.styles.pseudo.get(&(snap.node, PseudoElement::Marker)));
            if before_changed || after_changed || marker_changed {
                // A pseudo-element box belongs to this element's subtree, so
                // the element is dirty for layout. Without this push the batch
                // had no dirty root at all and the rebuild fell back to a
                // full-document layout: 18 of testsite's 178 rebuilds in a
                // 4 s wait (its generated-content / counter changes).
                if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                    eprintln!(
                        "[damage] pseudo changed on <{}> id={:?} class={:?} before={} after={} marker={}",
                        self.doc.tag_name(snap.node),
                        self.doc.attr(snap.node, "id"),
                        self.doc.attr(snap.node, "class"),
                        before_changed,
                        after_changed,
                        marker_changed,
                    );
                }
                changed.extend(transform_nodes.drain(..));
                changed.push(snap.node);
                return false;
            }
        }
        if !transform_nodes.is_empty() {
            // A transform can move pixels outside the box's old rect, so the
            // paint pass needs the full-damage path even though layout does not.
            self.paint_full = true;
            for n in transform_nodes {
                self.transform_dirty.insert(n);
            }
        }
        true
    }

    /// A document stylesheet changed. When it is an append or a single
    /// sheet's edit, parse only that sheet and queue the elements its new or
    /// removed rules can match; returns false when the full cascade is
    /// needed. CSS-in-JS libraries add a `<style>` (or a rule) per component
    /// as the page renders, and every one of them used to restyle the whole
    /// document.
    fn update_document_sheets(&mut self) -> bool {
        let (sources, _) = self.style_sources();
        let Some((old_sources, old_shadow)) = self.style_sources_cache.clone() else {
            return false;
        };
        if old_sources == sources {
            return true;
        }
        let base = self.base.clone();
        let Some(keys) = self.styles.update_document_sheets(&old_sources, &sources, &base) else {
            return false;
        };
        // The engine's sheets now match `sources`; record that before any
        // fallback so a full restyle does not re-parse them again.
        self.style_sources_cache = Some((sources, old_shadow));
        let keys: Vec<veyra_css::InvalidationKey> = {
            let mut set: Vec<veyra_css::InvalidationKey> = Vec::new();
            for k in keys {
                if !set.contains(&k) {
                    set.push(k);
                }
            }
            set
        };
        if keys.is_empty() {
            return true;
        }
        let mut hits = 0usize;
        for n in self.doc.elements_in_document_order() {
            if keys.iter().any(|k| k.matches(&self.doc, n)) {
                hits += 1;
                if hits > 256 {
                    return false;
                }
                // Siblings too: the new rule may be the target of `+`/`~`.
                let scope = self.doc.parent(n).unwrap_or(n);
                self.element_only.remove(&scope);
                self.dirty_nodes.insert(scope);
            }
        }
        true
    }

    /// A `<style>` inside a shadow tree changed. When the document's own
    /// sheets are as they were, re-parse only the shadow scopes whose sheets
    /// differ and queue their hosts for a subtree restyle. Web-component pages
    /// (lit, Stencil) render hundreds of shadow `<style>`s; treating each as a
    /// document stylesheet change restyled the whole page every time.
    /// Returns false when a full restyle is needed instead.
    fn update_scoped_sheets(&mut self) -> bool {
        let (sources, shadow_sources) = self.style_sources();
        let Some((old_sources, old_shadow)) = self.style_sources_cache.as_ref() else {
            return false;
        };
        if old_sources != &sources {
            return false;
        }
        let group = |list: &[(String, NodeId)]| {
            let mut map: HashMap<NodeId, Vec<String>> = HashMap::new();
            for (css, root) in list {
                map.entry(*root).or_default().push(css.clone());
            }
            map
        };
        let old_map = group(old_shadow);
        let new_map = group(&shadow_sources);
        let mut changed: Vec<NodeId> = old_map
            .keys()
            .chain(new_map.keys())
            .copied()
            .filter(|r| old_map.get(r) != new_map.get(r))
            .collect();
        changed.sort_by_key(|n| n.0);
        changed.dedup();
        let base = self.base.clone();
        for root in &changed {
            let sheets = new_map.get(root).cloned().unwrap_or_default();
            self.styles.replace_scoped_sheets(*root, &sheets, &base);
            if let Some((host, _)) = self.doc.shadow_roots.iter().find(|(_, r)| *r == root) {
                self.element_only.remove(host);
                self.dirty_nodes.insert(*host);
            }
        }
        self.style_sources_cache = Some((sources, shadow_sources));
        true
    }

    /// Rebuilds the computed style cache from the current DOM. Safe to call
    /// mid-turn: callers that query computed style use it to invalidate.
    /// Author sheets are re-parsed only when the style sources changed, so
    /// pages that dynamically insert or edit `<style>` still see the new rules
    /// without paying for a re-parse on every restyle.
    /// Full style pass from the current sources (re-parsing only sheets that
    /// changed), clearing every pending incremental restyle.
    pub fn restyle_all(&mut self) {
        self.refresh_styles();
        self.dirty_nodes.clear();
        self.element_only.clear();
        self.full_restyle = false;
        self.sheets_dirty = false;
        self.doc_sheets_dirty = false;
    }

    pub fn refresh_styles(&mut self) {
        let seq = self.mutation_seq;
        let (sources, shadow_sources) = self.style_sources();
        if self.style_sources_cache.as_ref().map(|(a, b)| a != &sources || b != &shadow_sources).unwrap_or(true) {
            let base = self.base.clone();
            self.styles.clear_author_sheets();
            for css in &sources {
                if !css.trim().is_empty() {
                    self.styles.add_stylesheet(css, &base);
                }
            }
            for (css, root) in &shadow_sources {
                if !css.trim().is_empty() {
                    self.styles.add_stylesheet_scoped(css, &base, *root);
                }
            }
            self.style_sources_cache = Some((sources, shadow_sources));
        }
        {
            let DomState { styles, doc, .. } = self;
            styles.compute(doc);
        }
        self.styles_seq = seq;
    }

    /// False for mutations that cannot change any style, box or pixel:
    /// attribute or text changes on nodes outside the document, and changes
    /// to non-presentational attributes no loaded selector or `attr()` reads.
    fn mutation_can_affect_rendering(&mut self, m: &Mutation) -> bool {
        match m.kind {
            "attributes" | "characterData" => {
                if !self.doc.is_in_document(m.target) {
                    return false;
                }
            }
            _ => return true,
        }
        let Some(name) = m.attribute.as_deref() else { return true };
        let name = name.to_ascii_lowercase();
        let inert_kind = name == "title"
            || name == "role"
            || name.starts_with("aria-")
            || name.starts_with("data-")
            || (name.starts_with("on") && name.len() > 2)
            || name.starts_with("js")
            || matches!(
                name.as_str(),
                "tabindex" | "target" | "download" | "ping" | "nonce" | "integrity" | "crossorigin"
                    | "referrerpolicy" | "loading" | "decoding" | "fetchpriority" | "autocomplete"
                    | "autocorrect" | "autocapitalize" | "spellcheck" | "translate" | "draggable"
                    | "accesskey" | "enterkeyhint" | "inputmode" | "itemprop" | "itemscope"
                    | "itemtype" | "itemid" | "itemref" | "elementtiming" | "aria"
            );
        if !inert_kind {
            return true;
        }
        let fp = self.styles.sheets_fingerprint();
        let stale = self.referenced_attrs.as_ref().map(|(f, _)| *f != fp).unwrap_or(true);
        if stale {
            let set = self.styles.referenced_attributes();
            self.referenced_attrs = Some((fp, set));
        }
        self.referenced_attrs.as_ref().map(|(_, set)| set.contains(&name)).unwrap_or(true)
    }

    pub fn note_mutation(&mut self, m: Mutation) {
        // Slot assignment is a function of the light children (including
        // their `slot` attributes), the slots present in the shadow tree, and
        // their `name` attributes. Recompute it before anything reads the
        // flattened tree; layout, style scoping and assignedNodes all do.
        self.doc.distribute_slots();
        // The style engine stores each element's memo key. An attribute can
        // change the element's own key and every key below it, and a child list
        // change can move a child's structural position, so both have to be
        // dropped before the next restyle reads them.
        match m.kind {
            "attributes" => self.styles.invalidate_keys(&self.doc, m.target),
            "childList" => {
                self.styles.invalidate_child_keys(&self.doc, m.target);
                for n in m.added.iter().chain(m.removed.iter()) {
                    self.styles.invalidate_keys(&self.doc, *n);
                }
            }
            _ => {}
        }
        if std::env::var_os("VEYRA_DEBUG_DIRTY").is_some() {
            eprintln!(
                "[dirty] {} <{}> attr={:?} +{} -{}",
                m.kind,
                self.doc.tag_name(m.target),
                m.attribute,
                m.added.len(),
                m.removed.len()
            );
        }
        if !self.mutation_can_affect_rendering(&m) {
            // Scripts set `title`, `aria-*` and `data-*` attributes on many
            // elements while reading layout geometry; marking the page dirty
            // for those forced a full relayout per geometry read (Wikipedia
            // spent a minute in this loop). Observers still see the record.
            self.garbage_hint = self.garbage_hint.saturating_add(1 + m.removed.len());
            let old_value = self.next_old_value.take();
            if !self.observers.is_empty() {
                self.queue_mutation_record(m, old_value);
            }
            return;
        }
        self.dirty = true;
        let scoped_child_list = m.kind == "childList"
            && !self.styles.child_change_position_sensitive(&self.doc, m.target);
        // Attributes whose only effect on rendering is through selectors and
        // the inline style are judged by the restyle that follows (which bumps
        // the epoch unless the new styles are paint-only); anything else can
        // move boxes directly.
        let style_only = m.kind == "attributes"
            && m.attribute.as_deref().map(|a| {
                let a = a.to_ascii_lowercase();
                matches!(a.as_str(), "class" | "style" | "id" | "hidden" | "title" | "role")
                    || a.starts_with("aria-")
                    || a.starts_with("data-")
            }).unwrap_or(false);
        if style_only {
            self.quick_style_pending = true;
        }
        if !style_only {
            self.geom_epoch += 1;
            if m.kind == "childList"
                && self.doc.is_element(m.target)
                && m.added.iter().chain(m.removed.iter()).all(|n| self.doc.is_element(*n))
            {
                if self.quick_childlist_ok {
                    self.quick_childlist_roots.insert(m.target);
                }
            } else {
                self.quick_childlist_ok = false;
                self.quick_childlist_roots.clear();
            }
            // Non-style attributes can move boxes without changing computed
            // style (an image's width, an input's size). Queue their target
            // for the incremental reflow so the geometry-read flush can try a
            // subtree reflow instead of a full document layout when no style
            // snapshot points at the dirty box.
            if m.kind == "attributes" && self.doc.is_element(m.target) {
                self.flush_dirty.insert(m.target);
            }
        }
        // The style/layout generation: geometry reads re-run layout only
        // when this moved, so inert mutations above leave it alone.
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        // A change to a `<style>` element (or to a node that added/removed
        // one) alters the author cascade: every element may be affected. So
        // does editing the text inside one, which arrives as a mutation on the
        // text node rather than the element.
        let mut affects_sheets = self.doc.tag_name(m.target) == "style";
        if !affects_sheets {
            affects_sheets = self
                .doc
                .parent(m.target)
                .map(|parent| self.doc.tag_name(parent) == "style")
                .unwrap_or(false);
        }
        if !affects_sheets {
            affects_sheets = m
                .added
                .iter()
                .chain(m.removed.iter())
                .any(|n| self.doc.tag_name(*n) == "style");
        }
        // A `<link>` appearing, disappearing or changing its attributes makes
        // the stylesheet link set stale. Recording it here lets the pump re-read
        // the links instead of walking every element on every frame.
        if !self.css_links_dirty {
            let tag = self.doc.tag_name(m.target);
            if tag == "link"
                || m.added
                    .iter()
                    .chain(m.removed.iter())
                    .any(|n| self.doc.tag_name(*n) == "link")
            {
                self.css_links_dirty = true;
            }
        }
        if affects_sheets && self.doc.is_in_shadow(m.target) {            // Only that shadow tree's cascade changed (see
            // `update_scoped_sheets`); the target's host restyles with it.
            self.sheets_dirty = true;
        } else if affects_sheets {
            self.doc_sheets_dirty = true;
        } else if self.dirty_nodes.len() < DIRTY_QUEUE_MAX {
            if scoped_child_list {
                // Adding/removing a child cannot change existing siblings, so
                // restyle only the parent itself and the added subtrees.
                self.dirty_nodes.insert(m.target);
                self.element_only.insert(m.target);
            } else {
                self.element_only.remove(&m.target);
                self.dirty_nodes.insert(m.target);
            }
            if m.kind == "childList" && !m.removed.is_empty() && self.doc.is_element(m.target) {
                // The removed node itself is detached and has no box. The
                // surviving parent is the connected box whose size or sibling
                // positions can change, so keep it as a layout root.
                self.layout_dirty.insert(m.target);
                self.flush_dirty.insert(m.target);
            }
            for n in m.added.iter().chain(m.removed.iter()) {
                if m.kind == "childList" {
                    // A newly attached subtree must be restyled in full, even
                    // if it was only element-only dirty while detached.
                    self.element_only.remove(n);
                }
                self.dirty_nodes.insert(*n);
            }
            // A text node has no style of its own, so the restyle cannot see
            // changed text by comparing styles, and a queued text node is
            // dropped from the restyle when its parent is queued too. Mark the
            // parent element dirty for layout here: a text edit or a
            // textContent swap then reflows the block that holds the text
            // instead of the whole document. This was 17 of testsite's 22
            // full layouts in a 4 s wait (`#frames` text every 10 frames).
            for n in std::iter::once(m.target)
                .chain(m.added.iter().copied())
                .chain(m.removed.iter().copied())
            {
                if self.doc.is_element(n) {
                    continue;
                }
                if let Some(parent) = self.doc.parent(n) {
                    if self.doc.is_element(parent) {
                        self.layout_dirty.insert(parent);
                        self.flush_dirty.insert(parent);
                    }
                }
            }
        } else {
            self.full_restyle = true;
            if m.kind == "childList" && !m.removed.is_empty() && self.doc.is_element(m.target) {
                self.layout_dirty.insert(m.target);
                self.flush_dirty.insert(m.target);
            }
            // Text edits do not change computed styles, so the full-restyle
            // style diff cannot see them. Keep their parent as a layout root.
            for n in std::iter::once(m.target)
                .chain(m.added.iter().copied())
                .chain(m.removed.iter().copied())
            {
                if self.doc.is_element(n) {
                    continue;
                }
                if let Some(parent) = self.doc.parent(n) {
                    if self.doc.is_element(parent) {
                        self.layout_dirty.insert(parent);
                        self.flush_dirty.insert(parent);
                    }
                }
            }
        }
        self.garbage_hint = self.garbage_hint.saturating_add(1 + m.removed.len());
        let old_value = self.next_old_value.take();
        if !self.observers.is_empty() {
            self.queue_mutation_record(m, old_value);
        }
    }

    /// Queues `m` for every observer interested in it: the target or (with
    /// `subtree`) an ancestor is observed, with the record's type enabled,
    /// and an attribute name in `attributeFilter` when there is one.
    fn queue_mutation_record(&mut self, m: Mutation, old_value: Option<String>) {
        let mut ancestors = Vec::new();
        let mut cur = self.doc.parent(m.target);
        while let Some(p) = cur {
            ancestors.push(p);
            if ancestors.len() > 4096 {
                break;
            }
            cur = self.doc.parent(p).or_else(|| self.doc.host_of(p));
        }
        let mut seen: Vec<u64> = Vec::new();
        let mut queued = false;
        for obs in &self.observers {
            if seen.contains(&obs.id) {
                continue;
            }
            let on_target = obs.target == m.target || (obs.subtree && ancestors.contains(&obs.target));
            if !on_target {
                continue;
            }
            let wanted = match m.kind {
                "childList" => obs.child_list,
                "attributes" => {
                    obs.attributes
                        && match (&obs.attribute_filter, &m.attribute) {
                            (Some(filter), Some(name)) => filter.iter().any(|f| f == name),
                            _ => true,
                        }
                }
                "characterData" => obs.character_data,
                _ => false,
            };
            if !wanted {
                continue;
            }
            let keep_old = match m.kind {
                "attributes" => obs.attribute_old_value,
                "characterData" => obs.character_data_old_value,
                _ => false,
            };
            seen.push(obs.id);
            let queue = self.observer_queues.entry(obs.id).or_default();
            if queue.len() < 10_000 {
                queue.push(QueuedRecord {
                    mutation: m.clone(),
                    old_value: if keep_old { old_value.clone() } else { None },
                });
                queued = true;
            }
        }
        if queued {
            self.mutation_delivery_pending = true;
        }
    }

    pub fn resolve(&self, reference: &str) -> Url {
        self.base.resolve(reference)
    }

    pub fn node_tag(&self, node: NodeId) -> String {
        self.doc.tag_name(node).to_string()
    }

    pub fn element_children(&self, node: NodeId) -> Vec<NodeId> {
        self.doc.children(node).iter().copied().filter(|n| self.doc.is_element(*n)).collect()
    }

    pub fn is_form_field(&self, node: NodeId) -> bool {
        matches!(
            self.doc.tag_name(node),
            "input" | "textarea" | "select" | "button"
        )
    }
}


/// One element's styles before a restyle, for the paint-only check.
pub(crate) struct StyleSnap {
    node: NodeId,
    style: Option<Rc<veyra_css::ComputedStyle>>,
    before: Option<Rc<veyra_css::ComputedStyle>>,
    after: Option<Rc<veyra_css::ComputedStyle>>,
    marker: Option<Rc<veyra_css::ComputedStyle>>,
}
