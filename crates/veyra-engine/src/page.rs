//! A loaded page: networking, HTML/CSS, layout, painting and JavaScript.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use veyra_common::util::{escape_html, header_get};
use veyra_common::{Point, Rect, Size, Url};
use veyra_dom::NodeId;
use veyra_css::style::{BackgroundClip, BackgroundOrigin, BackgroundSize};
use veyra_css::{Position, Visibility};
use veyra_html::parse_document;
use veyra_js::value::define;
use veyra_js::{FetchResponse, Host, Interp, Value};
use veyra_layout::font::ImageInfo;
use veyra_layout::{
    layout_document, layout_document_at, FontSpec, FormControlKind, LayoutBox, LayoutTree, TextMeasure,
};
use veyra_net::{Client, Request, ResourceType, Response};
use veyra_paint::{
    page_background, paint_page, paint_region, Canvas, FixedMode, FontSystem, ImageCache,
    PaintConfig,
};

use crate::bindings;
use crate::event_api::{dispatch_event, dispatch_event_object, fire_event, report_exception};
use crate::state::WINDOW;
use crate::state::DomState;

/// One match of [`Page::find`], in page coordinates (scroll not applied).
///
/// A match can cross inline elements or wrap onto the next line, so it carries
/// one rect per laid-out fragment it covers, in document order. `N of M`
/// counts it once, and every rect is highlighted.
#[derive(Clone, Debug, PartialEq)]
pub struct FindMatch {
    pub rects: Vec<Rect>,
    /// The first element the match starts in, for callers that want a node.
    pub node: Option<NodeId>,
}

impl FindMatch {
    /// The rect every fragment of the match fits in: what the bar scrolls
    /// into view.
    pub fn bounds(&self) -> Rect {
        let mut it = self.rects.iter();
        let Some(first) = it.next() else {
            return Rect::new(0.0, 0.0, 0.0, 0.0);
        };
        let mut out = *first;
        for r in it {
            let x = out.x.min(r.x);
            let y = out.y.min(r.y);
            let right = out.right().max(r.right());
            let bottom = out.bottom().max(r.bottom());
            out = Rect::new(x, y, right - x, bottom - y);
        }
        out
    }
}

/// Highest device-pixel ratio a page will render at. 8.0 covers 500% zoom on
/// a 1.0 display and 400% on a 2.0 one; the shell caps the framebuffer area on
/// top of this and scales whatever is left over.
pub const MAX_DPR: f32 = 8.0;

#[derive(Clone)]
pub struct LoadOptions {
    pub viewport: Size,
    pub scripts: bool,
    pub max_script_bytes: usize,
    /// Device pixels per CSS pixel. 1.0 on an ordinary desktop display;
    /// the shell/Android density on a high-DPI one. Layout stays in CSS px.
    pub dpr: f32,
    /// Profile directory for origin-scoped page storage (IndexedDB). `None`
    /// keeps storage in memory, which is what short-lived probes want.
    pub storage_dir: Option<PathBuf>,
    /// Installed extension roots keyed by ID. `chrome-extension://<id>/…`
    /// documents and their stylesheets, scripts, images and fonts resolve
    /// inside that package and never touch the network client.
    pub extensions: Vec<(String, PathBuf)>,
    /// `web_accessible_resources` per extension ID, copied from the host. A
    /// page may read a package path only when an entry allows it; an
    /// extension's own pages read their package in full.
    pub extensions_war: Vec<(String, Vec<veyra_ext::WebAccessibleResource>)>,
    /// Profile settings. A `veyra://settings` document gets `window.veyra`
    /// wired to this handle, so a control changes the browser's own state.
    pub settings: Option<Rc<RefCell<crate::settings::Settings>>>,
    /// Live extension host for the settings page's extension controls.
    pub extension_host: Option<Rc<RefCell<crate::extensions::ExtensionHost>>>,
    /// User scripts that apply to the next load, already read from disk.
    /// `start_load` filters them by URL and runs them before page scripts.
    pub user_scripts: Vec<crate::settings::UserScript>,
    /// The download list. A `veyra://downloads` document gets
    /// `window.veyra.downloads` wired to this handle.
    pub downloads: Option<Rc<RefCell<crate::downloads::Downloads>>>,
    /// Shared port hub for this browser session. `None` creates a private hub
    /// for a standalone page.
    pub port_hub: Option<std::sync::Arc<crate::worker::PortHub>>,
    /// Shared workers for this browser session. `None` creates a private
    /// registry for a standalone page.
    pub shared_workers: Option<std::sync::Arc<crate::worker::SharedWorkerRegistry>>,
    /// ServiceWorker registry for this browser session. `None` uses the
    /// shared standalone default.
    pub service_workers: Option<std::sync::Arc<crate::service_worker::ServiceWorkerRegistry>>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions {
            viewport: Size::new(1280.0, 800.0),
            scripts: true,
            max_script_bytes: 64_000_000,
            dpr: 1.0,
            storage_dir: None,
            extensions: Vec::new(),
            extensions_war: Vec::new(),
            settings: None,
            extension_host: None,
            user_scripts: Vec::new(),
            downloads: None,
            port_hub: None,
            shared_workers: None,
            service_workers: None,
        }
    }
}

/// Phase timings for one page, in milliseconds. They cost a handful of
/// `Instant::now()` calls per rebuild and paint, so a page records them
/// unconditionally and `examples/perf_page.rs` reads them instead of guessing
/// from wall clock around the whole load.
#[derive(Clone, Copy, Default, Debug)]
pub struct PageTimings {
    /// Navigation until the document bytes arrived (network + TLS + body).
    pub fetch_ms: u64,
    /// Document bytes until `DOMContentLoaded` was dispatched: html parse,
    /// blocking stylesheets and scripts. Add `fetch_ms` for navigation-to-DCL.
    pub dcl_ms: u64,
    /// HTML tokenizer and tree builder only.
    pub parse_ms: u64,
    /// Navigation through the `load` event and the first layout.
    pub load_ms: u64,
    /// Cumulative cascade, font resolution and `ch`/`ex` refresh across every
    /// rebuild (including the initial one).
    pub style_ms: u64,
    /// Cumulative layout across every rebuild.
    pub layout_ms: u64,
    /// Cumulative time inside page script evaluation: `<script>` elements,
    /// modules, user scripts and the `DOMContentLoaded` dispatch. Timers and
    /// observers are counted in `evloop_ms` instead.
    pub script_ms: u64,
    /// Cumulative time inside the event-loop turn: due timers, scripts inserted
    /// by page code, microtasks and observers. Excludes image fetches and the
    /// stylesheet collection that share the pump.
    pub evloop_ms: u64,
    /// Cumulative rasterisation from `Page::paint`; cache hits are free.
    pub paint_ms: u64,
    /// Per-phase CPU nanoseconds for the current engine thread, measured with
    /// CLOCK_THREAD_CPUTIME_ID so waiting and other threads do not leak in.
    pub style_cpu_ns: u64,
    pub layout_cpu_ns: u64,
    pub paint_cpu_ns: u64,
    pub rebuilds: u64,
    /// Rebuilds that re-laid out the whole document, and rebuilds that only
    /// reflowed the dirty subtrees.
    pub full_layouts: u64,
    pub subtree_layouts: u64,
    /// Time inside the subtree reflow path, included in `layout_ms`.
    pub subtree_layout_ms: u64,
    /// Rebuilds and time triggered from inside JavaScript (a layout read or
    /// a DOM call while a task was running), included in `layout_ms`.
    pub forced_layouts: u64,
    pub forced_layout_ms: u64,
    pub paints: u64,
    /// Paints that repaired only a rebuild's damage rectangles instead of
    /// rasterising the whole viewport.
    pub damage_paints: u64,
    /// Paint calls that rasterised the whole viewport, and paint calls that
    /// only repaired part of it (damage or exposed scroll bands).
    pub full_frame_paints: u64,
    pub damage_only_paints: u64,
    /// Paint raster counters: primitives issued, pixel area painted, pixels
    /// painted more than once (and extra paint hits), with per-frame maxima.
    pub paint_rects: u64,
    pub paint_rects_max: u64,
    pub paint_area_px: u64,
    pub paint_area_px_max: u64,
    pub paint_overdraw_px: u64,
    pub paint_overdraw_px_max: u64,
    pub paint_overdraw_extra_px: u64,
    /// Fixed per-rebuild work counters: DomState borrows, damage map scans,
    /// text-owner scans/bytes, cloned box/metric entries, dirty roots, box-path
    /// walks and epoch bookkeeping writes.
    pub fixed_borrows: u64,
    pub fixed_borrows_max: u64,
    pub fixed_damage_boxes: u64,
    pub fixed_damage_boxes_max: u64,
    pub fixed_damage_text_runs: u64,
    pub fixed_damage_text_bytes: u64,
    pub fixed_damage_patches: u64,
    pub fixed_damage_rects: u64,
    pub fixed_damage_full: u64,
    pub fixed_boxes_cloned: u64,
    pub fixed_boxes_cloned_max: u64,
    pub fixed_dirty_roots: u64,
    pub fixed_dirty_roots_max: u64,
    pub fixed_box_path_calls: u64,
    pub fixed_box_path_visits: u64,
    pub fixed_epoch_ops: u64,
}

/// Height of one cached document band in CSS pixels. It divides the 768 CSS
/// px test viewport into two bands and the 48 x 120 px scroll trace
/// (5,760 px) into exactly 15 bands.
const BAND_CSS_H: f32 = 384.0;
/// Bounded number of band bitmaps kept: 24 x (1024 x 384 x 4) is about 36 MB.
const BAND_CACHE_MAX: usize = 24;

/// Identity of one rasterised document band: the layout and style epochs it
/// was painted for, plus the document-space range it covers.
#[derive(Clone, Copy, PartialEq, Eq)]
struct BandKey {
    layout: u64,
    styles: u64,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

struct BandEntry {
    key: BandKey,
    canvas: Canvas,
    last_used: u64,
}

#[derive(Default)]
struct BandCache {
    entries: HashMap<i32, BandEntry>,
    tick: u64,
    /// Band bitmaps rasterised, reused from the cache, and regions that fell
    /// back to the direct per-frame paint path.
    rasterised: u64,
    reused: u64,
    fallbacks: u64,
    invalidated: u64,
    cleared: u64,
}

impl BandCache {
    fn clear(&mut self) {
        if !self.entries.is_empty() {
            self.cleared += self.entries.len() as u64;
            self.entries.clear();
        }
    }

    /// Drop bands whose content range overlaps a changed document rect, and
    /// carry every unchanged band's layout/style epochs forward. A band whose
    /// range does not overlap the damage was proved unchanged by the same box
    /// and text diff that produces the incremental paint damage.
    fn invalidate_rects(
        &mut self,
        rects: &[Rect],
        margin: f32,
        layout: u64,
        styles: u64,
        viewport: Size,
    ) {
        for e in self.entries.values_mut() {
            e.key.layout = layout;
            e.key.styles = styles;
            e.key.x0 = 0;
            e.key.x1 = viewport.w.ceil() as i32;
        }
        if rects.is_empty() {
            return;
        }
        let m = margin.max(0.0);
        let mut removed = 0u64;
        self.entries.retain(|_, e| {
            let by0 = e.key.y0 as f32;
            let by1 = e.key.y1 as f32;
            let bx0 = e.key.x0 as f32;
            let bx1 = e.key.x1 as f32;
            let hit = rects.iter().any(|r| {
                let rx0 = r.x - m;
                let ry0 = r.y - m;
                let rx1 = r.right() + m;
                let ry1 = r.bottom() + m;
                rx1 > bx0 && rx0 < bx1 && ry1 > by0 && ry0 < by1
            });
            if hit {
                removed += 1;
            }
            !hit
        });
        self.invalidated += removed;
    }
}

/// CPU nanoseconds used by the current thread, excluding time spent sleeping.
/// Linux; other platforms report zero and leave the phase CPU fields empty.
fn thread_cpu_ns() -> u64 {
    #[cfg(target_os = "linux")]
    {
        #[repr(C)]
        struct Timespec {
            tv_sec: i64,
            tv_nsec: i64,
        }
        extern "C" {
            fn clock_gettime(clockid: i32, tp: *mut Timespec) -> i32;
        }
        let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
        // CLOCK_THREAD_CPUTIME_ID is 3 on Linux.
        if unsafe { clock_gettime(3, &mut ts) } == 0 {
            (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
        } else {
            0
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Resolves a possibly relative request URL against the document base URL.
fn resolve_against(base: &str, url: &str) -> String {
    let trimmed = url.trim();
    match Url::parse(base) {
        Some(b) => b.resolve(trimmed).to_string(),
        None => trimmed.to_string(),
    }
}

static REBUILD_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LIVE_PAGES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Pages currently alive in this process. A tab or navigation that finished
/// should drop its page; this makes a leak visible without a profiler.
pub fn live_pages() -> usize {
    LIVE_PAGES.load(std::sync::atomic::Ordering::Relaxed)
}
static REBUILD_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct PageHost {
    client: Arc<Client>,
    blobs: Arc<crate::blob_urls::BlobUrls>,
    logs: Rc<RefCell<Vec<String>>>,
    start: Instant,
    seed: u64,
    /// Document base URL: relative request URLs are resolved against it, like
    /// the Fetch standard does before handing a request to the network layer.
    base: String,
    storage_dir: Option<PathBuf>,
    /// Installed extension roots, so `fetch()` of a `chrome-extension://` URL
    /// reads the package instead of asking the network client.
    extension_packages: Vec<(String, PathBuf)>,
    extension_war: Vec<(String, Vec<veyra_ext::WebAccessibleResource>)>,
    ws: veyra_net::WebSocketManager,
    es: veyra_net::EventSourceManager,
    service_workers: Option<std::sync::Arc<crate::service_worker::ServiceWorkerRegistry>>,
    sw_client_id: u64,
    /// (calls, nanoseconds) spent inside synchronous `fetch` from page code.
    net_fetch: Rc<RefCell<(u64, u64)>>,
}

struct NetFetchGuard {
    stat: Rc<RefCell<(u64, u64)>>,
    start: Instant,
}

impl Drop for NetFetchGuard {
    fn drop(&mut self) {
        let mut s = self.stat.borrow_mut();
        s.0 += 1;
        s.1 += self.start.elapsed().as_nanos() as u64;
    }
}

const CORS_SAFELISTED_RESPONSE_HEADERS: &[&str] = &[
    "cache-control",
    "content-language",
    "content-length",
    "content-type",
    "expires",
    "last-modified",
    "pragma",
];

pub(crate) fn origin_of(url: &str) -> String {
    let Some(url) = Url::parse(url) else {
        return "null".to_string();
    };
    let Some(o) = url.origin() else {
        return "null".to_string();
    };
    let default = match o.scheme.as_str() {
        "https" | "wss" => 443,
        "http" | "ws" => 80,
        _ => o.port,
    };
    if o.port == default {
        format!("{}://{}", o.scheme, o.host)
    } else {
        format!("{}://{}:{}", o.scheme, o.host, o.port)
    }
}

pub(crate) fn is_simple_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}

pub(crate) fn is_safelisted_header(name: &str, value: &str) -> bool {
    match name.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" | "range" => true,
        "content-type" => {
            let essence = value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            matches!(
                essence.as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        _ => false,
    }
}

pub(crate) fn needs_preflight(method: &str, headers: &[(String, String)]) -> bool {
    !is_simple_method(method)
        || headers
            .iter()
            .any(|(k, v)| !is_safelisted_header(k, v))
}

pub(crate) fn cors_allows(
    headers: &[(String, String)],
    origin: &str,
    credentials: bool,
) -> Result<(), String> {
    let allow_origin = header_get(headers, "access-control-allow-origin");
    let allowed = match allow_origin {
        Some("*") if !credentials => true,
        Some(o) => o == origin,
        None => false,
    };
    if !allowed {
        return Err(format!(
            "CORS request blocked: Access-Control-Allow-Origin does not allow {origin}"
        ));
    }
    if credentials {
        let allow_credentials = header_get(headers, "access-control-allow-credentials")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !allow_credentials {
            return Err(
                "CORS request blocked: credentials were included but Access-Control-Allow-Credentials is not true"
                    .into(),
            );
        }
    }
    Ok(())
}

pub(crate) fn exposed_cors_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    let extra: Vec<String> = header_get(headers, "access-control-expose-headers")
        .map(|v| {
            v.split(',')
                .map(|h| h.trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect()
        })
        .unwrap_or_default();
    headers
        .iter()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            k != "set-cookie"
                && k != "set-cookie2"
                && (CORS_SAFELISTED_RESPONSE_HEADERS.contains(&k.as_str())
                    || extra.contains(&k))
        })
        .cloned()
        .collect()
}

/// Runs a CORS preflight against `target` for a cross-origin non-simple
/// request. Shared by page fetch and worker fetch so both enforce the same
/// rules.
pub(crate) fn cors_preflight(
    client: &Client,
    target: &Url,
    origin: &str,
    include_credentials: bool,
    method: &str,
    headers: &[(String, String)],
) -> Result<(), String> {
    let mut req = Request::get(target.to_string())
        .kind(ResourceType::Fetch)
        .redirect(veyra_net::RedirectMode::Manual)
        .initiator(origin);
    req.method = "OPTIONS".into();
    req.credentials = if include_credentials {
        veyra_net::Credentials::Include
    } else {
        veyra_net::Credentials::Omit
    };
    req = req
        .header("Origin", origin)
        .header("Access-Control-Request-Method", method);
    let requested: Vec<String> = headers
        .iter()
        .filter(|(k, v)| !is_safelisted_header(k, v))
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    if !requested.is_empty() {
        req = req.header("Access-Control-Request-Headers", &requested.join(","));
    }
    let resp = client
        .fetch(req)
        .map_err(|e| format!("CORS preflight for {target}: {e}"))?;
    if !(200..300).contains(&resp.status) {
        return Err(format!("CORS preflight for {target} returned HTTP {}", resp.status));
    }
    cors_allows(&resp.headers, origin, include_credentials)?;
    let allowed_method = header_get(&resp.headers, "access-control-allow-methods")
        .map(|v| {
            v.split(',').any(|m| {
                let m = m.trim();
                m.eq_ignore_ascii_case(method) || (m == "*" && !include_credentials)
            })
        })
        .unwrap_or(false);
    if !allowed_method {
        return Err(format!("CORS preflight for {target} does not allow method {method}"));
    }
    if !requested.is_empty() {
        let allowed_headers = header_get(&resp.headers, "access-control-allow-headers")
            .map(|v| {
                v.split(',')
                    .map(|h| h.trim().to_ascii_lowercase())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for name in &requested {
            if !allowed_headers.iter().any(|h| h == name) {
                return Err(format!("CORS preflight for {target} does not allow header {name}"));
            }
        }
    }
    Ok(())
}

impl Host for PageHost {
    fn blob_url_put(&mut self, url: &str, bytes: &[u8], mime: &str) -> bool {
        self.blobs.put(url, bytes.to_vec(), mime);
        true
    }
    fn blob_url_get(&mut self, url: &str) -> Option<(Vec<u8>, String)> {
        self.blobs.get(url).map(|e| (e.bytes, e.mime))
    }
    fn blob_url_revoke(&mut self, url: &str) {
        self.blobs.revoke(url);
    }

    fn log(&mut self, level: &str, message: &str) {
        let mut logs = self.logs.borrow_mut();
        if logs.len() < 2000 {
            if level == "log" || level.is_empty() {
                logs.push(message.to_string());
            } else {
                logs.push(format!("{level}: {message}"));
            }
        }
    }

    fn fetch(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        redirect: &str,
        mode: &str,
        credentials: &str,
    ) -> Result<FetchResponse, String> {
        let _net_guard = NetFetchGuard { stat: self.net_fetch.clone(), start: Instant::now() };
        let url = resolve_against(&self.base, url);
        let document_origin = origin_of(&self.base);
        let document_url = Url::parse(&self.base);
        let target = Url::parse(&url)
            .ok_or_else(|| format!("{}: invalid URL {url}", method.to_uppercase()))?;
        let cross = document_url
            .as_ref()
            .map(|d| !d.same_origin(&target))
            .unwrap_or(true);
        let mode = match mode {
            "cors" | "no-cors" | "same-origin" => mode,
            _ => return Err(format!("fetch: invalid mode {mode:?}")),
        };
        if !matches!(credentials, "" | "omit" | "same-origin" | "include") {
            return Err(format!("fetch: invalid credentials mode {credentials:?}"));
        }
        if matches!(target.scheme.as_str(), "http" | "https") {
            if let Some(sw) = &self.service_workers {
                if let Some(res) = sw.dispatch_client_fetch(
                    self.sw_client_id,
                    &target.to_string(),
                    method,
                    headers,
                    body,
                    redirect,
                    mode,
                    credentials,
                    "",
                ) {
                    return match res {
                        Ok(r) => Ok(r.into_fetch_response()),
                        Err(e) => Err(format!("Failed to fetch: {e}")),
                    };
                }
            }
        }
        if target.scheme == "blob" {
            let entry = self.blobs.get(&target.to_string()).ok_or_else(|| {
                format!("Failed to fetch: revoked or unknown blob: URL {url}")
            })?;
            let mut headers = Vec::new();
            if !entry.mime.is_empty() {
                headers.push(("content-type".to_string(), entry.mime));
            }
            headers.push(("content-length".to_string(), entry.bytes.len().to_string()));
            return Ok(FetchResponse {
                status: 200,
                url: target.to_string(),
                headers,
                body: String::from_utf8_lossy(&entry.bytes).to_string(),
                bytes: std::rc::Rc::new(entry.bytes),
                redirected: false,
                response_type: "basic".into(),
            });
        }
        if mode == "same-origin" && cross {
            return Err(format!(
                "CORS request blocked: {url} is cross-origin in same-origin mode"
            ));
        }
        let mut method = method.to_ascii_uppercase();
        let mut body = body.map(|b| b.to_vec());
        let include_credentials = credentials == "include"
            || (credentials == "same-origin" && !cross)
            || credentials.is_empty();
        let mut request_headers: Vec<(String, String)> = headers
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.to_ascii_lowercase().as_str(),
                    "host" | "content-length" | "connection" | "origin" | "cookie"
                )
            })
            .cloned()
            .collect();
        if mode == "no-cors" {
            if !is_simple_method(&method) {
                return Err(format!(
                    "fetch: {method} is not allowed in no-cors mode"
                ));
            }
            request_headers.retain(|(k, v)| is_safelisted_header(k, v));
            if !cross {
                // A same-origin no-cors request sees the normal response.
            }
        }
        if mode == "cors" && cross && needs_preflight(&method, &request_headers) {
            self.cors_preflight(
                &target,
                &document_origin,
                include_credentials,
                &method,
                &request_headers,
            )?;
        }

        let mut current = target;
        // A cross-origin redirect makes the request origin opaque; every
        // later hop must allow the literal `null` origin.
        let mut current_origin = document_origin.clone();
        let mut redirected = false;
        for _hop in 0..=20 {
            let same = Url::parse(&self.base)
                .as_ref()
                .map(|d| d.same_origin(&current))
                .unwrap_or(false);
            let cross_here = origin_of(&current.to_string()) != current_origin;
            // A package, disk or data URL is not a network request. A
            // background's `fetch(chrome.runtime.getURL('theme.css'))` must
            // resolve, as it does in Chromium; the network client has no
            // handler for those schemes and rejected the promise.
            if self.is_local_url(&current) {
                let bytes = self.local_bytes(&current).ok_or_else(|| {
                    format!("{} {url}: resource not found", method.to_uppercase())
                })?;
                let mime = veyra_net::guess_mime(&current.path)
                    .unwrap_or("application/octet-stream")
                    .to_string();
                return Ok(FetchResponse {
                    status: 200,
                    url: current.to_string(),
                    headers: vec![
                        ("content-type".into(), mime),
                        ("content-length".into(), bytes.len().to_string()),
                    ],
                    body: String::from_utf8_lossy(&bytes).to_string(),
                    bytes: std::rc::Rc::new(bytes),
                    redirected,
                    response_type: "basic".into(),
                });
            }
            let mut req = if method == "POST" {
                Request::post(
                    current.to_string(),
                    body.clone().unwrap_or_default(),
                )
            } else {
                Request::get(current.to_string())
            };
            req.method = method.clone();
            req = req
                .kind(ResourceType::Fetch)
                .redirect(veyra_net::RedirectMode::Manual)
                .initiator(&document_origin);
            req.credentials = if include_credentials
                && (credentials == "include" || same)
            {
                veyra_net::Credentials::Include
            } else {
                veyra_net::Credentials::Omit
            };
            for (k, v) in &request_headers {
                req = req.header(k, v);
            }
            if mode == "cors" && cross_here {
                req = req.header("Origin", &current_origin);
            } else if mode == "no-cors" && method != "GET" && method != "HEAD" {
                req = req.header("Origin", &document_origin);
            }
            let resp = self.client.fetch(req).map_err(|e| {
                format!("{} {url}: {e}", method.to_uppercase())
            })?;
            if std::env::var_os("VEYRA_DEBUG_FETCH").is_some() {
                eprintln!(
                    "FETCH {} {} -> {} ({}b, mode {mode}, origin {current_origin})",
                    method,
                    current,
                    resp.status,
                    resp.body.len()
                );
            }
            if mode == "cors" && cross_here {
                cors_allows(&resp.headers, &current_origin, include_credentials)?;
            }
            let location = if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
                header_get(&resp.headers, "location").map(|s| s.to_string())
            } else {
                None
            };
            if let Some(loc) = location {
                match redirect {
                    "error" => {
                        return Err(format!(
                            "fetch: redirect to {loc} not allowed in redirect=error mode"
                        ));
                    }
                    "manual" => {
                        return Ok(FetchResponse {
                            status: 0,
                            url: String::new(),
                            headers: vec![],
                            body: String::new(),
                            bytes: std::rc::Rc::new(Vec::new()),
                            redirected: false,
                            response_type: "opaqueredirect".into(),
                        });
                    }
                    _ => {}
                }
                let next = current.resolve(&loc);
                if mode == "same-origin" && origin_of(&next.to_string()) != document_origin {
                    return Err(format!(
                        "CORS request blocked: redirect to {next} leaves same-origin mode"
                    ));
                }
                if origin_of(&next.to_string()) != current_origin {
                    // Chromium keeps the page origin on a cross-origin redirect
                    // (the final response is still checked against it), but
                    // never forwards explicit credentials.
                    request_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
                }
                if resp.status == 303
                    || (matches!(resp.status, 301 | 302)
                        && method != "GET"
                        && method != "HEAD")
                {
                    method = "GET".into();
                    body = None;
                }
                current = next;
                redirected = true;
                continue;
            }

            if mode == "no-cors" && cross_here {
                return Ok(FetchResponse {
                    status: 0,
                    url: String::new(),
                    headers: vec![],
                    body: String::new(),
                    bytes: std::rc::Rc::new(Vec::new()),
                    redirected: false,
                    response_type: "opaque".into(),
                });
            }
            let exposed = if mode == "cors" && cross_here {
                exposed_cors_headers(&resp.headers)
            } else {
                resp.headers
                    .iter()
                    .filter(|(k, _)| {
                        !matches!(
                            k.to_ascii_lowercase().as_str(),
                            "set-cookie" | "set-cookie2"
                        )
                    })
                    .cloned()
                    .collect()
            };
            return Ok(FetchResponse {
                status: resp.status,
                url: resp.url.to_string(),
                headers: exposed,
                body: String::from_utf8_lossy(&resp.body).to_string(),
                bytes: std::rc::Rc::new(resp.body.clone()),
                redirected,
                response_type: if mode == "cors" && cross_here {
                    "cors".into()
                } else {
                    "basic".into()
                },
            });
        }
        Err(format!("{} {url}: too many redirects", method.to_uppercase()))
    }

    fn now_ms(&mut self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn random(&mut self) -> f64 {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.seed >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn storage_load(&mut self, key: &str) -> Option<String> {
        let path = self.storage_path(key)?;
        std::fs::read_to_string(path).ok()
    }

    fn storage_save(&mut self, key: &str, value: &str) {
        let Some(path) = self.storage_path(key) else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, value).is_ok() {
            let _ = std::fs::rename(tmp, path);
        }
    }

    fn storage_delete(&mut self, key: &str) {
        if let Some(path) = self.storage_path(key) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn ws_open(&mut self, url: &str, protocols: &[String]) -> Result<u64, String> {
        let base = Url::parse(&self.base)
            .unwrap_or_else(|| Url::parse("about:blank").expect("blank"));
        let target = base.resolve(url);
        match target.scheme.as_str() {
            "ws" | "wss" => {}
            other => {
                return Err(format!(
                    "Failed to construct 'WebSocket': The URL's scheme must be ws or wss, not {other:?}"
                ));
            }
        }
        let origin = origin_of(&self.base);
        self.ws.open(&target.to_string(), protocols, &origin)
    }

    fn ws_send(&mut self, id: u64, binary: bool, data: &[u8]) -> Result<(), String> {
        self.ws.send(id, binary, data.to_vec())
    }

    fn ws_close(&mut self, id: u64, code: Option<u16>, reason: &str) {
        self.ws.close(id, code, reason.to_string());
    }

    fn ws_poll(&mut self) -> Vec<veyra_js::WsEvent> {
        self.ws
            .poll()
            .into_iter()
            .map(|ev| match ev {
                veyra_net::NetWsEvent::Open {
                    id,
                    protocol,
                    extensions,
                } => veyra_js::WsEvent::Open {
                    id,
                    protocol,
                    extensions,
                },
                veyra_net::NetWsEvent::Text { id, text } => veyra_js::WsEvent::Text { id, text },
                veyra_net::NetWsEvent::Binary { id, data } => {
                    veyra_js::WsEvent::Binary { id, data }
                }
                veyra_net::NetWsEvent::Error { id, message } => {
                    veyra_js::WsEvent::Error { id, message }
                }
                veyra_net::NetWsEvent::Close {
                    id,
                    code,
                    reason,
                    was_clean,
                } => veyra_js::WsEvent::Close {
                    id,
                    code,
                    reason,
                    was_clean,
                },
            })
            .collect()
    }

    fn ws_buffered(&self, id: u64) -> u64 {
        self.ws.buffered(id)
    }

    fn ws_has_pending(&self) -> bool {
        self.ws.has_pending()
    }

    fn ws_shutdown(&mut self) {
        self.ws.shutdown();
    }

    fn es_open(&mut self, url: &str, with_credentials: bool) -> Result<u64, String> {
        let base = Url::parse(&self.base)
            .unwrap_or_else(|| Url::parse("about:blank").expect("blank"));
        let target = base.resolve(url);
        match target.scheme.as_str() {
            "http" | "https" => {}
            other => {
                return Err(format!(
                    "Failed to construct 'EventSource': The URL's scheme must be http or https, not {other:?}"
                ));
            }
        }
        let origin = origin_of(&self.base);
        self.es.open(&target.to_string(), &origin, with_credentials)
    }

    fn es_close(&mut self, id: u64) {
        self.es.close(id);
    }

    fn es_poll(&mut self) -> Vec<veyra_js::EsEvent> {
        self.es
            .poll()
            .into_iter()
            .map(|ev| match ev {
                veyra_net::EventSourceEvent::Open { id } => veyra_js::EsEvent::Open { id },
                veyra_net::EventSourceEvent::Message {
                    id,
                    event,
                    data,
                    last_event_id,
                    origin,
                } => veyra_js::EsEvent::Message {
                    id,
                    event,
                    data,
                    last_event_id,
                    origin,
                },
                veyra_net::EventSourceEvent::Error {
                    id,
                    message,
                    fatal,
                } => veyra_js::EsEvent::Error {
                    id,
                    message,
                    fatal,
                },
            })
            .collect()
    }

    fn es_has_pending(&self) -> bool {
        self.es.has_pending()
    }

    fn es_shutdown(&mut self) {
        self.es.shutdown();
    }
}

impl PageHost {
    /// True when a URL belongs to the page's own package or disk rather than
    /// the network: `file:`, `data:` and installed `chrome-extension:`.
    fn is_local_url(&self, url: &Url) -> bool {
        matches!(url.scheme.as_str(), "file" | "data")
            || (url.scheme == "chrome-extension"
                && self.extension_resource(url).is_some())
    }

    fn local_bytes(&self, url: &Url) -> Option<Vec<u8>> {
        if url.scheme == "chrome-extension" {
            return std::fs::read(self.extension_resource(url)?).ok();
        }
        local_resource(url)
    }

    /// The package file a page at this host's URL may read, if any.
    fn extension_resource(&self, url: &Url) -> Option<PathBuf> {
        extension_readable(
            &self.extension_packages,
            &self.extension_war,
            &Url::parse(&self.base).unwrap_or_else(|| Url::parse("about:blank").expect("blank")),
            url,
        )
    }

    fn storage_path(&self, key: &str) -> Option<PathBuf> {
        let dir = self.storage_dir.as_ref()?;
        let mut name = String::with_capacity(key.len() * 2);
        for byte in key.as_bytes() {
            use std::fmt::Write as _;
            let _ = write!(name, "{byte:02x}");
        }
        Some(dir.join("indexeddb").join(format!("{name}.json")))
    }

    fn cors_preflight(
        &self,
        target: &Url,
        origin: &str,
        include_credentials: bool,
        method: &str,
        headers: &[(String, String)],
    ) -> Result<(), String> {
        let mut req = Request::get(target.to_string())
            .kind(ResourceType::Fetch)
            .redirect(veyra_net::RedirectMode::Manual)
            .initiator(origin);
        req.method = "OPTIONS".into();
        req.credentials = if include_credentials {
            veyra_net::Credentials::Include
        } else {
            veyra_net::Credentials::Omit
        };
        req = req
            .header("Origin", origin)
            .header("Access-Control-Request-Method", method);
        let requested: Vec<String> = headers
            .iter()
            .filter(|(k, v)| !is_safelisted_header(k, v))
            .map(|(k, _)| k.to_ascii_lowercase())
            .collect();
        if !requested.is_empty() {
            req = req.header("Access-Control-Request-Headers", &requested.join(","));
        }
        let resp = self
            .client
            .fetch(req)
            .map_err(|e| format!("CORS preflight for {target}: {e}"))?;
        if !(200..300).contains(&resp.status) {
            return Err(format!(
                "CORS preflight for {target} returned HTTP {}",
                resp.status
            ));
        }
        cors_allows(&resp.headers, origin, include_credentials)?;
        let allowed_method = header_get(&resp.headers, "access-control-allow-methods")
            .map(|v| {
                v.split(',').any(|m| {
                    let m = m.trim();
                    m.eq_ignore_ascii_case(method) || (m == "*" && !include_credentials)
                })
            })
            .unwrap_or(false);
        if !allowed_method {
            return Err(format!(
                "CORS preflight for {target} does not allow method {method}"
            ));
        }
        if !requested.is_empty() {
            let allowed_headers = header_get(&resp.headers, "access-control-allow-headers")
                .map(|v| {
                    v.split(',')
                        .map(|h| h.trim().to_ascii_lowercase())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for name in &requested {
                if !allowed_headers.iter().any(|h| h == name) {
                    return Err(format!(
                        "CORS preflight for {target} does not allow header {name}"
                    ));
                }
            }
        }
        Ok(())
    }
}

struct EngineImages<'a>(&'a ImageCache);

impl ImageInfo for EngineImages<'_> {
    fn image_size(&self, url: &Url) -> Option<Size> {
        self.0.get(url).and_then(|i| {
            if i.intrinsic.is_none() && i.ratio.is_some() {
                return None;
            }
            let (w, h) = i.layout_size();
            Some(Size::new(w, h))
        })
    }

    fn image_ratio(&self, url: &Url) -> Option<f32> {
        self.0.get(url).and_then(|i| i.ratio)
    }
}

/// Web and ECMAScript APIs implemented in JavaScript on top of the bindings.
const PRELUDE_JS: &str = concat!(
    include_str!("prelude.js"),
    "\n",
    include_str!("file_system.js"),
    "\n",
    include_str!("ports.js")
);

thread_local! {
    /// The prelude is the same 175 KB of source on every page, and parsing it
    /// costs about 17 ms of every load. The statements are parsed once per
    /// thread and replayed into each new page's global scope, because running
    /// them is what has to happen again (they build objects, not tables).
    static PRELUDE_AST: RefCell<Option<Rc<Vec<veyra_js::ast::Stmt>>>> = const { RefCell::new(None) };
}

fn run_prelude(js: &mut Interp) -> Result<Value, veyra_js::JsError> {
    // `VEYRA_NO_PRELUDE_CACHE=1` parses the source again for every page, so one
    // binary can be timed with and without the replay.
    let result = if std::env::var_os("VEYRA_NO_PRELUDE_CACHE").is_some() {
        js.eval_script(PRELUDE_JS)
    } else if let Some(stmts) = PRELUDE_AST.with(|cell| cell.borrow().clone()) {
        js.eval_parsed(&stmts)
    } else {
        match veyra_js::parser::parse_program(PRELUDE_JS) {
            Ok(stmts) => {
                let stmts = Rc::new(stmts);
                PRELUDE_AST.with(|cell| *cell.borrow_mut() = Some(stmts.clone()));
                js.eval_parsed(&stmts)
            }
            // A prelude that does not parse is a build error, not a page error, so
            // the message is worth exactly as much as a normal script's: report it
            // and let the page load without the shims.
            Err(_) => js.eval_script(PRELUDE_JS),
        }
    };
    if result.is_ok() {
        // The prelude replaces the basic MessageChannel shim on the global
        // object; update the global environment bindings too so page scripts
        // resolve the worker-aware implementation through bare globals.
        for name in ["MessageChannel", "MessagePort", "SharedWorker"] {
            if let Ok(v) = js.get_member(Value::Object(js.global.clone()), name) {
                js.set_global(name, v);
            }
        }
    }
    result
}

pub struct ExtensionWorld {
    pub name: String,
    pub js: Interp,
    /// The world's `chrome.runtime.onMessage` listeners, so `tabs.sendMessage`
    /// can deliver into this world after the load.
    pub listeners: crate::extensions::Listeners,
}

/// What a held mouse button is selecting.
#[derive(Clone, Copy, Debug)]
enum DragState {
    Page { keep_x: Option<f32> },
    Field { node: veyra_dom::NodeId, multiline: bool },
}

/// Right-click context information for the shell's menu.
#[derive(Clone, Debug)]
pub struct ContextMenuInfo {
    pub editable: bool,
    pub has_selection: bool,
    pub has_text: bool,
    pub link: Option<String>,
}

pub struct Page {
    /// The document bytes as they arrived, before any script touched the DOM.
    /// Save-page-as and view-source read this, so they show what the server
    /// sent rather than a serialised mutation of it.
    pub source: String,
    /// Caret state the paint cache was drawn with; a caret move repaints
    /// without relayout.
    painted_caret: Option<(veyra_dom::NodeId, usize, usize)>,
    /// Pointer selection drag in progress, if any.
    drag: Option<DragState>,
    /// The press that started the current mouse button, for click counting.
    press_pos: Option<(f32, f32)>,
    press_moved: bool,
    last_press: Option<(f32, f32, Instant, u8, u8)>,
    /// Image URLs this page has already fetched and decoded once. The decoded
    /// cache has a memory budget and evicts; without this record the loader
    /// saw an evicted image as never loaded and decoded it again, forever, on
    /// any page with more pictures than the budget (BBC never finished).
    image_attempts: HashSet<String>,
    pub url: Url,
    /// Content scripts have been attached to this document. Set once, because
    /// the browser attaches them before `DOMContentLoaded` and again at commit.
    pub extensions_attached: bool,
    pub status: u16,
    pub viewport: Size,
    /// Device pixels per CSS pixel, used by paint and screenshots.
    pub dpr: f32,
    pub state: Rc<RefCell<DomState>>,
    pub js: Interp,
    /// Isolated worlds created by content scripts. They share the DOM state
    /// with the page but not its global object or JavaScript heap.
    pub extension_worlds: Vec<ExtensionWorld>,
    pub extension_errors: Vec<String>,
    /// Installed extension roots, copied from `LoadOptions`. Only
    /// `chrome-extension://` resources consult this list.
    pub extension_packages: Vec<(String, PathBuf)>,
    /// `web_accessible_resources` per extension ID, copied from
    /// `LoadOptions`. A page reads only the paths an entry allows.
    pub extension_war: Vec<(String, Vec<veyra_ext::WebAccessibleResource>)>,
    /// Cached prelude function that delivers WebSocket events into JS.
    ws_pump: Value,
    /// Cached prelude function that delivers EventSource events into JS.
    es_pump: Value,
    /// The host that content scripts talk to. Deferred scripts run from
    /// `finish_load`, which needs it.
    pub extension_host: Option<Rc<RefCell<crate::extensions::ExtensionHost>>>,
    /// Content scripts waiting for their `run_at` point: id, name, source and
    /// the point itself.
    pub deferred_content: Vec<(String, String, String, String)>,
    /// True for a `chrome-extension://` document: its own CSP applies (no
    /// inline scripts, no remote scripts), and its main world gets the
    /// extension bridge before any script runs.
    pub extension_page: bool,
    pub fonts: Rc<FontSystem>,
    /// True while a print pass lays this page out with `@media print` and at
    /// print paper width. Only `print_pdf` sets it, and it restores the screen
    /// state before it returns.
    pub printing: bool,
    pub layout: Option<LayoutTree>,
    /// `DomState::geom_epoch` when `layout` was built.
    layout_epoch: u64,
    pub client: Arc<Client>,
    pub errors: Vec<String>,
    pub console: Rc<RefCell<Vec<String>>>,
    pub scripts_run: usize,
    pub modules_skipped: usize,
    pub load_ms: u64,
    /// Phase timings filled in by the load, rebuild and paint paths.
    pub timings: PageTimings,
    /// (calls, nanoseconds) spent inside synchronous `fetch` from page code.
    pub net_fetch: Rc<RefCell<(u64, u64)>>,
    pub started: Instant,
    css_seen: HashSet<String>,
    /// Faces already registered, keyed by family, weight, style and source.
    /// A face is not its URL: one file often backs several families or several
    /// weight ranges, and keying only by URL dropped every face after the first
    /// one that reused a source.
    faces_registered: HashSet<String>,
    /// Downloaded font bytes by URL (`None` when the fetch failed), so a file
    /// shared by several faces is fetched once.
    font_bytes: HashMap<String, Option<Vec<u8>>>,
    fonts_loaded: usize,
    /// Styles already resolved to the font's normal line height, keyed by
    /// node and kept alive so pointer equality proves the entry is unchanged.
    resolved_styles: HashMap<NodeId, Rc<veyra_css::ComputedStyle>>,
    resolved_pseudos: HashMap<(NodeId, veyra_css::cascade::PseudoElement), Rc<veyra_css::ComputedStyle>>,
    resolved_fonts_loaded: usize,
    /// Font faces seen in styles that changed since the last rebuild.
    used_faces: HashSet<(String, bool, u16)>,
    /// Inputs of the document-wide `ch`/`ex` measurement: fonts-loaded count,
    /// body style and the ratios set from them. Unchanged frames skip it.
    font_ratios_cache: Option<(usize, Rc<veyra_css::ComputedStyle>, (f32, f32))>,
    /// Inline `<style>` text with `@font-face`, rescanned only when sheets change.
    inline_font_styles: Vec<String>,
    inline_font_styles_scanned: bool,
    /// Milliseconds spent downloading fonts for this page.
    fonts_ms: u128,
    /// `@font-face` rules waiting for a style pass that shows which families
    /// the page actually uses.
    pending_fonts: Vec<(veyra_css::FontFaceRule, Url)>,
    faces_seen: HashSet<String>,
    /// `images_settled` when image events were last looked for.
    image_events_seen: u64,
    /// Scroll position the last `scroll` event reported.
    last_scroll_event: Point,
    script_texts: Vec<String>,
    scripts_enabled: bool,
    max_script_bytes: usize,
    /// Already-evaluated ES modules, keyed by absolute URL.
    module_cache: HashMap<String, HashMap<String, veyra_js::Value>>,
    /// Module graph records, including modules still evaluating or suspended
    /// on top-level `await`.
    module_records: HashMap<String, Rc<RefCell<ModuleRecord>>>,
    /// Live namespace object for every module that has started evaluating.
    /// Registered before its body runs so circular imports (rspack's
    /// `import * as c from "./core.js"` in core.js) observe later exports.
    module_namespaces: HashMap<String, veyra_js::Value>,
    /// `(importer, specifier) -> live namespace` for the modules this import
    /// edge resolved to, so a cycle binds the same object the module updates.
    edge_namespaces: HashMap<(String, String), veyra_js::Value>,
    import_map: HashMap<String, String>,
    /// The last painted page bitmap. Repainting a full page at 60 fps is the
    /// single biggest source of UI lag on complex sites, so the shell reuses
    /// this until the document, scroll position or viewport changes.
    paint_cache: Option<Canvas>,
    /// Bumped whenever the painted pixels may change (with `paint_cache`).
    layout_generation: u64,
    /// Whole-tree paint index (text buckets + hidden nodes), reused across
    /// damage regions while layout, style and DOM epochs are unchanged.
    paint_snapshot_cache: std::cell::RefCell<veyra_paint::PaintCache>,
    /// Rasterised document bands keyed by layout epoch, style epoch and band
    /// content range. Scrolling composes a viewport from these instead of
    /// rasterising newly exposed rows again.
    band_cache: std::cell::RefCell<BandCache>,
    /// The last recorded display list and what it was recorded for.
    #[allow(clippy::type_complexity)]
    recorded: Option<((u32, u32, u32, u32, u32, u64), Option<(veyra_dom::NodeId, usize, usize)>, Arc<veyra_paint::DisplayList>)>,
    paint_scroll: Point,
    paint_viewport: Size,
    paint_dpr: f32,
    /// Colour the canvas is cleared to before painting, kept so a scrolled
    /// repaint can restore the same backdrop under the newly exposed band.
    paint_background: veyra_common::Color,
    /// How far ink from a box can reach outside its own rectangle (shadows),
    /// so a band repaint also redraws the boxes just outside it.
    paint_margin: f32,
    /// Page-space rectangles a rebuild invalidated, or `None` when the change
    /// cannot be described as rectangles. Only meaningful while `paint_stale`.
    rebuild_damage: Option<Vec<Rect>>,
    /// `mutation_seq` of the DOM when the custom-element connection walk last
    /// ran (u64::MAX = never).
    lifecycle_scan: u64,
    /// The cached bitmap predates the document. `paint_full` may repair only
    /// `rebuild_damage` instead of rasterising the whole viewport.
    paint_stale: bool,
    /// True while the initial document load is still running. Style/layout is
    /// deferred to the single rebuild at the end instead of being recomputed
    /// after every timer and observer turn.
    loading: bool,
    /// Work left in a load in progress. `poll_load` advances it one bounded
    /// step at a time so a heavy page cannot stall the window.
    load_jobs: Option<LoadJobs>,
    /// The preload scan runs on the first load step, after extensions have
    /// attached their request filters (see `prefetch_subresources`).
    preload_scanned: bool,
    /// Wall-clock budget for one pump. A windowed browser sets this so a page's
    /// timer loop cannot hold a frame; batch callers leave it off and get the
    /// exact same timing as before.
    frame_budget: Option<Duration>,
    /// HTTP image fetches for a windowed page run on these workers, so a slow
    /// thumbnail server cannot freeze the window while it loads a feed.
    image_fetcher: Option<ImageFetcher>,
    /// Image URLs queued but not yet delivered by the workers; bounds how many
    /// downloaded bodies can sit in the result channel at once.
    image_inflight: HashSet<String>,
}

/// One slice of a page load.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoadStep {
    Pending,
    Done,
}

/// A fetched document: everything `start_load` needs, as plain owned data so
/// the request can run on a worker thread while the window keeps painting.
#[derive(Debug, Clone)]
pub struct LoadedDocument {
    pub response: Response,
    pub url: Url,
    pub status: u16,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadPhase {
    Stylesheets,
    Images,
    Scripts,
    Modules,
    Finish,
}

struct ImageFetchResult {
    key: String,
    /// The decoded image (`None` when the bytes did not decode). Decoding
    /// here keeps it off the page thread: Dawn's 1946 px product JPEGs took
    /// tens of milliseconds each inside a scroll frame.
    result: std::result::Result<Option<veyra_paint::Image>, String>,
}

struct ImageFetcher {
    jobs: Vec<mpsc::Sender<Url>>,
    results: mpsc::Receiver<ImageFetchResult>,
    next: usize,
}

fn image_fetch_worker(
    client: Arc<Client>,
    jobs: mpsc::Receiver<Url>,
    results: mpsc::Sender<ImageFetchResult>,
) {
    while let Ok(url) = jobs.recv() {
        let key = url.to_string();
        let result = match client.fetch(Request::get(key.clone()).kind(ResourceType::Image)) {
            Ok(resp) if resp.status < 400 => Ok(veyra_paint::Image::decode(&resp.body)),
            Ok(resp) => Err(format!("HTTP {}", resp.status)),
            Err(e) => Err(e.to_string()),
        };
        if results.send(ImageFetchResult { key, result }).is_err() {
            break;
        }
    }
}

struct ScriptJob {
    node: veyra_dom::NodeId,
    src: Option<Url>,
    ty: String,
    inline: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModuleState {
    Preparing,
    Ready,
    Evaluating,
    Waiting,
    Done,
    Failed,
}

enum ModuleOutcome {
    Done,
    Pending,
    Cycle,
    Failed(String),
}

struct ModuleRecord {
    module: Rc<veyra_js::ast::ModuleAst>,
    live_namespace: veyra_js::Value,
    resolved: HashMap<String, String>,
    order: Vec<String>,
    state: ModuleState,
    run: Option<Rc<RefCell<veyra_js::runtime::ModuleRun>>>,
    exports: HashMap<String, veyra_js::Value>,
    error: Option<String>,
    dependents: Vec<String>,
    waiters: Vec<(veyra_js::Value, veyra_js::Value)>,
    entry: bool,
    entry_reported: bool,
}

struct ModuleJob {
    node: veyra_dom::NodeId,
    src: Option<Url>,
    inline: String,
}

/// Work left in a load, advanced by `Page::poll_load`.
struct LoadJobs {
    phase: LoadPhase,
    links: std::vec::IntoIter<(Url, String, bool)>,
    scripts: std::vec::IntoIter<ScriptJob>,
    modules: std::vec::IntoIter<ModuleJob>,
    import_map_done: bool,
    /// Time spent executing page script so far during this load.
    script_ms: u128,
}

/// Which built-in page a `veyra:`/`about:` URL names. The parser treats a
/// non-special scheme as opaque, so `veyra://settings` arrives with an empty
/// host and `//settings` as the path; both spellings must resolve to the same
/// name.
pub fn veyra_page_name(url: &Url) -> &str {
    if !url.host.is_empty() {
        return &url.host;
    }
    let path = url.path.trim_start_matches('/');
    path.split('?').next().unwrap_or(path)
}

/// Bytes of a resource that never goes over the network: a `file:` path or an
/// inline `data:` URL. Used for webfonts so a page opened from disk renders
/// with the fonts it ships instead of falling back to the embedded ones.
fn local_resource(url: &Url) -> Option<Vec<u8>> {
    match url.scheme.as_str() {
        "file" => std::fs::read(file_path(url)).ok(),
        "data" => veyra_common::util::parse_data_url(&url.to_string())
            .map(|d| d.bytes)
            .filter(|b| !b.is_empty()),
        _ => None,
    }
}

/// Resolve a `chrome-extension://<id>/<path>` URL inside an installed package.
/// Components are percent-decoded and checked, so `%2e%2e` cannot leave the
/// package root even though the URL parser already removes plain `..`.
/// The package file a page may read. An extension's own pages read their
/// package in full; any other page gets only the paths listed in
/// `web_accessible_resources` whose `matches` cover it.
pub fn extension_readable(
    dirs: &[(String, PathBuf)],
    war: &[(String, Vec<veyra_ext::WebAccessibleResource>)],
    page: &Url,
    target: &Url,
) -> Option<PathBuf> {
    let path = extension_path(dirs, target)?;
    if page.scheme == "chrome-extension" && page.host == target.host {
        return Some(path);
    }
    let entries = war.iter().find(|(id, _)| *id == target.host)?.1.as_slice();
    let rel = target.path.trim_start_matches('/');
    let page_url = page.to_string();
    let allowed = entries.iter().any(|entry| {
        entry
            .resources
            .iter()
            .any(|p| veyra_ext::resource_pattern_matches(p, rel))
            && (entry.matches.is_empty()
                || entry.matches.iter().any(|m| veyra_ext::match_pattern(m, &page_url)))
    });
    allowed.then_some(path)
}

pub fn extension_path(dirs: &[(String, PathBuf)], url: &Url) -> Option<PathBuf> {
    if url.scheme != "chrome-extension" {
        return None;
    }
    let root = dirs.iter().find(|(id, _)| id == &url.host).map(|(_, dir)| dir)?;
    let decoded = veyra_common::util::percent_decode(url.path.trim_start_matches('/'));
    if decoded.contains('\\') || decoded.contains('\0') {
        return None;
    }
    let mut path = root.clone();
    for part in decoded.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        path.push(part);
    }
    Some(path)
}


/// Fetches the document for a navigation. Local schemes are read directly and
/// a failed request becomes the error page, so the window still says why.
pub fn fetch_document(client: &Client, url: &str, extensions: &[(String, PathBuf)]) -> LoadedDocument {
    fetch_document_impl(client, None, url, extensions, None)
}

/// Fetches a navigation document, letting a controlling ServiceWorker answer
/// the navigation in its scope before the network is used.
pub fn fetch_document_with_service_worker(
    client: &Client,
    url: &str,
    extensions: &[(String, PathBuf)],
    service_workers: Option<&std::sync::Arc<crate::service_worker::ServiceWorkerRegistry>>,
) -> LoadedDocument {
    fetch_document_impl(client, None, url, extensions, service_workers)
}

pub(crate) fn fetch_document_with_service_worker_arc(
    client: &std::sync::Arc<Client>,
    url: &str,
    extensions: &[(String, PathBuf)],
    service_workers: Option<&std::sync::Arc<crate::service_worker::ServiceWorkerRegistry>>,
) -> LoadedDocument {
    fetch_document_impl(client, Some(client), url, extensions, service_workers)
}

fn fetch_document_impl(
    client: &Client,
    client_arc: Option<&std::sync::Arc<Client>>,
    url: &str,
    extensions: &[(String, PathBuf)],
    service_workers: Option<&std::sync::Arc<crate::service_worker::ServiceWorkerRegistry>>,
) -> LoadedDocument {
    let started = Instant::now();
    let target = Url::parse(url).unwrap_or_else(|| Url::parse("about:blank").unwrap());
    let response = if target.scheme == "file" {
        let path = file_path(&target);
        match std::fs::read(&path) {
            Ok(body) => Ok(Response {
                url: target.clone(),
                status: 200,
                reason: "OK".into(),
                headers: vec![("content-type".into(), guess_mime(&path, &body))],
                body,
                from_cache: false,
                redirects: vec![],
                elapsed_ms: 0,
            }),
            Err(e) => Err(veyra_net::NetError::Io(std::io::Error::new(e.kind(), e.to_string()))),
        }
    } else if target.scheme == "chrome-extension" {
        match extension_path(extensions, &target).and_then(|path| {
            let body = std::fs::read(&path).ok()?;
            Some((path, body))
        }) {
            Some((path, body)) => Ok(Response {
                url: target.clone(),
                status: 200,
                reason: "OK".into(),
                headers: vec![("content-type".into(), guess_mime(&path, &body))],
                body,
                from_cache: false,
                redirects: vec![],
                elapsed_ms: 0,
            }),
            None => Err(veyra_net::NetError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("extension resource not found: {target}"),
            ))),
        }
    } else if target.scheme == "veyra" || target.scheme == "about" {
        Ok(Response {
            url: target.clone(),
            status: 200,
            reason: "OK".into(),
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            body: match crate::page::veyra_page_name(&target) {
                "crashed" => crashed_html(&target),
                "settings" => crate::settings::settings_html(),
                "downloads" => crate::downloads::downloads_html(),
                "about" => crate::downloads::about_html(),
                "source" => source_document(client, &target),
                _ => newtab_html(),
            }
            .into_bytes(),
            from_cache: false,
            redirects: vec![],
            elapsed_ms: 0,
        })
    } else {
        let intercepted = if matches!(target.scheme.as_str(), "http" | "https") {
            match client_arc {
                Some(arc) => {
                    service_workers.and_then(|sw| sw.dispatch_navigation(arc, &target.to_string()))
                }
                None => service_workers
                    .and_then(|sw| sw.dispatch_navigation_no_preload(&target.to_string())),
            }
        } else {
            None
        };
        match intercepted {
            Some(Ok(resp)) => Ok(resp.into_net_response(&target)),
            Some(Err(e)) => Err(veyra_net::NetError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                e,
            ))),
            None => client.fetch(Request::get(target.to_string()).kind(ResourceType::Document)),
        }
    };
    match response {
        Ok(r) => {
            let url = r.url.clone();
            let status = r.status;
            LoadedDocument { response: r, url, status, error: None }
        }
        Err(err) => LoadedDocument {
            response: Response {
                url: target.clone(),
                status: 0,
                reason: "Network error".into(),
                headers: vec![("content-type".to_string(), "text/html; charset=utf-8".to_string())],
                body: error_page(&target, &err.to_string()).into_bytes(),
                from_cache: false,
                redirects: vec![],
                elapsed_ms: started.elapsed().as_millis() as u64,
            },
            url: target,
            status: 0,
            error: Some(err.to_string()),
        },
    }
}

/// Regions of the viewport that a scroll exposed and that therefore have never
/// been painted: a band at the leading edge for each scrolled direction.
fn exposed_regions(dx: i32, dy: i32, w: f32, h: f32) -> Vec<Rect> {
    let mut out = Vec::new();
    // Scrolling down moves the content up and exposes the bottom of the
    // viewport; the side band exposes on the same principle.
    if dy != 0 {
        let band = (dy.unsigned_abs() as f32).min(h);
        let y = if dy > 0 { h - band } else { 0.0 };
        out.push(Rect::new(0.0, y, w, band));
    }
    if dx != 0 {
        let band = (dx.unsigned_abs() as f32).min(w);
        let x = if dx > 0 { w - band } else { 0.0 };
        let (y0, rows) = if dy > 0 {
            (0.0, h - dy as f32)
        } else if dy < 0 {
            (-(dy as f32), h + dy as f32)
        } else {
            (0.0, h)
        };
        out.push(Rect::new(x, y0, band, rows));
    }
    out.retain(|r| !r.is_empty());
    out
}

/// `r` grown to whole-pixel edges.
fn snap_out(r: Rect) -> Rect {
    let (x0, y0) = (r.x.floor(), r.y.floor());
    Rect::new(x0, y0, (r.x + r.w).ceil() - x0, (r.y + r.h).ceil() - y0)
}

/// The parts of `r` outside `k`, as at most four disjoint rects.
fn subtract_rect(r: Rect, k: &Rect) -> Vec<Rect> {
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

/// Fold overlapping damage rectangles into their bounding rectangles. A
/// scrolled log that inserts a line at the top moves every line box, producing
/// two overlapping rects per line; merging them keeps the damage bounded so
/// the incremental paint path is not abandoned for a full-frame repaint.
fn merge_damage_rects(rects: Vec<Rect>) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::with_capacity(rects.len());
    for mut r in rects {
        if r.is_empty() {
            continue;
        }
        loop {
            if let Some(pos) = out.iter().position(|k| !k.intersection(&r).is_empty()) {
                let k = out.swap_remove(pos);
                r = Rect::new(
                    k.x.min(r.x),
                    k.y.min(r.y),
                    k.right().max(r.right()) - k.x.min(r.x),
                    k.bottom().max(r.bottom()) - k.y.min(r.y),
                );
            } else {
                break;
            }
        }
        out.push(r);
    }
    out
}

/// Document-space overflow clip for every node under a clipping ancestor.
/// Used to keep damage rects of clipped descendants (a scrolled log's lines)
/// inside the box that actually shows them.
fn build_clip_map(tree: &LayoutTree) -> HashMap<veyra_dom::NodeId, Rect> {
    fn walk(b: &LayoutBox, inherited: Option<Rect>, out: &mut HashMap<veyra_dom::NodeId, Rect>) {
        let clip = if b.clip {
            let own = b.padding_box();
            Some(inherited.map(|r| r.intersection(&own)).unwrap_or(own))
        } else {
            inherited
        };
        if let Some(n) = b.node {
            if let Some(c) = clip {
                out.insert(n, c);
            }
        }
        for c in &b.children {
            walk(c, clip, out);
        }
    }
    let mut out = HashMap::new();
    if let Some(root) = &tree.root {
        walk(root, None, &mut out);
    }
    out
}

fn expand_rect(r: Rect, by: f32, bounds: &Rect) -> Rect {
    Rect::new(r.x - by, r.y - by, r.w + by * 2.0, r.h + by * 2.0).intersection(bounds)
}

/// Viewport rectangles of every fixed-position box, whose pixels do not move
/// with the document and must be repainted after a scroll blit.
/// Screen areas of `position: fixed` content that actually paints.
///
/// A fixed box is often an empty, full-viewport host for toasts, modals or a
/// cookie banner; counting its whole rectangle turned every scroll of such a
/// page (BBC) into a full repaint. The ink of its subtree, the boxes that
/// draw something plus the text inside, is what scrolling has to redraw.
fn collect_fixed_rects(b: &LayoutBox, out: &mut Vec<(Rect, f32)>, texts: &[std::rc::Rc<veyra_layout::TextFragment>]) {
    if b.style.position == veyra_css::values::Position::Fixed {
        if b.style.opacity <= 0.001 {
            return;
        }
        let mut ink: Option<Rect> = None;
        let mut nodes: HashSet<veyra_dom::NodeId> = HashSet::new();
        let mut reach = 0.0f32;
        fixed_ink(b, &mut ink, &mut nodes, &mut reach);
        for t in texts {
            let owned = t.node.map(|n| nodes.contains(&n)).unwrap_or(false)
                || t.owner.map(|n| nodes.contains(&n)).unwrap_or(false);
            if owned {
                ink = Some(ink.map(|r| r.union(&t.rect)).unwrap_or(t.rect));
            }
        }
        if let Some(r) = ink {
            // This box's own shadow reach, not the page's: a footer with no
            // shadow must not inherit a 30 px glow from a card far above it.
            out.push((r, reach.min(220.0) + 2.0));
        }
        return;
    }
    for c in &b.children {
        collect_fixed_rects(c, out, texts);
    }
}

/// Per owning element: the union of its text fragments' rects, how many
/// fragments there are, and a hash of their text and positions. Rebuild damage
/// compares these between the old and new layout, so a line that re-wrapped,
/// moved, or changed to equal-width text inside an unchanged box still
/// repaints its pixels.
fn text_fragment_hash(t: &veyra_layout::TextFragment) -> u64 {
    let mut h = 1469598103934665603u64;
    for b in t.text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    for v in [t.rect.x, t.rect.y, t.rect.w, t.rect.h] {
        h ^= v.to_bits() as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn text_owner_rects(
    tree: &LayoutTree,
) -> (HashMap<veyra_dom::NodeId, (Rect, usize, u64)>, u64, u64) {
    let mut out: HashMap<veyra_dom::NodeId, (Rect, usize, u64)> = HashMap::new();
    let mut bytes = 0u64;
    for t in &tree.texts {
        if let Some(owner) = t.owner {
            bytes += t.text.len() as u64;
            let h = text_fragment_hash(t);
            out.entry(owner)
                .and_modify(|e| {
                    e.0 = e.0.union(&t.rect);
                    e.1 += 1;
                    e.2 ^= h;
                })
                .or_insert((t.rect, 1, h));
        }
    }
    let runs = tree.texts.len() as u64;
    (out, runs, bytes)
}

fn fixed_ink(b: &LayoutBox, ink: &mut Option<Rect>, nodes: &mut HashSet<veyra_dom::NodeId>, reach: &mut f32) {
    let st = &b.style;
    for sh in &st.box_shadows {
        *reach = (*reach).max(sh.blur.abs() * 1.5 + sh.spread.abs() + sh.x.abs().max(sh.y.abs()));
    }
    if let Some(n) = b.node {
        // Text counts only where its element is visible.
        if st.visibility == veyra_css::values::Visibility::Visible {
            nodes.insert(n);
        }
    }
    let border = st.border_edges_width();
    // `visibility: hidden` hides the box itself; a descendant can still be
    // made visible again, so the walk continues below it.
    let visible = st.visibility == veyra_css::values::Visibility::Visible;
    let paints = visible
        && (st.background_color.a > 0
        || !st.background_layers.is_empty()
        || st.mask_image.is_some()
        || !st.box_shadows.is_empty()
        || border.top + border.right + border.bottom + border.left > 0.0
        || b.image.is_some()
        || b.svg.is_some()
        || b.form.is_some());
    if paints {
        *ink = Some(ink.map(|r| r.union(&b.rect)).unwrap_or(b.rect));
    }
    for c in &b.children {
        fixed_ink(c, ink, nodes, reach);
    }
}

/// Opaque background interiors inside a direct repaint region. A backdrop
/// fill under these pixels would be covered completely by the box's own
/// background, so it is skipped. The rect is inset by the corner radius so
/// only pixels the rounded background is guaranteed to cover are listed.
fn opaque_backdrop_rects(
    tree: &LayoutTree,
    scroll: Point,
    scale: f32,
    region: Rect,
) -> (Vec<Rect>, HashMap<usize, Vec<Rect>>) {
    fn walk(
        b: &LayoutBox,
        scroll: Point,
        scale: f32,
        region: Rect,
        clip: Rect,
        stack: &mut Vec<usize>,
        out: &mut Vec<Rect>,
        holes: &mut HashMap<usize, Vec<Rect>>,
    ) {
        let s = &b.style;
        if matches!(s.position, Position::Fixed | Position::Sticky)
            || s.opacity < 0.999
            || s.transform.is_some()
            || s.mask_image.is_some()
            || s.clip_hidden
            || s.visibility != Visibility::Visible
        {
            return;
        }
        let m = Rect::new(
            (b.rect.x - scroll.x) * scale,
            (b.rect.y - scroll.y) * scale,
            b.rect.w * scale,
            b.rect.h * scale,
        );
        let visible = clip.intersection(&region);
        // The root and body backgrounds can be propagated to the canvas fill
        // and skipped by the painter, so they do not cover the backdrop.
        let opaque_fill = s.background_color.a == 255
            || s.background_layers.iter().enumerate().any(|(i, layer)| {
                let full_area = s.background_origin_at(i) == BackgroundOrigin::BorderBox
                    || (!matches!(s.background_origin_at(i), BackgroundOrigin::ContentBox)
                        && b.border.top == 0.0
                        && b.border.right == 0.0
                        && b.border.bottom == 0.0
                        && b.border.left == 0.0);
                full_area
                    && layer.gradient.as_ref().is_some_and(|(_, stops)| {
                        !stops.is_empty() && stops.iter().all(|st| st.color.a == 255)
                    })
                    && matches!(
                        s.background_size_at(i),
                        BackgroundSize::Auto | BackgroundSize::Cover | BackgroundSize::Contain
                    )
            });
        if b.tag != "html"
            && b.tag != "body"
            && opaque_fill
            && s.background_clip == BackgroundClip::BorderBox
        {
            // The rounded box covers a central cross: a full-width band
            // between the top and bottom corner squares, plus a full-height
            // band between the left and right corner squares. Leaving the
            // corner squares to the layer underneath keeps antialiasing exact
            // without painting the whole corner-radius ring twice.
            let radius = (s.border_radius * scale).min(m.w.min(m.h) * 0.5);
            let bx0 = m.x.ceil().max(visible.x.ceil());
            let by0 = m.y.ceil().max(visible.y.ceil());
            let bx1 = m.right().floor().min(visible.right().floor());
            let by1 = m.bottom().floor().min(visible.bottom().floor());
            let mut covers = Vec::with_capacity(if radius > 0.0 { 2 } else { 1 });
            if radius <= 0.0 {
                if bx1 > bx0 && by1 > by0 {
                    covers.push(Rect::new(bx0, by0, bx1 - bx0, by1 - by0));
                }
            } else {
                let inset = radius.ceil();
                let x0 = (m.x + inset).ceil().max(visible.x.ceil());
                let y0 = (m.y + inset).ceil().max(visible.y.ceil());
                let x1 = (m.right() - inset).floor().min(visible.right().floor());
                let y1 = (m.bottom() - inset).floor().min(visible.bottom().floor());
                if x1 > x0 && by1 > by0 {
                    covers.push(Rect::new(x0, by0, x1 - x0, by1 - by0));
                }
                if bx1 > bx0 && y1 > y0 {
                    covers.push(Rect::new(bx0, y0, bx1 - bx0, y1 - y0));
                }
                // Also cut the largest pixel-aligned square inside each
                // rounded corner that the box covers fully. The rest of each
                // corner square stays painted so the antialias edge keeps the
                // backdrop it needs.
                let k = (0.5 + (radius - 0.5).max(0.0) / std::f32::consts::SQRT_2).floor();
                if k >= 1.0 {
                    let rx0 = (m.x + inset).ceil();
                    let ry0 = (m.y + inset).ceil();
                    let rx1 = (m.right() - inset).floor();
                    let ry1 = (m.bottom() - inset).floor();
                    let mut add_corner = |cx0: f32, cy0: f32| {
                        let x0 = cx0.max(bx0);
                        let y0 = cy0.max(by0);
                        let x1 = (cx0 + k).min(bx1);
                        let y1 = (cy0 + k).min(by1);
                        if x1 > x0 && y1 > y0 {
                            covers.push(Rect::new(x0, y0, x1 - x0, y1 - y0));
                        }
                    };
                    add_corner(rx0 - k, ry0 - k);
                    add_corner(rx1, ry0 - k);
                    add_corner(rx0 - k, ry1);
                    add_corner(rx1, ry1);
                }
            }
            for cover in covers {
                out.push(cover);
                // An opaque box also covers the solid background of every
                // ancestor, which is painted before it.
                for anc in stack.iter() {
                    holes.entry(*anc).or_default().push(cover);
                }
            }
        }
        let ptr = b as *const LayoutBox as usize;
        stack.push(ptr);
        let mut child_clip = clip;
        if b.clip {
            let p = b.padding_box();
            let clip_box = Rect::new(
                (p.x - scroll.x) * scale,
                (p.y - scroll.y) * scale,
                p.w * scale,
                p.h * scale,
            );
            child_clip = clip.intersection(&clip_box);
        }
        if !child_clip.is_empty() {
            for c in &b.children {
                walk(c, scroll, scale, region, child_clip, stack, out, holes);
            }
        }
        stack.pop();
    }
    let mut out = Vec::new();
    let mut holes = HashMap::new();
    if let Some(root) = &tree.root {
        let mut stack = Vec::new();
        walk(root, scroll, scale, region, region, &mut stack, &mut out, &mut holes);
    }
    (out, holes)
}

/// How far a box's ink can reach outside its own rectangle. A band repaint has
/// to redraw a box that lives just outside the band when its shadow reaches in,
/// so the band is widened by this much.
fn ink_margin(tree: &LayoutTree) -> f32 {
    fn walk(b: &LayoutBox, max: &mut f32) {
        for sh in &b.style.box_shadows {
            let reach = sh.blur.abs() * 1.5 + sh.spread.abs() + sh.x.abs().max(sh.y.abs());
            *max = (*max).max(reach);
        }
        for c in &b.children {
            walk(c, max);
        }
    }
    let mut max = 0.0;
    if let Some(root) = &tree.root {
        walk(root, &mut max);
    }
    (max + 12.0).min(220.0)
}

/// Shadow reach of the boxes that touch `r`, for expanding a damage rect
/// without inheriting the page's largest shadow.
fn local_ink_margin(tree: &LayoutTree, r: &Rect) -> f32 {
    fn walk(b: &LayoutBox, r: &Rect, max: &mut f32) {
        if !b.rect.intersection(r).is_empty() {
            for sh in &b.style.box_shadows {
                let reach = sh.blur.abs() * 1.5 + sh.spread.abs() + sh.x.abs().max(sh.y.abs());
                *max = (*max).max(reach);
            }
        }
        for c in &b.children {
            walk(c, r, max);
        }
    }
    let mut max = 0.0;
    if let Some(root) = &tree.root {
        walk(root, r, &mut max);
    }
    (max + 12.0).min(220.0)
}

/// Whether a viewport region can be served from document bands without
/// changing pixels: no horizontal scroll (the band width is the viewport
/// width), whole-pixel alignment of the scroll offset and band height, and a
/// full-width whole-pixel region.
fn bands_usable(dpr: f32, scroll: Point, canvas_width: usize, region: Rect) -> bool {
    if scroll.x != 0.0 {
        return false;
    }
    let scale = dpr.clamp(0.25, 8.0);
    let band_px = BAND_CSS_H * scale;
    if (band_px - band_px.round()).abs() > 0.01 {
        return false;
    }
    let sy_px = scroll.y * scale;
    if (sy_px - sy_px.round()).abs() > 0.01 {
        return false;
    }
    if region.x.abs() > 0.01 || (region.right() - canvas_width as f32).abs() > 0.01 {
        return false;
    }
    if (region.y - region.y.round()).abs() > 0.01 || (region.h - region.h.round()).abs() > 0.01 {
        return false;
    }
    true
}

/// Paint `region` into `canvas` from cached document bands, rasterising only
/// bands that are missing or whose content range was invalidated. Returns
/// false when the region cannot be served this way and the caller must use
/// the direct paint path.
fn paint_region_from_bands(
    cfg: &PaintConfig,
    canvas: &mut Canvas,
    region: Rect,
    band_cache: &RefCell<BandCache>,
    layout_epoch: u64,
    styles_epoch: u64,
) -> bool {
    if !bands_usable(cfg.scale, cfg.scroll, canvas.width, region) {
        return false;
    }
    let scale = cfg.scale.clamp(0.25, 8.0);
    let band_px = BAND_CSS_H * scale;
    let bh = band_px.round() as usize;
    let sy_px = (cfg.scroll.y * scale).round() as i32;
    let py_start = region.y.round() as i32;
    let py_end = py_start + region.h.round() as i32;
    if py_start < 0 || py_end as usize > canvas.height || py_end <= py_start || bh == 0 {
        return false;
    }
    let doc_top = cfg.scroll.y + py_start as f32 / scale;
    let doc_bottom = cfg.scroll.y + py_end as f32 / scale;
    let first = (doc_top / BAND_CSS_H).floor() as i32;
    let last = ((doc_bottom - 0.0001) / BAND_CSS_H).floor() as i32;
    if last < first {
        return false;
    }
    let x1 = cfg.viewport.w.ceil() as i32;
    let bg = page_background(cfg.tree, cfg.background);
    let row_bytes = canvas.width * 4;
    let mut covered = 0i32;
    for idx in first..=last {
        let y0 = idx * BAND_CSS_H as i32;
        let key = BandKey {
            layout: layout_epoch,
            styles: styles_epoch,
            x0: 0,
            y0,
            x1,
            y1: y0 + BAND_CSS_H as i32,
        };
        let shift = sy_px - (y0 as f32 * scale).round() as i32;
        let lo = py_start.max(-shift);
        let hi = py_end.min(bh as i32 - shift);
        if hi <= lo {
            continue;
        }
        let mut hit = false;
        let mut copied = 0i32;
        {
            let mut bc = band_cache.borrow_mut();
            bc.tick = bc.tick.wrapping_add(1);
            let tick = bc.tick;
            if let Some(entry) = bc.entries.get_mut(&y0) {
                if entry.key == key {
                    entry.last_used = tick;
                    for py in lo..hi {
                        let sy = (py + shift) as usize;
                        let src = sy * row_bytes;
                        let dst = py as usize * row_bytes;
                        canvas.pixels[dst..dst + row_bytes]
                            .copy_from_slice(&entry.canvas.pixels[src..src + row_bytes]);
                    }
                    copied = hi - lo;
                    hit = true;
                }
            }
            if hit {
                bc.reused += 1;
            }
        }
        if hit {
            covered += copied;
            continue;
        }
        let mut fresh = Canvas::new(canvas.width, bh);
        if bg != veyra_common::Color::WHITE {
            fresh.fill(bg);
        }
        let band_cfg = PaintConfig {
            tree: cfg.tree,
            fonts: cfg.fonts,
            images: cfg.images,
            viewport: cfg.viewport,
            scroll: Point::new(0.0, y0 as f32),
            scale: cfg.scale,
            background: cfg.background,
            caret: cfg.caret,
            text_selection: cfg.text_selection,
            text_caret: cfg.text_caret,
            canvases: cfg.canvases,
            cache: cfg.cache,
            paint_key: cfg.paint_key,
            opaque_holes: None,
            opaque_covers: None,
        };
        let band_bounds = fresh.bounds();
        let fresh = paint_region(&band_cfg, fresh, band_bounds, FixedMode::Skip);
        for py in lo..hi {
            let sy = (py + shift) as usize;
            let src = sy * row_bytes;
            let dst = py as usize * row_bytes;
            canvas.pixels[dst..dst + row_bytes]
                .copy_from_slice(&fresh.pixels[src..src + row_bytes]);
        }
        covered += hi - lo;
        let mut bc = band_cache.borrow_mut();
        bc.tick = bc.tick.wrapping_add(1);
        let tick = bc.tick;
        bc.rasterised += 1;
        if !bc.entries.contains_key(&y0) && bc.entries.len() >= BAND_CACHE_MAX {
            if let Some((&old, _)) = bc.entries.iter().min_by_key(|(_, e)| e.last_used) {
                bc.entries.remove(&old);
            }
        }
        bc.entries.insert(y0, BandEntry { key, canvas: fresh, last_used: tick });
    }
    if covered != py_end - py_start {
        return false;
    }
    true
}

impl Drop for Page {
    /// Breaks the reference cycles a finished page leaves behind.
    ///
    /// Every element script touched has a wrapper whose native methods capture
    /// the page state, every listener holds a callback that reaches the global
    /// object, and the global object reaches the state again through its
    /// bindings. With `Rc`, dropping the `Page` therefore freed almost nothing:
    /// a navigation kept ~78 MB (the document, layout, images and a 70 MB font
    /// system) alive for the rest of the process. Nothing can observe the page
    /// after this point, so the roots are cleared explicitly.
    fn drop(&mut self) {
        if let Ok(s) = self.state.try_borrow() {
            let workers = s.workers.clone();
            let sw = s.service_workers.clone();
            let cid = s.sw_client_id;
            drop(s);
            if let Some(reg) = sw {
                reg.close_client(cid);
            }
            workers.borrow_mut().terminate_all();
        }
        self.js.host.ws_shutdown();
        self.js.host.es_shutdown();
        // Collect the JS values the engine holds outside the interpreter (DOM
        // wrappers, listeners, observers, custom-element constructors) before
        // clearing them, so the interpreter's graph walk can detach them too.
        let js_roots: Vec<veyra_js::Value> = match self.state.try_borrow() {
            Ok(s) => {
                let mut roots: Vec<veyra_js::Value> = s
                    .wrappers
                    .values()
                    .cloned()
                    .chain(s.listeners.iter().map(|l| l.callback.clone()))
                    .chain(s.custom_elements.values().cloned())
                    .chain(s.interface_protos.values().cloned())
                    .chain(s.element_protos.values().cloned())
                    .chain(s.svg_element_protos.values().cloned())
                    .chain(s.dom_api_objects.values().map(|o| veyra_js::Value::Object(o.clone())))
                    .chain(s.constructing_element.iter().cloned())
                    .collect();
                for observer in &s.observers {
                    roots.push(observer.callback.clone());
                    if let Some(owner) = &observer.owner {
                        roots.push(owner.clone());
                    }
                }
                roots
            }
            Err(_) => Vec::new(),
        };
        self.js.shutdown_with_roots(&js_roots);
        for mut world in self.extension_worlds.drain(..) {
            world.js.shutdown_with_roots(&[]);
        }
        if let Ok(mut s) = self.state.try_borrow_mut() {
            s.wrappers.clear();
            s.dom_api_objects.clear();
            s.gl_canvases.clear();
            s.gl_pending.clear();
            s.listeners.clear();
            s.observers.clear();
            s.custom_elements.clear();
            s.custom_element_waiters.clear();
            s.pending_slotted.clear();
            s.host_overrides.clear();
            s.observer_queues.clear();
            s.pending_scripts.clear();
            s.executed_scripts.clear();
            s.adopted_sheets.clear();
            s.net_css.clear();
            s.extra_css.clear();
            s.boxes.clear();
            s.text_owner_sigs.clear();
            s.metrics.clear();
            s.flush_tree = None;
            s.shadow_modes.clear();
            s.interface_protos.clear();
            s.element_protos.clear();
            s.attribute_changes.clear();
            s.upgraded_elements.clear();
            s.images.clear();
            s.storage.clear();
            s.session_storage.clear();
            s.form_values.clear();
            s.checked.clear();
            s.doc.reset();
            s.styles.clear_author_sheets();
            s.fonts = None;
            s.client = None;
        }
        self.fonts.clear();
        self.console.borrow_mut().clear();
        self.errors.clear();
        self.module_cache.clear();
        self.module_records.clear();
        self.module_namespaces.clear();
        self.edge_namespaces.clear();
        self.import_map.clear();
        self.font_bytes.clear();
        self.pending_fonts.clear();
        self.script_texts.clear();
        self.paint_cache = None;
        self.band_cache.borrow_mut().clear();
        self.layout_generation += 1;
        self.layout = None;
        LIVE_PAGES.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Builds the scroll/view timeline geometry snapshot from the last layout's
/// boxes and metrics, then stores it in the style engine. Returns true when
/// the snapshot changed and animated targets were queued for restyle.
pub(crate) fn update_timeline_env_from_state(
    st: &Rc<RefCell<DomState>>,
    viewport: Size,
) -> bool {
    let env = {
        let s = st.borrow();
        if !s.styles.has_scroll_timeline_animations() {
            drop(s);
            st.borrow_mut().styles.clear_timeline_env();
            return false;
        }
        let mut nodes: HashMap<veyra_dom::NodeId, veyra_css::cascade::TimelineNode> =
            HashMap::new();
        for (order, n) in s.doc.elements_in_document_order().into_iter().enumerate() {
            let Some(m) = s.layout_metrics().get(&n) else { continue };
            let rect = m.border_box;
            if rect.w <= 0.0 && rect.h <= 0.0 && s.layout_boxes().get(&n).is_none() {
                continue;
            }
            let pad = rect.inset(&m.border);
            let style = s.styles.style(n);
            use veyra_css::values::Overflow;
            let is_scroll = matches!(
                style.overflow_x,
                Overflow::Auto | Overflow::Scroll | Overflow::Hidden
            ) || matches!(
                style.overflow_y,
                Overflow::Auto | Overflow::Scroll | Overflow::Hidden
            );
            let tag = s.doc.tag_name(n);
            nodes.insert(
                n,
                veyra_css::cascade::TimelineNode {
                    parent: None,
                    order,
                    rect: pad,
                    scroll_size: Size::new(pad.w.max(m.scroll.w), pad.h.max(m.scroll.h)),
                    is_scroll_container: is_scroll,
                    root_scroller: tag == "html" || tag == "body",
                    scroll: s
                        .element_scroll
                        .get(&n)
                        .copied()
                        .unwrap_or(Point::ZERO),
                },
            );
        }
        let mut parents: Vec<(veyra_dom::NodeId, Option<veyra_dom::NodeId>)> = Vec::new();
        for n in nodes.keys().copied().collect::<Vec<_>>() {
            let mut cur = s.doc.parent(n);
            let mut found = None;
            while let Some(p) = cur {
                if nodes.contains_key(&p) {
                    found = Some(p);
                    break;
                }
                cur = s.doc.parent(p);
            }
            parents.push((n, found));
        }
        for (n, p) in parents {
            if let Some(node) = nodes.get_mut(&n) {
                node.parent = p;
            }
        }
        let root_node = nodes
            .iter()
            .find(|(n, node)| node.root_scroller && s.doc.tag_name(**n) == "html")
            .map(|(n, _)| *n);
        veyra_css::cascade::TimelineEnv {
            viewport,
            root_scroll: s.scroll,
            root_content_size: s.content_size,
            root_node,
            nodes,
        }
    };
    let mut s = st.borrow_mut();
    if s.styles.set_timeline_env(env) {
        let targets = s.styles.scroll_timeline_animation_nodes();
        for n in targets {
            s.mark_style_dirty(n);
        }
        true
    } else {
        false
    }
}

impl Page {
    pub fn load(url: &str, opts: LoadOptions) -> Page {
        Self::load_with_client(
            Arc::new(Client::new().unwrap_or_else(|_| Client::default())),
            url,
            opts,
        )
    }

    /// Loads a page to completion on the calling thread: what the CLI and the
    /// comparison harness want, and what an interactive shell replaces with
    /// `start_load` + `poll_load` so it can keep painting.
    /// Releases spare capacity in per-tab DOM, style and layout structures
    /// after a load settles. Content and behavior stay the same.
    pub fn shrink_memory(&mut self) {
        let mut s = self.state.borrow_mut();
        s.doc.shrink_to_fit();
        s.styles.shrink_to_fit();
        s.boxes.shrink_to_fit();
        s.flush_dirty.shrink_to_fit();
        s.dirty_nodes.shrink_to_fit();
        s.element_only.shrink_to_fit();
        s.paint_patch.shrink_to_fit();
        s.layout_dirty.shrink_to_fit();
        if let Some((_, t)) = s.flush_tree.as_mut() { t.shrink_to_fit(); }
        drop(s);
        if let Some(t) = self.layout.as_mut() { t.shrink_to_fit(); }
    }

    pub fn load_with_client(client: Arc<Client>, url: &str, opts: LoadOptions) -> Page {
        Self::load_inner(client, url, opts, None)
    }

    /// Loads a page and, before any of its scripts run, installs the extension
    /// bridge when the URL is a `chrome-extension://` document. The browser
    /// uses this path; a bare `Page::load` has no extension host to bridge to.
    pub fn load_with_extension_host(
        client: Arc<Client>,
        url: &str,
        opts: LoadOptions,
        host: Rc<RefCell<crate::extensions::ExtensionHost>>,
    ) -> Page {
        Self::load_inner(client, url, opts, Some(host))
    }

    fn load_inner(
        client: Arc<Client>,
        url: &str,
        opts: LoadOptions,
        extension_host: Option<Rc<RefCell<crate::extensions::ExtensionHost>>>,
    ) -> Page {
        let started = Instant::now();
        let fetch_started = Instant::now();
        let sw_nav = opts
            .service_workers
            .clone()
            .unwrap_or_else(crate::service_worker::default_registry);
        let loaded = fetch_document_with_service_worker_arc(
            &client,
            url,
            &opts.extensions,
            Some(&sw_nav),
        );
        let fetch_ms = fetch_started.elapsed().as_millis() as u64;
        let mut page = Page::start_load(client, loaded, opts);
        page.timings.fetch_ms = fetch_ms;
        if let Some(host) = extension_host {
            crate::extensions::attach_extension_page(&host, &mut page);
            // Content scripts run before `poll_load` dispatches
            // DOMContentLoaded, as `run_at: document_start` requires. This
            // synchronous load path used to attach them after the whole load,
            // so a content script's DOMContentLoaded listener never fired.
            crate::extensions::attach_page(&host, &mut page);
        }
        // Batch callers normally get the unbudgeted path so timing is
        // reproducible; `VEYRA_LOAD_BUDGET_MS` opts into the windowed pacing for
        // probing a page that would otherwise take minutes to settle.
        if let Some(ms) = std::env::var("VEYRA_LOAD_BUDGET_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            page.set_frame_budget(Some(Duration::from_millis(ms)));
        }
        while page.poll_load() == LoadStep::Pending {}
        page.shrink_memory();
        page.load_ms = started.elapsed().as_millis() as u64;
        page.timings.load_ms = page.load_ms;
        page
    }

    /// Builds a page from a document already in memory and queues the rest of
    /// the load: stylesheets, images, scripts, modules and the first layout.
    /// `poll_load` then runs one bounded slice at a time.
    pub fn start_load(client: Arc<Client>, loaded: LoadedDocument, opts: LoadOptions) -> Page {
        let started = Instant::now();
        let LoadedDocument { response, url, status, error: load_error } = loaded;
        // `Document.contentType` is the response MIME type, not always HTML.
        // JSON viewer extensions branch on it before formatting a document.
        let ctype = response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.split(';').next().unwrap_or(value).trim().to_ascii_lowercase())
            .unwrap_or_default();
        let raw = String::from_utf8_lossy(&response.body).to_string();
        // Kept before `raw` is consumed below: save-page-as and view-source
        // both show the bytes the server sent.
        let source = raw.clone();
        // Chromium does not parse a JSON or plain-text response as HTML: it
        // puts the escaped text in one `<pre>` (with pre-wrap). Content scripts
        // such as JSON Viewer look for exactly that element and replace it.
        let html = if is_text_document(&ctype) {
            format!(
                "<!doctype html><html><head></head><body><pre style=\"word-wrap: break-word; white-space: pre-wrap;\">{}</pre></body></html>",
                escape_html(&raw)
            )
        } else {
            raw
        };
        let (mut doc, stats) = parse_document(&html, url.clone());
        if !ctype.is_empty() {
            doc.content_type = ctype;
        }
        // `VEYRA_DEBUG_STARTUP=1` splits the fixed cost of building a page:
        // parsing, the font database, the bindings and the prelude. It prints
        // to stderr and nothing else.
        let startup_started = Instant::now();
        let debug_startup = std::env::var_os("VEYRA_DEBUG_STARTUP").is_some();
        let startup = |phase: &str| {
            if debug_startup {
                eprintln!("STARTUP {phase} ms={}", startup_started.elapsed().as_millis());
            }
        };
        startup("parse");
        let state = Rc::new(RefCell::new(DomState::new(doc, opts.viewport)));
        state.borrow_mut().dpr = opts.dpr.clamp(0.5, MAX_DPR);
        state.borrow_mut().storage_dir = opts.storage_dir.clone();
        state.borrow_mut().client = Some(client.clone());
        {
            let hub = match opts.port_hub.clone() {
                Some(h) => h,
                None => crate::service_worker::default_hub(),
            };
            let shared = match opts.shared_workers.clone() {
                Some(s) => s,
                None => {
                    static DEFAULT_SHARED: std::sync::OnceLock<
                        std::sync::Arc<crate::worker::SharedWorkerRegistry>,
                    > = std::sync::OnceLock::new();
                    DEFAULT_SHARED
                        .get_or_init(|| {
                            std::sync::Arc::new(crate::worker::SharedWorkerRegistry::new(
                                hub.clone(),
                            ))
                        })
                        .clone()
                }
            };
            state.borrow_mut().workers = Rc::new(RefCell::new(
                crate::worker::WorkerRegistry::with_hub(hub, shared),
            ));
        }
        let sw_registry = opts
            .service_workers
            .clone()
            .unwrap_or_else(crate::service_worker::default_registry);
        let sw_client_id = {
            let owner = state.borrow().workers.borrow().owner();
            sw_registry.register_client(&origin_of(&url.to_string()), &url.to_string(), owner)
        };
        state.borrow_mut().service_workers = Some(sw_registry.clone());
        state.borrow_mut().sw_client_id = sw_client_id;
        let fonts = Rc::new(FontSystem::new());
        startup("fonts");
        state.borrow_mut().canvas_fonts = Some(fonts.clone());
        {
            // `ch`/`ex` in a declaration are advances in the element's own font
            // stack, so the cascade asks the font system for them.
            let fonts = fonts.clone();
            veyra_css::values::set_font_ratio_source(Some(Rc::new(
                move |family: &str, weight: u16, italic: bool, size: f32| {
                    if family.trim().is_empty() || !(size > 0.0) {
                        return None;
                    }
                    let spec = veyra_layout::FontSpec {
                        family: family.to_string(),
                        size,
                        weight,
                        italic,
                        letter_spacing: 0.0,
                    };
                    // Chromium grid-fits advances to whole pixels before using
                    // them for `ch`/`ex` (Mona Sans' "0" is 33.096px at 56px in
                    // weight 400 but `16ch` there is 512px, i.e. 32px each), so
                    // truncate the raw advance the same way.
                    let zero = veyra_layout::TextMeasure::measure(&*fonts, "0", &spec).trunc();
                    let x = veyra_layout::TextMeasure::measure(&*fonts, "x", &spec).trunc();
                    if zero > 0.0 && x > 0.0 {
                        Some((zero / size, x / size))
                    } else {
                        None
                    }
                },
            )));
        }
        state.borrow_mut().fonts = Some(fonts.clone());
        if response.status >= 400 {
            state.borrow_mut().dirty = true;
        }
        let logs = Rc::new(RefCell::new(Vec::new()));
        let net_fetch: Rc<RefCell<(u64, u64)>> = Rc::new(RefCell::new((0, 0)));
        let host = PageHost {
            client: client.clone(),
            blobs: state.borrow().blob_urls.clone(),
            logs: logs.clone(),
            start: started,
            seed: 0x9e3779b97f4a7c15,
            base: url.to_string(),
            storage_dir: opts.storage_dir.clone(),
            extension_packages: opts.extensions.clone(),
            extension_war: opts.extensions_war.clone(),
            ws: veyra_net::WebSocketManager::new(client.tls_config()),
            es: veyra_net::EventSourceManager::new(client.clone()),
            service_workers: Some(sw_registry.clone()),
            sw_client_id,
            net_fetch: net_fetch.clone(),
        };
        let mut js = Interp::new(Box::new(host));
        js.set_now(0.0);
        {
            // Engine bindings are created directly on the interpreter, outside
            // any eval/call guard, so register them with this page too.
            let _registry = js.enter_registry();
            bindings::install(&mut js, state.clone());
        }
        startup("bindings");
        {
            let st = state.clone();
            js.checkpoint_hook = Some(Rc::new(move |it: &mut Interp| crate::event_api::deliver_mutation_records(it, &st)));
        }
        // Standard APIs written in JS over the native bindings (see the file).
        // The two protocol wrappers can be switched off from the shell so a
        // runaway page can be bisected without a rebuild:
        // `VEYRA_STUB_STRWRAP=1` and `VEYRA_STUB_REWRAP=1`.
        for (flag, global) in [
            ("VEYRA_STUB_STRWRAP", "__VEYRA_STUB_STRWRAP"),
            ("VEYRA_STUB_REWRAP", "__VEYRA_STUB_REWRAP"),
        ] {
            if std::env::var_os(flag).is_some() {
                let _ = js.eval_script(&format!("globalThis.{global} = true"));
            }
        }
        let prelude_error = run_prelude(&mut js).err().map(|e| format!("prelude: {e}"));
        startup("prelude");
        let ws_pump = js.get_global("__veyraWebSocketPump").unwrap_or(Value::Null);
        let es_pump = js.get_global("__veyraEventSourcePump").unwrap_or(Value::Null);

        let mut page = Page {
            url: url.clone(),
            source,
            extensions_attached: false,
            status,
            viewport: opts.viewport,
            dpr: opts.dpr.clamp(0.5, MAX_DPR),
            state,
            js,
            ws_pump,
            es_pump,
            extension_worlds: Vec::new(),
            extension_errors: Vec::new(),
            extension_packages: opts.extensions.clone(),
            extension_war: opts.extensions_war.clone(),
            extension_host: None,
            deferred_content: Vec::new(),
            extension_page: false,
            fonts,
            printing: false,
            layout: None,
            layout_epoch: 0,
            client,
            errors: prelude_error.into_iter().collect(),
            console: logs,
            scripts_run: 0,
            modules_skipped: 0,
            load_ms: 0,
            timings: PageTimings { parse_ms: stats.parse_ms, ..PageTimings::default() },
            net_fetch,
            started,
            css_seen: HashSet::new(),
            faces_registered: HashSet::new(),
            font_bytes: HashMap::new(),
            fonts_loaded: 0,
            resolved_styles: HashMap::new(),
            resolved_pseudos: HashMap::new(),
            resolved_fonts_loaded: 0,
            used_faces: HashSet::new(),
            font_ratios_cache: None,
            inline_font_styles: Vec::new(),
            inline_font_styles_scanned: false,
            fonts_ms: 0,
            pending_fonts: Vec::new(),
            faces_seen: HashSet::new(),
            image_events_seen: 0,
            last_scroll_event: Point::new(0.0, 0.0),
            script_texts: Vec::new(),
            // The settings page is browser chrome: its controls must work even
            // when the JavaScript sandbox blocks scripts for the page.
            scripts_enabled: opts.scripts
                || (url.scheme == "veyra"
                    && matches!(crate::page::veyra_page_name(&url), "settings" | "downloads")),
            max_script_bytes: opts.max_script_bytes,
            module_cache: HashMap::new(),
            module_records: HashMap::new(),
            module_namespaces: HashMap::new(),
            edge_namespaces: HashMap::new(),
            import_map: HashMap::new(),
            paint_cache: None,
            layout_generation: 0,
            paint_snapshot_cache: std::cell::RefCell::new(veyra_paint::PaintCache::default()),
            band_cache: std::cell::RefCell::new(BandCache::default()),
            recorded: None,
            paint_scroll: Point::new(-1.0, -1.0),
            paint_viewport: Size::new(0.0, 0.0),
            paint_dpr: 0.0,
            paint_background: veyra_common::Color::WHITE,
            paint_margin: 12.0,
            rebuild_damage: None,
            lifecycle_scan: u64::MAX,
            paint_stale: false,
            image_attempts: HashSet::new(),
            painted_caret: None,
            drag: None,
            press_pos: None,
            press_moved: false,
            last_press: None,
            loading: true,
            load_jobs: None,
            preload_scanned: false,
            frame_budget: None,
            image_fetcher: None,
            image_inflight: HashSet::new(),
        };
        if let Some(e) = load_error {
            page.errors.push(format!("navigation: {e}"));
        }
        // User scripts run here, before the first `poll_load`: they act as
        // `run_at: document_start` scripts in the page's own world, so a
        // page script cannot observe them arriving late.
        let user_scripts_started = Instant::now();
        for script in &opts.user_scripts {
            if !crate::settings::applies(script, &page.url) {
                continue;
            }
            match page.js.eval_script(&script.source) {
                Ok(_) => page.scripts_run += 1,
                Err(e) => page
                    .errors
                    .push(format!("user script {}: {e}", script.name)),
            }
        }
        page.timings.script_ms +=
            user_scripts_started.elapsed().as_millis() as u64;
        // `prefers-color-scheme` starts from the browser theme, so a page that
        // ships a dark variant renders it on its first paint.
        if let Some(settings) = opts.settings.as_ref() {
            let dark = settings.borrow().prefers_dark();
            page.state.borrow_mut().media_dark = dark;
        }
        // `veyra://downloads` gets its own bridge over the download list.
        if page.url.scheme == "veyra" && crate::page::veyra_page_name(&page.url) == "downloads" {
            if let Some(list) = opts.downloads.clone() {
                crate::downloads::install_bridge(&mut page.js, list);
            }
        }
        // `veyra://settings` is the only document with the settings bridge.
        if page.url.scheme == "veyra" && crate::page::veyra_page_name(&page.url) == "settings" {
            let settings = opts.settings.clone().unwrap_or_else(|| {
                Rc::new(RefCell::new(crate::settings::Settings::default()))
            });
            let host = opts
                .extension_host
                .clone()
                .unwrap_or_else(|| crate::extensions::ExtensionHost::new(None));
            crate::settings::install_bridge(&mut page.js, settings, host);
        }
        page.load_jobs = Some(page.new_load_jobs());
        LIVE_PAGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        page
    }

    /// Advances an in-progress load by one bounded step. A shell calls this
    /// once per frame, so the window paints, scrolls and accepts input between
    /// steps instead of freezing until a heavy page has booted.
    pub fn poll_load(&mut self) -> LoadStep {
        if !self.preload_scanned {
            self.preload_scanned = true;
            let controlled = {
                let s = self.state.borrow();
                s.service_workers
                    .as_ref()
                    .map(|r| r.has_controller(s.sw_client_id))
                    .unwrap_or(false)
            };
            if !controlled {
                let opts = LoadOptions { viewport: self.viewport, scripts: self.scripts_enabled, ..LoadOptions::default() };
                prefetch_subresources(&self.client, &self.state.borrow(), &opts);
            }
        }
        self.drain_image_fetches();
        let Some(mut jobs) = self.load_jobs.take() else {
            return LoadStep::Done;
        };
        let step = self.run_load_step(&mut jobs);
        if step == LoadStep::Pending {
            self.load_jobs = Some(jobs);
        }
        step
    }

    fn run_load_step(&mut self, jobs: &mut LoadJobs) -> LoadStep {
        if std::env::var_os("VEYRA_DEBUG_STEPS").is_none() {
            return self.load_step_once(jobs);
        }
        let phase = jobs.phase;
        let started = Instant::now();
        let step = self.load_step_once(jobs);
        let name = match phase {
            LoadPhase::Stylesheets => "stylesheets",
            LoadPhase::Images => "images",
            LoadPhase::Scripts => "scripts",
            LoadPhase::Modules => "modules",
            LoadPhase::Finish => "finish",
        };
        eprintln!("STEP {name} ms={} step={step:?}", started.elapsed().as_millis());
        step
    }

    /// In the window, a page that keeps the interpreter busy must not postpone
    /// its first paint forever: once the load has spent its script allowance,
    /// the rest of the queue is skipped and the document is laid out with what
    /// ran. Batch callers have no allowance and execute everything.
    fn script_budget_spent(&self, jobs: &LoadJobs) -> bool {
        if self.frame_budget.is_none() {
            return false;
        }
        let budget = std::env::var("VEYRA_LOAD_SCRIPT_BUDGET_MS")
            .ok()
            .and_then(|v| v.parse::<u128>().ok())
            .unwrap_or(8000);
        jobs.script_ms >= budget
    }

    fn load_step_once(&mut self, jobs: &mut LoadJobs) -> LoadStep {
        match jobs.phase {
            LoadPhase::Stylesheets => {
                if let Some((url, media, activates_on_load)) = jobs.links.next() {
                    if media.is_empty()
                        || crate::style_api::media_matches(&media, self.viewport, false)
                        || activates_on_load
                    {
                        self.fetch_css(url);
                    }
                    return LoadStep::Pending;
                }
                jobs.phase = LoadPhase::Images;
                LoadStep::Pending
            }
            LoadPhase::Images => {
                if self.load_images_step(image_step_budget_ms()) == 0 {
                    jobs.phase = LoadPhase::Scripts;
                }
                LoadStep::Pending
            }
            LoadPhase::Scripts => {
                if let Some(job) = jobs.scripts.next() {
                    if self.scripts_enabled && !self.script_budget_spent(jobs) {
                        let started = Instant::now();
                        self.run_script_element(job);
                        jobs.script_ms += started.elapsed().as_millis();
                    }
                    return LoadStep::Pending;
                }
                if !jobs.import_map_done {
                    jobs.import_map_done = true;
                    self.collect_import_map();
                }
                jobs.phase = LoadPhase::Modules;
                LoadStep::Pending
            }
            LoadPhase::Modules => {
                if let Some(job) = jobs.modules.next() {
                    if self.scripts_enabled && !self.script_budget_spent(jobs) {
                        let started = Instant::now();
                        self.run_module_entry(job);
                        jobs.script_ms += started.elapsed().as_millis();
                    }
                    return LoadStep::Pending;
                }
                if self.has_pending_module_runs() {
                    self.settle_pending_modules();
                }
                jobs.phase = LoadPhase::Finish;
                LoadStep::Pending
            }
            LoadPhase::Finish => {
                let trace = std::env::var_os("VEYRA_DEBUG_LOAD").is_some();
                let t = Instant::now();
                if trace { eprintln!("LOAD stage=scripts-complete ms={} script_ms={}", t.elapsed().as_millis(), jobs.script_ms); }
                self.finish_load();
                self.loading = false;
                self.load_ms = self.started.elapsed().as_millis() as u64;
                self.timings.load_ms = self.load_ms;
                if trace { eprintln!("LOAD stage=done ms={} total={} script_ms={} rss_mb={}", t.elapsed().as_millis(), self.load_ms, jobs.script_ms, rss_mb()); }
                LoadStep::Done
            }
        }
    }

    /// Queues the load stages for this document in the order a browser runs
    /// them: stylesheets, images, classic scripts, module entries, then the
    /// first layout. Everything is captured up front, exactly like the
    /// synchronous loader used to do before it walked each list.
    fn new_load_jobs(&mut self) -> LoadJobs {
        let links = self.stylesheet_links();
        LoadJobs {
            phase: LoadPhase::Stylesheets,
            links: links.into_iter(),
            scripts: self.script_jobs().into_iter(),
            modules: self.module_jobs().into_iter(),
            import_map_done: false,
            script_ms: 0,
        }
    }

    pub fn title(&self) -> String {
        let title = self.state.borrow().title.clone();
        if title.is_empty() {
            self.url.to_string()
        } else {
            title
        }
    }

    pub fn scroll(&self) -> Point {
        self.state.borrow().scroll
    }

    pub fn content_size(&self) -> Size {
        self.layout.as_ref().map(|l| l.content_size).unwrap_or(self.viewport)
    }

    pub fn max_scroll(&self) -> Point {
        let content = self.content_size();
        Point::new(
            (content.w - self.viewport.w).max(0.0),
            (content.h - self.viewport.h).max(0.0),
        )
    }

    pub fn set_scroll(&mut self, p: Point) {
        let max = self.max_scroll();
        // Whole pixels: a fractional offset (the clamp at the end of a page
        // whose height is 2003.4px) defeats the shift-the-bitmap scroll path
        // and repaints the whole viewport on every wheel notch.
        let p = Point::new(
            p.x.clamp(0.0, max.x.floor()).round(),
            p.y.clamp(0.0, max.y.floor()).round(),
        );
        {
            let mut s = self.state.borrow_mut();
            s.set_scroll_offset(p);
            s.notify_timeline_scroll(Some(p), None);
        }
    }

    pub fn scroll_by(&mut self, dx: f32, dy: f32) {
        let p = self.scroll();
        self.set_scroll(Point::new(p.x + dx, p.y + dy));
    }

    pub fn resize(&mut self, viewport: Size) {
        let changed = self.viewport != viewport;
        self.viewport = viewport;
        self.state.borrow_mut().viewport = viewport;
        self.rebuild();
        self.set_scroll(self.scroll());
        if changed && !self.loading {
            if let Err(e) = fire_event(&mut self.js, &self.state, WINDOW, "resize", false) {
                self.errors.push(format!("resize: {e}"));
            }
        }
    }

    /// Sets the device-pixel ratio without touching CSS layout. The next paint
    /// and the page's `devicePixelRatio` read use the new value; images and
    /// text are re-rasterised at the new density.
    pub fn set_dpr(&mut self, dpr: f32) {
        let dpr = dpr.clamp(0.5, MAX_DPR);
        if (dpr - self.dpr).abs() < 0.001 {
            return;
        }
        self.dpr = dpr;
        self.state.borrow_mut().dpr = dpr;
        self.paint_cache = None;
        self.band_cache.borrow_mut().clear();
        self.recorded = None;
        self.paint_dpr = 0.0;
        self.layout_generation += 1;
    }

    /// Sets the value `prefers-color-scheme` reports. The next paint restyles
    /// the document, because a media query can change any element's rules.
    pub fn set_media_dark(&mut self, dark: bool) {
        if self.state.borrow().media_dark == dark {
            return;
        }
        {
            let mut s = self.state.borrow_mut();
            s.media_dark = dark;
            s.dirty = true;
            s.styles.set_prefers_dark(dark);
            s.restyle_all();
        }
        self.paint_cache = None;
        self.band_cache.borrow_mut().clear();
        self.recorded = None;
        self.paint_stale = true;
        self.layout_generation += 1;
    }

    /// Rebuilds the scroll/view timeline geometry snapshot after layout and
    /// marks animated targets dirty when the snapshot moved.
    fn refresh_timeline_env(&mut self) {
        update_timeline_env_from_state(&self.state, self.viewport);
    }

    pub fn rebuild(&mut self) {
        let trace = std::env::var_os("VEYRA_DEBUG_LOAD").is_some();
        let t0 = std::time::Instant::now();
        let cpu_style_start = thread_cpu_ns();
        let mut fixed_borrows = 0u64;
        let mut fixed_damage_boxes = 0u64;
        let mut fixed_damage_text_runs = 0u64;
        let mut fixed_damage_text_bytes = 0u64;
        let mut fixed_damage_patches = 0u64;
        let mut fixed_damage_rects = 0u64;
        let mut fixed_damage_full = 0u64;
        let mut next_boxes: Option<veyra_dom::NodeMap<Rect>> = None;
        let mut next_metrics: Option<veyra_dom::NodeMap<veyra_layout::ElementMetrics>> = None;
        let mut fixed_boxes_cloned = 0u64;
        let mut fixed_dirty_roots = 0u64;
        let mut fixed_epoch_ops = 0u64;
        let mut box_path_calls = 0u64;
        let mut box_path_visits = 0u64;
        macro_rules! state_ref {
            () => {{
                fixed_borrows += 1;
                self.state.borrow()
            }};
        }
        macro_rules! state_mut {
            () => {{
                fixed_borrows += 1;
                self.state.borrow_mut()
            }};
        }
        // The flush tree is the live geometry source between paints. Move its
        // maps into the paint-side cache here, once per rebuild, instead of
        // copying every box and metric out after each patch flush.
        {
            let mut s = state_mut!();
            if let Some((_, tree)) = s.flush_tree.take() {
                s.boxes = tree.boxes;
                s.metrics = tree.metrics;
            }
        }
        // What the last painted frame covered, so the new layout can be
        // compared box by box and only the moved ones repainted. Keeping the
        // bitmap when there is no old layout (a load) or the viewport changed
        // is pointless: those rebuilds repaint everything.
        let damage_source = if self.paint_cache.is_some() {
            match self.layout.as_ref().filter(|l| l.viewport == self.viewport) {
                Some(_) => {
                    // Text signatures belong to the previous painted layout
                    // even if a synchronous read refreshed the geometry.
                    let mut s = state_mut!();
                    let old_boxes = std::mem::take(&mut s.boxes);
                    let old_texts_map = std::mem::take(&mut s.text_owner_sigs);
                    Some((old_boxes, old_texts_map))
                }
                None => None,
            }
        } else {
            None
        };
        let old_clip_map = if damage_source.is_some() {
            self.layout.as_ref().map(build_clip_map)
        } else {
            None
        };
        // Style pass. Only the first build and a viewport change (media
        // queries, `vw`) need the whole cascade; everything else goes through
        // the incremental path that DOM mutations and getComputedStyle use.
        // Re-parsing every stylesheet, restyling every element and cloning
        // the whole document on each rebuild was what a page with a ticking
        // timer paid every frame, and why scrolling such pages stuttered.
        let mut page_style_allocs = 0u64;
        let mut page_style_scans = 0u64;
        let (sheet_count, style_allocs_start, style_scans_start, style_roots_start) = {
            let mut s = state_mut!();
            let style_allocs_start = s.style_frame_allocs;
            let style_scans_start = s.style_map_scans;
            let style_roots_start = s.style_restyle_roots;
            s.doc.distribute_slots();
            let wanted = Size::new(self.viewport.w.max(1.0), self.viewport.h.max(1.0));
            let viewport_changed = s.styles.media.viewport != wanted;
            s.styles.set_viewport(self.viewport.w, self.viewport.h);
            // `prefers-color-scheme` follows the browser's theme. A change is a
            // whole-document restyle like a viewport change, because a media
            // query can change any element's rules.
            let dark = s.media_dark;
            // `@media print` rules apply only while a print pass is running.
            // The flag is part of the media identity, so a change is the same
            // whole-document restyle a viewport change is.
            let printing = self.printing;
            let media_changed = s.styles.media.prefers_dark != dark || s.styles.media.print != printing;
            s.styles.set_prefers_dark(dark);
            s.styles.media.print = printing;
            let t_compute = std::time::Instant::now();
            if viewport_changed
                || media_changed
                || s.style_sources_cache.is_none()
                || s.styles.styles.is_empty()
            {
                if trace {
                    eprintln!(
                        "REBUILD full-restyle viewport_changed={viewport_changed} ({:?} -> {:?}) cache={} styles={}",
                        s.styles.media.viewport,
                        wanted,
                        s.style_sources_cache.is_some(),
                        s.styles.styles.len()
                    );
                }
                s.restyle_all();
            } else {
                s.restyle_dirty();
            }
            s.styles_seq = s.mutation_seq;
            let sheet_count = s.styles.author.len();
            if trace { eprintln!("REBUILD compute ms={} elements={} matched={} candidates={} rss_mb={}", t_compute.elapsed().as_millis(), s.styles.stats.elements, s.styles.stats.matched_rules, s.styles.stats.candidates, rss_mb()); }
            if std::env::var_os("VEYRA_DEBUG_CSS").is_some() {
                for (i, sheet) in s.styles.author.iter().enumerate() {
                    eprintln!(
                        "SHEET {i} bytes={} rules={} errors={} first={:?} scope={:?}",
                        sheet.bytes,
                        sheet.rules.len(),
                        sheet.errors.len(),
                        sheet.errors.first(),
                        s.styles.author_scopes.get(i)
                    );
                }
            }
            s.dirty = false;
            (sheet_count, style_allocs_start, style_scans_start, style_roots_start)
        };
        // Inline `@font-face` rules are part of the document, not of a fetched
        // sheet, so `fetch_css` never sees them. Scan them on every rebuild
        // that has one: Shopify Dawn declares Assistant inline, and waiting
        // for a sheet change meant the browser never loaded it.
        let scan_inline = !self.inline_font_styles_scanned || state_ref!().doc_sheets_dirty;
        if scan_inline {
            let s = state_ref!();
            self.inline_font_styles = s
                .doc
                .elements_in_document_order()
                .into_iter()
                .filter(|n| s.doc.tag_name(*n) == "style")
                .filter_map(|n| {
                    let css = s.doc.text_content(n);
                    css.contains("@font-face").then_some(css)
                })
                .collect();
            self.inline_font_styles_scanned = true;
        }
        let inline_styles = self.inline_font_styles.clone();
        let sources = vec![(); sheet_count];
        if trace { eprintln!("REBUILD styles ms={} sheets={} rss_mb={}", t0.elapsed().as_millis(), sources.len(), rss_mb()); }
        // Fonts must be in place before layout measures text, so a page's own
        // faces wrap lines the way Chrome does instead of falling back. The
        // style pass has just run, so only families the page uses are fetched.
        let doc_base = {
            let s = state_ref!();
            let base = s.base.clone();
            if s.styles.style_changes_all {
                for (node, style) in s.styles.styles.iter() {
                    page_style_scans += 1;
                    if self
                        .resolved_styles
                        .get(node)
                        .is_some_and(|old| Rc::ptr_eq(old, style))
                    {
                        continue;
                    }
                    add_style_font_faces(style, &mut self.used_faces);
                }
                for ((node, pe), style) in s.styles.pseudo.iter() {
                    page_style_scans += 1;
                    if self
                        .resolved_pseudos
                        .get(&(*node, *pe))
                        .is_some_and(|old| Rc::ptr_eq(old, style))
                    {
                        continue;
                    }
                    add_style_font_faces(style, &mut self.used_faces);
                }
            } else {
                for &node in &s.styles.changed_style_nodes {
                    page_style_scans += 1;
                    let Some(style) = s.styles.styles.get(&node) else { continue };
                    if self
                        .resolved_styles
                        .get(&node)
                        .is_some_and(|old| Rc::ptr_eq(old, style))
                    {
                        continue;
                    }
                    add_style_font_faces(style, &mut self.used_faces);
                }
                for &key in &s.styles.changed_style_pseudos {
                    page_style_scans += 1;
                    let Some(style) = s.styles.pseudo.get(&key) else { continue };
                    if self
                        .resolved_pseudos
                        .get(&key)
                        .is_some_and(|old| Rc::ptr_eq(old, style))
                    {
                        continue;
                    }
                    add_style_font_faces(style, &mut self.used_faces);
                }
            }
            base
        };
        for css in &inline_styles {
            self.queue_font_faces(css, &doc_base);
        }
        let used_faces = std::mem::take(&mut self.used_faces);
        let t_fonts = std::time::Instant::now();
        self.load_pending_fonts(&used_faces);
        self.used_faces = used_faces;
        if trace { eprintln!("REBUILD fonts ms={} loaded={}", t_fonts.elapsed().as_millis(), self.fonts_loaded); }
        // `ch`/`ex` are font metrics, and the page's own faces are in the
        // FontSystem only now. Refresh the ratios; when they moved, restyle so
        // lengths such as `inline-size: 16ch` resolve against the real font.
        let (need_ratios, body_style) = {
            let s = state_ref!();
            let node = s.doc.body().unwrap_or(s.doc.root);
            let style = s.styles.styles.get(&node).cloned();
            let cached = self.font_ratios_cache.as_ref().is_some_and(|(fl, st, (ch, ex))| {
                *fl == self.fonts_loaded
                    && style.as_ref().is_some_and(|z| Rc::ptr_eq(z, st))
                    && veyra_css::values::font_ratios() == (*ch, *ex)
            });
            (!cached, style)
        };
        let ratios_moved = if need_ratios {
            if let Some(style) = body_style.clone() {
                let mut spec = veyra_layout::FontSpec::from_style(&style);
                spec.size = 16.0;
                spec.letter_spacing = 0.0;
                let zero = veyra_layout::TextMeasure::measure(&*self.fonts, "0", &spec);
                let x = veyra_layout::TextMeasure::measure(&*self.fonts, "x", &spec);
                let ch_ratio = if zero > 0.0 { zero / 16.0 } else { 0.5 };
                let ex_ratio = if x > 0.0 { x / 16.0 } else { 0.5 };
                let moved = veyra_css::values::set_font_ratios(ch_ratio, ex_ratio);
                self.font_ratios_cache =
                    Some((self.fonts_loaded, style, veyra_css::values::font_ratios()));
                moved
            } else {
                self.font_ratios_cache = None;
                false
            }
        } else {
            false
        };
        // With no `ch`/`ex` length in any winning declaration, the ratios feed
        // nothing, and a restyle over the whole document would change no style.
        // dom-large paid 42 ms for that on every load.
        if ratios_moved && state_ref!().styles.uses_font_units() {
            let t_ratio = std::time::Instant::now();
            let mut s = state_mut!();
            s.styles.set_viewport(self.viewport.w, self.viewport.h);
            let DomState { styles, doc, .. } = &mut *s;
            styles.compute(doc);
            s.styles_seq = s.mutation_seq;
            if trace { eprintln!("REBUILD ch/ex restyle ms={}", t_ratio.elapsed().as_millis()); }
        }
        let fonts_changed = self.fonts_loaded != self.resolved_fonts_loaded;
        self.resolved_fonts_loaded = self.fonts_loaded;
        {
            let mut s = state_mut!();
            resolve_normal_line_heights_cached(
                &mut s.styles,
                &*self.fonts,
                &mut self.resolved_styles,
                &mut self.resolved_pseudos,
                fonts_changed,
                &mut page_style_scans,
            );
            let frame_allocs = s
                .style_frame_allocs
                .saturating_sub(style_allocs_start)
                + page_style_allocs;
            let frame_scans = s.style_map_scans.saturating_sub(style_scans_start) + page_style_scans;
            let frame_roots = s.style_restyle_roots.saturating_sub(style_roots_start);
            s.style_frame_allocs += page_style_allocs;
            s.style_frame_allocs_max = s.style_frame_allocs_max.max(frame_allocs);
            s.style_map_scans += page_style_scans;
            s.style_map_scans_max = s.style_map_scans_max.max(frame_scans);
            s.style_restyle_roots_max = s.style_restyle_roots_max.max(frame_roots);
        }
        let cpu_style_end = thread_cpu_ns();
        let t1 = std::time::Instant::now();
        // A restyle that only moved one subtree can reflow that subtree in
        // place. The layout crate decides whether the dirty roots share a
        // root it can prove safe; anything else falls through to the full
        // document below. This must not run after a full-restyle/DOM change,
        // whose new boxes can be anywhere.
        let mut incremental = false;
        let subtree_layout_started = Instant::now();
        {
            let mut s = state_mut!();
            let mut dirty: Vec<NodeId> = s.layout_dirty.drain().collect();
            // Transform-only restyles skipped the geometry flush; before paint
            // they are dirty roots for the layout pass (the transform-only
            // path patches the style and refreshes the derived maps, and a
            // mixed batch falls back exactly like any other multi-root change).
            if !s.transform_dirty.is_empty() {
                let pending: Vec<NodeId> = s.transform_dirty.drain().collect();
                dirty.extend(pending);
            }
            let transition_frame = std::mem::replace(&mut s.transition_layout_frame, false);
            if dirty.len() > 1 {
                let all: HashSet<NodeId> = dirty.iter().copied().collect();
                dirty.retain(|n| {
                    let mut cur = s.doc.parent(*n);
                    while let Some(p) = cur {
                        if all.contains(&p) {
                            return false;
                        }
                        cur = s.doc.parent(p);
                    }
                    true
                });
            }
            fixed_dirty_roots = dirty.len() as u64;
            veyra_layout::layout::reset_box_path_stats();
            if !s.layout_full
                && !dirty.is_empty()
                && !s.styles.uses_anchor_positioning()
                && std::env::var_os("VEYRA_NO_INCREMENTAL").is_none()
            {
                if let Some(old) = self.layout.as_mut() {
                    incremental = veyra_layout::relayout_subtree(
                        &s.doc,
                        &s.styles,
                        &*self.fonts,
                        &EngineImages(&s.images),
                        self.viewport,
                        old,
                        &dirty,
                    );
                }
            } else if std::env::var_os("VEYRA_DEBUG_INCREMENTAL").is_some() {
                eprintln!(
                    "[incremental] not attempted: layout_full={} dirty={} no_tree={} transition_frame={} anchor={} disabled={}",
                    s.layout_full,
                    dirty.len(),
                    self.layout.is_none(),
                    transition_frame,
                    s.styles.uses_anchor_positioning(),
                    std::env::var_os("VEYRA_NO_INCREMENTAL").is_some()
                );
            }
        }
        {
            let stats = veyra_layout::layout::take_box_path_stats();
            box_path_calls = stats.0;
            box_path_visits = stats.1;
        }
        let mut tree = if incremental {
            self.layout.take().unwrap()
        } else {
            veyra_css::values::begin_container_pass();
            let mut tree = {
                let s = state_ref!();
                layout_document_at(
                    &s.doc,
                    &s.styles,
                    &*self.fonts,
                    &EngineImages(&s.images),
                    self.viewport,
                    s.scroll,
                )
            };
            // `cq` units resolve against a query container's size, which only
            // layout knows. When a container turned out to be a different size than
            // the style pass assumed, restyle and lay out once more so those
            // declarations use the real size.
            if veyra_css::values::commit_container_sizes() {
                self.resolved_styles.clear();
                self.resolved_pseudos.clear();
                {
                    let mut s = state_mut!();
                    s.styles.set_viewport(self.viewport.w, self.viewport.h);
                    let DomState { styles, doc, .. } = &mut *s;
                    styles.compute(doc);
                    let mut extra_scans = 0u64;
                    resolve_normal_line_heights_cached(
                        styles,
                        &*self.fonts,
                        &mut self.resolved_styles,
                        &mut self.resolved_pseudos,
                        false,
                        &mut extra_scans,
                    );
                    s.styles_seq = s.mutation_seq;
                }
                veyra_css::values::begin_container_pass();
                tree = {
                    let s = state_ref!();
                    layout_document_at(
                        &s.doc,
                        &s.styles,
                        &*self.fonts,
                        &EngineImages(&s.images),
                        self.viewport,
                        s.scroll,
                    )
                };
                veyra_css::values::commit_container_sizes();
            }
            tree
        };
        let cpu_layout_end = thread_cpu_ns();
        let layout_ms = t1.elapsed().as_millis() as u64;
        self.timings.style_ms += (t1 - t0).as_millis() as u64;
        self.timings.layout_ms += layout_ms;
        self.timings.style_cpu_ns += cpu_style_end.saturating_sub(cpu_style_start);
        self.timings.layout_cpu_ns += cpu_layout_end.saturating_sub(cpu_style_end);
        self.timings.rebuilds += 1;
        if self.js.task_depth > 0 || self.js.timer_depth > 0 {
            self.timings.forced_layouts += 1;
            self.timings.forced_layout_ms += layout_ms;
        }
        if incremental {
            self.timings.subtree_layouts += 1;
            self.timings.subtree_layout_ms += subtree_layout_started.elapsed().as_millis() as u64;
        } else {
            self.timings.full_layouts += 1;
        }
        if trace { eprintln!("REBUILD layout ms={} rss_mb={}", layout_ms, rss_mb()); }
        if std::env::var_os("VEYRA_DEBUG_REBUILDS").is_some() {
            let n = REBUILD_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let total = t0.elapsed().as_millis() as u64;
            let sum = REBUILD_MS.fetch_add(total, std::sync::atomic::Ordering::Relaxed) + total;
            eprintln!("REBUILD #{n} ms={total} cumulative_ms={sum}");
        }
        if !incremental {
            if let Some(old) = self.layout.as_ref() {
                tree.boxes_laid += old.boxes_laid;
                tree.boxes_laid_max = tree.boxes_laid_max.max(old.boxes_laid_max);
                tree.table_column_reflows += old.table_column_reflows;
                tree.table_append_fallbacks += old.table_append_fallbacks;
                tree.layout_frames += old.layout_frames;
                tree.finish_tree_calls += old.finish_tree_calls;
                tree.finish_tree_boxes += old.finish_tree_boxes;
                tree.finish_tree_texts += old.finish_tree_texts;
                tree.finish_tree_box_passes += old.finish_tree_box_passes;
                tree.finish_tree_text_passes += old.finish_tree_text_passes;
                tree.finish_tree_skipped += old.finish_tree_skipped;
                tree.finish_tree_incremental_calls += old.finish_tree_incremental_calls;
                tree.finish_tree_incremental_overflow_passes += old.finish_tree_incremental_overflow_passes;
                tree.finish_tree_ns += old.finish_tree_ns;
                tree.dirty_roots_collected += old.dirty_roots_collected;
                tree.dirty_roots_max = tree.dirty_roots_max.max(old.dirty_roots_max);
            }
        }
        let (cached_boxes, mut cached_metrics) = {
            let mut s = state_mut!();
            let boxes = std::mem::take(&mut s.boxes);
            let metrics = std::mem::take(&mut s.metrics);
            s.content_size = tree.content_size;
            s.layout_key = Some((s.mutation_seq, s.styles_seq));
            fixed_epoch_ops += 1;
            let max = Point::new(
                (tree.content_size.w - self.viewport.w).max(0.0).floor(),
                (tree.content_size.h - self.viewport.h).max(0.0).floor(),
            );
            s.scroll = Point::new(s.scroll.x.clamp(0.0, max.x), s.scroll.y.clamp(0.0, max.y));
            (boxes, metrics)
        };
        self.layout = Some(tree);
        let new_clip_map = if damage_source.is_some() {
            self.layout.as_ref().map(build_clip_map)
        } else {
            None
        };
        let clip_damage = |node: veyra_dom::NodeId, r: Rect| -> Rect {
            let oldc = old_clip_map.as_ref().and_then(|m| m.get(&node));
            let newc = new_clip_map.as_ref().and_then(|m| m.get(&node));
            match (oldc, newc) {
                (Some(a), Some(b)) if a == b => r.intersection(a),
                _ => r,
            }
        };
        let t_tail = Instant::now();
        let debug_damage = std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some();
        if debug_damage {
            eprintln!(
                "DAMAGE rebuild cache={} viewport_match={}",
                self.paint_cache.is_some(),
                self.layout.as_ref().map(|l| l.viewport == self.viewport).unwrap_or(false)
            );
        }
        let mut band_clear = true;
        let mut band_rects: Vec<Rect> = Vec::new();
        let mut next_text_sigs: Option<HashMap<veyra_dom::NodeId, (Rect, usize, u64)>> = None;
        self.rebuild_damage = match (damage_source, &self.layout) {
            (Some((mut old_boxes, mut old_texts)), Some(tree)) => {
                let s = state_ref!();
                let full = s.layout_full || s.paint_full;
                let patch: Vec<veyra_dom::NodeId> = s.paint_patch.iter().copied().collect();
                drop(s);
                if full {
                    if debug_damage {
                        eprintln!("DAMAGE rebuild layout_full");
                    }
                    let mut map = old_boxes;
                    map.clear();
                    map.extend(tree.boxes.iter().map(|(k, v)| (*k, *v)));
                    fixed_boxes_cloned += map.len() as u64;
                    let mut mm = std::mem::take(&mut cached_metrics);
                    mm.clear();
                    mm.extend(tree.metrics.iter().map(|(k, v)| (*k, v.clone())));
                    fixed_boxes_cloned += mm.len() as u64;
                    next_boxes = Some(map);
                    next_metrics = Some(mm);
                    next_text_sigs = Some(text_owner_rects(tree).0);
                    None
                } else if !incremental || tree.last_damage_full {
                    fixed_damage_full += 1;
                    let (new_texts, new_runs, new_bytes) = text_owner_rects(tree);
                    fixed_damage_text_runs +=
                        new_runs + old_texts.values().map(|v| v.1 as u64).sum::<u64>();
                    fixed_damage_text_bytes += new_bytes;
                    let mut rects: Vec<Rect> = Vec::new();
                    for (node, r) in &tree.boxes {
                        fixed_damage_boxes += 1;
                        match old_boxes.get(node) {
                            Some(old) if old == r => {}
                            Some(old) => rects.push(clip_damage(*node, old.union(r))),
                            None => rects.push(clip_damage(*node, *r)),
                        }
                    }
                    for (node, r) in &old_boxes {
                        fixed_damage_boxes += 1;
                        if !tree.boxes.contains_key(node) {
                            rects.push(clip_damage(*node, *r));
                        }
                    }
                    for (node, sig) in &new_texts {
                        match old_texts.get(node) {
                            Some(old) if old == sig => {}
                            Some(old) => rects.push(clip_damage(*node, old.0.union(&sig.0))),
                            None => rects.push(clip_damage(*node, sig.0)),
                        }
                    }
                    for (node, sig) in &old_texts {
                        if !new_texts.contains_key(node) {
                            rects.push(clip_damage(*node, sig.0));
                        }
                    }
                    // A node restyled for paint only (a recolour next to a
                    // sibling's resize) repaints inside its box without moving.
                    // Nodes with no box of their own (inside an SVG) repaint
                    // through their nearest ancestor that has one.
                    {
                        let s = state_ref!();
                        for node in patch {
                            fixed_damage_patches += 1;
                            match (old_boxes.get(&node), tree.boxes.get(&node)) {
                                (Some(a), Some(b)) => {
                                    if a == b {
                                        rects.push(clip_damage(node, *a));
                                    }
                                }
                                (None, None) => {
                                    let mut cur = s.doc.parent(node);
                                    while let Some(n) = cur {
                                        if let Some(r) = tree.boxes.get(&n) {
                                            rects.push(clip_damage(n, *r));
                                            break;
                                        }
                                        cur = s.doc.parent(n);
                                    }
                                }
                                // A box that moved is already covered by the
                                // rectangle diff above.
                                _ => {}
                            }
                        }
                    }
                    let mut map = old_boxes;
                    map.clear();
                    map.extend(tree.boxes.iter().map(|(k, v)| (*k, *v)));
                    fixed_boxes_cloned += map.len() as u64;
                    let mut mm = std::mem::take(&mut cached_metrics);
                    mm.clear();
                    mm.extend(tree.metrics.iter().map(|(k, v)| (*k, v.clone())));
                    fixed_boxes_cloned += mm.len() as u64;
                    next_boxes = Some(map);
                    next_metrics = Some(mm);
                    // Band cache invalidation keeps every rectangle even
                    // when the incremental paint path decides a full repaint
                    // is cheaper than its per-region clip setup.
                    band_rects = rects.clone();
                    band_clear = false;
                    let rects = merge_damage_rects(rects);
                    fixed_damage_rects += rects.len() as u64;
                    if debug_damage {
                        eprintln!("DAMAGE rects={} first={:?}", rects.len(), rects.iter().take(3).collect::<Vec<_>>());
                    }
                    next_text_sigs = Some(new_texts);
                    if rects.len() > 64 {
                        None
                    } else {
                        Some(rects)
                    }
                } else {
                    let mut rects: Vec<Rect> = Vec::new();
                    for node in &tree.last_changed_boxes {
                        let old = old_boxes.get(node);
                        let new = tree.boxes.get(node);
                        if old.is_none() && new.is_none() {
                            continue;
                        }
                        fixed_damage_boxes += 1;
                        match (old, new) {
                            (Some(a), Some(b)) if a == b => {}
                            (Some(a), Some(b)) => rects.push(clip_damage(*node, a.union(b))),
                            (None, Some(b)) => rects.push(clip_damage(*node, *b)),
                            (Some(a), None) => rects.push(clip_damage(*node, *a)),
                            (None, None) => {}
                        }
                    }
                    let mut new_sigs: HashMap<veyra_dom::NodeId, (Rect, usize, u64)> =
                        HashMap::new();
                    for t in &tree.texts {
                        let Some(owner) = t.owner else { continue };
                        if !tree.last_changed_texts.contains(&owner) {
                            continue;
                        }
                        fixed_damage_text_runs += 1;
                        fixed_damage_text_bytes += t.text.len() as u64;
                        let h = text_fragment_hash(t);
                        new_sigs
                            .entry(owner)
                            .and_modify(|e| {
                                e.0 = e.0.union(&t.rect);
                                e.1 += 1;
                                e.2 ^= h;
                            })
                            .or_insert((t.rect, 1, h));
                    }
                    for owner in &tree.last_changed_texts {
                        let old = old_texts.get(owner);
                        if let Some(old) = old {
                            fixed_damage_text_runs += old.1 as u64;
                        }
                        match (old, new_sigs.get(owner)) {
                            (Some(a), Some(b)) if a == b => {}
                            (Some(a), Some(b)) => rects.push(clip_damage(*owner, a.0.union(&b.0))),
                            (None, Some(b)) => rects.push(clip_damage(*owner, b.0)),
                            (Some(a), None) => rects.push(clip_damage(*owner, a.0)),
                            (None, None) => {}
                        }
                    }
                    {
                        let s = state_ref!();
                        for node in patch {
                            fixed_damage_patches += 1;
                            match (old_boxes.get(&node), tree.boxes.get(&node)) {
                                (Some(a), Some(b)) => {
                                    if a == b {
                                        rects.push(clip_damage(node, *a));
                                    }
                                }
                                (None, None) => {
                                    let mut cur = s.doc.parent(node);
                                    while let Some(n) = cur {
                                        if let Some(r) = tree.boxes.get(&n) {
                                            rects.push(clip_damage(n, *r));
                                            break;
                                        }
                                        cur = s.doc.parent(n);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    for owner in &tree.last_changed_texts {
                        old_texts.remove(owner);
                    }
                    old_texts.extend(new_sigs);
                    next_text_sigs = Some(old_texts);
                    let mut map = old_boxes;
                    for node in &tree.last_changed_boxes {
                        if let Some(r) = tree.boxes.get(node) {
                            if map.get(node) != Some(r) {
                                map.insert(*node, *r);
                                fixed_boxes_cloned += 1;
                            }
                        } else {
                            map.remove(node);
                        }
                    }
                    let mut mm = std::mem::take(&mut cached_metrics);
                    for node in &tree.last_changed_metrics {
                        if let Some(m) = tree.metrics.get(node) {
                            let changed = mm.get(node).map_or(true, |old| {
                                old.border_box != m.border_box
                                    || old.border != m.border
                                    || old.scroll != m.scroll
                            });
                            if changed {
                                mm.insert(*node, *m);
                                fixed_boxes_cloned += 1;
                            }
                        } else {
                            mm.remove(node);
                        }
                    }
                    next_boxes = Some(map);
                    next_metrics = Some(mm);
                    band_rects = rects.clone();
                    band_clear = false;
                    let rects = merge_damage_rects(rects);
                    fixed_damage_rects += rects.len() as u64;
                    if debug_damage {
                        eprintln!(
                            "DAMAGE rects={} first={:?}",
                            rects.len(),
                            rects.iter().take(3).collect::<Vec<_>>()
                        );
                    }
                    if rects.len() > 64 {
                        None
                    } else {
                        Some(rects)
                    }
                }
            }
            _ => None,
        };
        if next_text_sigs.is_none() {
            next_text_sigs = self.layout.as_ref().map(|t| text_owner_rects(t).0);
        }
        if next_boxes.is_none() || next_metrics.is_none() {
            if let Some(tree) = self.layout.as_ref() {
                if incremental && !tree.last_maps_full {
                    if next_boxes.is_none() {
                        let mut map = cached_boxes;
                        for node in &tree.last_changed_boxes {
                            if let Some(r) = tree.boxes.get(node) {
                                if map.get(node) != Some(r) {
                                    map.insert(*node, *r);
                                    fixed_boxes_cloned += 1;
                                }
                            } else {
                                map.remove(node);
                            }
                        }
                        next_boxes = Some(map);
                    }
                    if next_metrics.is_none() {
                        let mut mm = std::mem::take(&mut cached_metrics);
                        for node in &tree.last_changed_metrics {
                            if let Some(m) = tree.metrics.get(node) {
                                let changed = mm.get(node).map_or(true, |old| {
                                    old.border_box != m.border_box
                                        || old.border != m.border
                                        || old.scroll != m.scroll
                                });
                                if changed {
                                    mm.insert(*node, *m);
                                    fixed_boxes_cloned += 1;
                                }
                            } else {
                                mm.remove(node);
                            }
                        }
                        next_metrics = Some(mm);
                    }
                } else {
                    if next_boxes.is_none() {
                        let mut map = cached_boxes;
                        map.clear();
                        map.extend(tree.boxes.iter().map(|(k, v)| (*k, *v)));
                        fixed_boxes_cloned += map.len() as u64;
                        next_boxes = Some(map);
                    }
                    if next_metrics.is_none() {
                        let mut mm = std::mem::take(&mut cached_metrics);
                        mm.clear();
                        mm.extend(tree.metrics.iter().map(|(k, v)| (*k, v.clone())));
                        fixed_boxes_cloned += mm.len() as u64;
                        next_metrics = Some(mm);
                    }
                }
            }
        }
        let styles_epoch = {
            let mut s = state_mut!();
            if let Some(map) = next_text_sigs {
                s.text_owner_sigs = map;
            }
            s.boxes = next_boxes.unwrap_or_default();
            s.metrics = next_metrics.unwrap_or_default();
            s.grid_tracks = self
                .layout
                .as_ref()
                .map(|t| {
                    t.grid_tracks
                        .iter()
                        .map(|(n, gt)| (*n, (gt.columns.clone(), gt.rows.clone())))
                        .collect()
                })
                .unwrap_or_default();
            self.layout_epoch = s.geom_epoch;
            s.boxes_epoch = s.geom_epoch;
            // Keep a copy of the freshly rebuilt tree for the next synchronous
            // geometry read. Clearing it made the first clientWidth/offsetHeight
            // read after every pump rebuild start with no tree and redo a full
            // document layout; the tree matches the boxes just installed.
            let flush_seq = s.mutation_seq;
            s.flush_tree = self.layout.as_ref().map(|t| (flush_seq, t.clone()));
            s.flush_dirty.clear();
            s.quick_childlist_ok = true;
            s.quick_childlist_roots.clear();
            s.quick_style_pending = false;
            s.quick_cleared_geom_epoch = s.geom_epoch;
            s.paint_patch.clear();
            s.layout_full = false;
            s.paint_full = false;
            fixed_epoch_ops += 5;
            s.styles_seq
        };
        self.refresh_timeline_env();
        if std::env::var_os("VEYRA_DEBUG_PUMP").is_some() {
            eprintln!("REBUILD tail damage={:?} since_start={:?}", t_tail.elapsed(), t0.elapsed());
        }
        // The document changed under the painted bitmap; an idle shell that
        // reused it would skip the frame that shows the new layout.
        self.paint_stale = true;
        self.layout_generation += 1;
        fixed_epoch_ops += 2;
        let t = &mut self.timings;
        t.fixed_borrows += fixed_borrows;
        t.fixed_borrows_max = t.fixed_borrows_max.max(fixed_borrows);
        t.fixed_damage_boxes += fixed_damage_boxes;
        t.fixed_damage_boxes_max = t.fixed_damage_boxes_max.max(fixed_damage_boxes);
        t.fixed_damage_text_runs += fixed_damage_text_runs;
        t.fixed_damage_text_bytes += fixed_damage_text_bytes;
        t.fixed_damage_patches += fixed_damage_patches;
        t.fixed_damage_rects += fixed_damage_rects;
        t.fixed_damage_full += fixed_damage_full;
        t.fixed_boxes_cloned += fixed_boxes_cloned;
        t.fixed_boxes_cloned_max = t.fixed_boxes_cloned_max.max(fixed_boxes_cloned);
        t.fixed_dirty_roots += fixed_dirty_roots;
        t.fixed_dirty_roots_max = t.fixed_dirty_roots_max.max(fixed_dirty_roots);
        t.fixed_box_path_calls += box_path_calls;
        t.fixed_box_path_visits += box_path_visits;
        t.fixed_epoch_ops += fixed_epoch_ops;
        if band_clear {
            self.band_cache.borrow_mut().clear();
        } else {
            let margin = self.layout.as_ref().map(|l| ink_margin(l)).unwrap_or(self.paint_margin);
            self.band_cache.borrow_mut().invalidate_rects(
                &band_rects,
                margin + 16.0,
                self.layout_generation,
                styles_epoch,
                self.viewport,
            );
        }
    }

    /// Debug check for the row layout cache: builds a fresh full layout of
    /// the current document (its cache starts empty, so every row is laid
    /// out uncached) and compares every box, metric, text run and image
    /// against the tree this page is holding. Returns a one-line summary.
    pub fn box_check(&self) -> String {
        let s = self.state.borrow();
        let Some(tree) = &self.layout else {
            return "BOXCHECK no_layout".to_string();
        };
        let Some(fonts) = &s.fonts else {
            return "BOXCHECK no_fonts".to_string();
        };
        let full = layout_document_at(
            &s.doc,
            &s.styles,
            &**fonts,
            &EngineImages(&s.images),
            self.viewport,
            s.scroll,
        );
        let mut boxes_diff = 0usize;
        let mut max_delta = 0.0f32;
        let mut first = String::new();
        let mut keys: HashSet<veyra_dom::NodeId> = tree.boxes.keys().copied().collect();
        keys.extend(full.boxes.keys().copied());
        for n in keys {
            match (tree.boxes.get(&n), full.boxes.get(&n)) {
                (Some(a), Some(b)) => {
                    let d = (a.x - b.x)
                        .abs()
                        .max((a.y - b.y).abs())
                        .max((a.w - b.w).abs())
                        .max((a.h - b.h).abs());
                    max_delta = max_delta.max(d);
                    if d > 0.01 {
                        boxes_diff += 1;
                        if first.is_empty() {
                            first = format!("box node={:?} inc={:?} full={:?}", n, a, b);
                        }
                    }
                }
                (a, b) => {
                    boxes_diff += 1;
                    if first.is_empty() {
                        first = format!("box node={:?} inc={:?} full={:?}", n, a, b);
                    }
                }
            }
        }
        let mut metrics_diff = 0usize;
        let mut mkeys: HashSet<veyra_dom::NodeId> = tree.metrics.keys().copied().collect();
        mkeys.extend(full.metrics.keys().copied());
        for n in mkeys {
            let same = match (tree.metrics.get(&n), full.metrics.get(&n)) {
                (Some(a), Some(b)) => {
                    let r = (a.border_box.x - b.border_box.x)
                        .abs()
                        .max((a.border_box.y - b.border_box.y).abs())
                        .max((a.border_box.w - b.border_box.w).abs())
                        .max((a.border_box.h - b.border_box.h).abs());
                    let sc = (a.scroll.w - b.scroll.w).abs().max((a.scroll.h - b.scroll.h).abs());
                    max_delta = max_delta.max(r).max(sc);
                    r <= 0.01 && sc <= 0.01
                }
                (None, None) => true,
                _ => false,
            };
            if !same {
                metrics_diff += 1;
            }
        }
        let mut text_diff = 0usize;
        if tree.texts.len() != full.texts.len() {
            text_diff += 1;
            if first.is_empty() {
                first = format!("text count inc={} full={}", tree.texts.len(), full.texts.len());
            }
        }
        for (a, b) in tree.texts.iter().zip(full.texts.iter()) {
            let d = (a.rect.x - b.rect.x)
                .abs()
                .max((a.rect.y - b.rect.y).abs())
                .max((a.rect.w - b.rect.w).abs())
                .max((a.rect.h - b.rect.h).abs())
                .max((a.baseline - b.baseline).abs());
            max_delta = max_delta.max(d);
            if a.node != b.node || a.text != b.text || a.marker_shape != b.marker_shape || d > 0.01 {
                text_diff += 1;
                if first.is_empty() {
                    first = format!(
                        "text node={:?}/{:?} text={:?}/{:?} inc={:?} full={:?}",
                        a.node, b.node, a.text, b.text, a.rect, b.rect
                    );
                }
            }
        }
        let mut image_diff = 0usize;
        if tree.images.len() != full.images.len() {
            image_diff += 1;
            if first.is_empty() {
                first = format!("image count inc={} full={}", tree.images.len(), full.images.len());
            }
        }
        for (a, b) in tree.images.iter().zip(full.images.iter()) {
            let d = (a.rect.x - b.rect.x)
                .abs()
                .max((a.rect.y - b.rect.y).abs())
                .max((a.rect.w - b.rect.w).abs())
                .max((a.rect.h - b.rect.h).abs());
            max_delta = max_delta.max(d);
            if a.node != b.node || d > 0.01 {
                image_diff += 1;
            }
        }
        // Whole-table comparison: every box in the `#results` table, the
        // rows, cells and their descendants, incremental against full.
        let mut table_boxes = 0usize;
        let mut table_diff = 0usize;
        if let Some(tbl) = s
            .doc
            .elements_in_document_order()
            .into_iter()
            .find(|n| s.doc.tag_name(*n) == "table" && s.doc.attr(*n, "id") == Some("results"))
        {
            fn walk_dom(doc: &veyra_dom::Document, n: veyra_dom::NodeId, out: &mut Vec<veyra_dom::NodeId>) {
                out.push(n);
                for c in doc.children(n) {
                    walk_dom(doc, *c, out);
                }
            }
            let mut tns = Vec::new();
            walk_dom(&s.doc, tbl, &mut tns);
            for n in tns {
                if tree.boxes.contains_key(&n) || full.boxes.contains_key(&n) {
                    table_boxes += 1;
                }
                let same = match (tree.boxes.get(&n), full.boxes.get(&n)) {
                    (Some(a), Some(b)) => {
                        (a.x - b.x).abs() <= 0.01
                            && (a.y - b.y).abs() <= 0.01
                            && (a.w - b.w).abs() <= 0.01
                            && (a.h - b.h).abs() <= 0.01
                    }
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    table_diff += 1;
                }
            }
        }
        let content_diff = if (tree.content_size.w - full.content_size.w).abs() > 0.01
            || (tree.content_size.h - full.content_size.h).abs() > 0.01
        {
            max_delta = max_delta.max(
                (tree.content_size.w - full.content_size.w)
                    .abs()
                    .max((tree.content_size.h - full.content_size.h).abs()),
            );
            1
        } else {
            0
        };
        // Exact bit-for-bit comparison next to the 0.01 tolerance counts. The
        // incremental equality proof requires zero differences here: boxes,
        // borders, scroll sizes, text runs, images and document size must be
        // exactly what a fresh full layout produces, not merely within 0.01.
        let exact_diff = {
            fn fx(a: f32, b: f32) -> bool { a.to_bits() == b.to_bits() }
            let rect_same = |a: &veyra_common::Rect, b: &veyra_common::Rect| {
                fx(a.x, b.x) && fx(a.y, b.y) && fx(a.w, b.w) && fx(a.h, b.h)
            };
            let size_same = |a: &veyra_common::Size, b: &veyra_common::Size| {
                fx(a.w, b.w) && fx(a.h, b.h)
            };
            let edges_same = |a: &veyra_common::Edges, b: &veyra_common::Edges| {
                fx(a.top, b.top) && fx(a.right, b.right) && fx(a.bottom, b.bottom) && fx(a.left, b.left)
            };
            let mut n = 0usize;
            let mut keys: HashSet<veyra_dom::NodeId> = tree.boxes.keys().copied().collect();
            keys.extend(full.boxes.keys().copied());
            for k in keys {
                let same = match (tree.boxes.get(&k), full.boxes.get(&k)) {
                    (Some(a), Some(b)) => rect_same(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if !same { n += 1; }
            }
            let mut mkeys: HashSet<veyra_dom::NodeId> = tree.metrics.keys().copied().collect();
            mkeys.extend(full.metrics.keys().copied());
            for k in mkeys {
                let same = match (tree.metrics.get(&k), full.metrics.get(&k)) {
                    (Some(a), Some(b)) => {
                        rect_same(&a.border_box, &b.border_box)
                            && edges_same(&a.border, &b.border)
                            && size_same(&a.scroll, &b.scroll)
                    }
                    (None, None) => true,
                    _ => false,
                };
                if !same { n += 1; }
            }
            if tree.texts.len() != full.texts.len() { n += 1; }
            for (a, b) in tree.texts.iter().zip(full.texts.iter()) {
                let same = rect_same(&a.rect, &b.rect)
                    && fx(a.baseline, b.baseline)
                    && a.node == b.node
                    && a.owner == b.owner
                    && a.text == b.text
                    && fx(a.opacity, b.opacity)
                    && a.is_marker == b.is_marker
                    && a.marker_shape == b.marker_shape
                    && a.rtl == b.rtl
                    && fx(a.deco_lead, b.deco_lead);
                if !same { n += 1; }
            }
            if tree.images.len() != full.images.len() { n += 1; }
            for (a, b) in tree.images.iter().zip(full.images.iter()) {
                let same = a.node == b.node
                    && rect_same(&a.rect, &b.rect)
                    && a.url == b.url
                    && fx(a.border_radius, b.border_radius);
                if !same { n += 1; }
            }
            if !size_same(&tree.content_size, &full.content_size) { n += 1; }
            n
        };
        let total = boxes_diff + metrics_diff + text_diff + image_diff + content_diff;
        if total > 0 && !first.is_empty() {
            eprintln!("BOXCHECK first_diff: {first}");
        }
        if exact_diff > 0 && first.is_empty() {
            eprintln!("BOXCHECK exact_diff={exact_diff}");
        }
        format!(
            "boxes={} boxes_diff={} table_boxes={} table_diff={} metrics_diff={} text_diff={} image_diff={} content_diff={} exact_diff={} content={:.2}x{:.2} full_content={:.2}x{:.2} max_delta={:.4}",
            tree.boxes.len(),
            boxes_diff,
            table_boxes,
            table_diff,
            metrics_diff,
            text_diff,
            image_diff,
            content_diff,
            exact_diff,
            tree.content_size.w,
            tree.content_size.h,
            full.content_size.w,
            full.content_size.h,
            max_delta
        )
    }

    /// Box at a cached box-tree path, for the quick childList scroll path.
    fn quick_box_at<'a>(tree: &'a LayoutTree, path: &[usize]) -> Option<&'a LayoutBox> {
        let mut b = tree.root.as_ref()?;
        for &i in path {
            b = b.children.get(i)?;
        }
        Some(b)
    }

    /// If `node` is a fixed-size clipping block container whose cached boxes
    /// show only fixed-height, unstyled block children with no margins, returns
    /// the container's current scroll metrics after applying pending childList
    /// changes directly to the cached child heights. Returns `(scroll_h, pad_w,
    /// pad_h, rect_w, rect_h)`.
    fn quick_container_metrics(s: &DomState, node: NodeId) -> Option<(f32, f32, f32, f32, f32)> {
        use veyra_css::values::{Float, Overflow};
        if s.doc.document_element() == Some(node) {
            return None;
        }
        let (_, tree) = s.flush_tree.as_ref()?;
        if tree.viewport != s.viewport {
            return None;
        }
        let path = tree.box_paths.get(&node)?;
        let b = Self::quick_box_at(tree, path)?;
        if b.node != Some(node)
            || b.pseudo.is_some()
            || b.kind != veyra_layout::LayoutKind::Block
            || b.style.display != veyra_css::values::Display::Block
            || !matches!(b.style.position, Position::Static | Position::Relative)
            || b.style.transform.is_some()
            || b.style.opacity < 0.999
            || b.style.height.is_auto()
            || b.style.overflow_y == Overflow::Visible
            || !b.style.clips_children()
        {
            return None;
        }
        let pad = b.padding_box();
        if pad.w <= 0.0 || pad.h <= 0.0 || b.rect.w <= 0.0 || b.rect.h <= 0.0 {
            return None;
        }
        let mut cached: HashMap<NodeId, &LayoutBox> = HashMap::with_capacity(b.children.len());
        for ch in &b.children {
            let cn = ch.node?;
            if ch.pseudo.is_some()
                || ch.kind != veyra_layout::LayoutKind::Block
                || ch.style.display != veyra_css::values::Display::Block
                || ch.style.position != Position::Static
                || ch.style.float != Float::None
                || ch.style.transform.is_some()
                || ch.style.opacity < 0.999
                || ch.style.height.is_auto()
                || ch.style.overflow_x != Overflow::Visible
                || ch.style.overflow_y != Overflow::Visible
                || ch.margin != veyra_common::Edges::ZERO
                || ch.collapsed_top.abs() > 0.001
                || ch.collapsed_bottom.abs() > 0.001
                || (ch.rect.x - b.content.x).abs() > 0.01
                || (ch.rect.w - b.content.w).abs() > 0.01
            {
                return None;
            }
            if cached.insert(cn, ch).is_some() {
                return None;
            }
        }
        for d in &s.transform_dirty {
            let mut cur = Some(*d);
            while let Some(c) = cur {
                if c == node {
                    return None;
                }
                cur = s.doc.parent(c);
            }
        }
        let rendered = s.doc.children(node);
        let mut sum = 0.0f32;
        for cn in rendered {
            if !s.doc.is_element(*cn) {
                return None;
            }
            let ch = cached.get(cn)?;
            sum += ch.rect.h + ch.margin.top + ch.margin.bottom;
        }
        let bottom = b.content.y + sum;
        let scroll_h = if bottom > pad.bottom() + 0.5 {
            (bottom - pad.y + b.padding.bottom).max(pad.h)
        } else {
            pad.h
        };
        Some((scroll_h, pad.w, pad.h, b.rect.w, b.rect.h))
    }

    /// A real flush clears pending transform edits; the quick path replaces
    /// that flush for one geometry epoch, so clear once per epoch.
    fn quick_settle_transforms(s: &mut DomState) {
        if !s.quick_childlist_roots.is_empty() && s.quick_cleared_geom_epoch != s.geom_epoch {
            s.transform_dirty.clear();
            s.quick_cleared_geom_epoch = s.geom_epoch;
        }
    }

    /// Answers a box-size or scroll-size getter from the cached tree when the
    /// only pending geometry mutations are childList edits inside simple
    /// fixed-size clipping containers. Returns the rounded value as Chromium's
    /// geometry getters report it.
    pub fn quick_geometry_value(
        state: &Rc<RefCell<DomState>>,
        node: NodeId,
        field: u8,
    ) -> Option<f64> {
        let mut s = state.borrow_mut();
        if s.styles_seq != s.mutation_seq && !s.styles.styles.is_empty() {
            let vp = s.viewport;
            s.styles.set_viewport(vp.w, vp.h);
            s.restyle_dirty();
        }
        if !s.quick_childlist_ok
            || s.quick_childlist_roots.is_empty()
            || !s.quick_childlist_roots.contains(&node)
        {
            return None;
        }
        if !s.transform_dirty.is_empty() && s.quick_cleared_geom_epoch != s.geom_epoch {
            // A real flush is due in this geometry epoch; let it collapse the
            // pending transforms exactly as the baseline does.
            return None;
        }
        for r in &s.quick_childlist_roots {
            Self::quick_container_metrics(&s, *r)?;
        }
        let (scroll_h, pad_w, pad_h, rect_w, rect_h) = Self::quick_container_metrics(&s, node)?;
        Self::quick_settle_transforms(&mut s);
        let px = |v: f32| v.round() as f64;
        Some(match field {
            0 => px(rect_w),
            1 => px(rect_h),
            4 => px(pad_w),
            5 => px(pad_h),
            6 => px(pad_w),
            7 => px(scroll_h),
            _ => return None,
        })
    }

    /// True when a cached `getBoundingClientRect` answer is exact for `node`:
    /// pending geometry changes are only childList edits inside fixed-size
    /// clipping block containers, and `node` is outside every such container
    /// and is not one of their ancestors.
    pub fn quick_cached_rect_ok(state: &Rc<RefCell<DomState>>, node: NodeId) -> bool {
        let mut s = state.borrow_mut();
        if s.styles_seq != s.mutation_seq && !s.styles.styles.is_empty() {
            let vp = s.viewport;
            s.styles.set_viewport(vp.w, vp.h);
            s.restyle_dirty();
        }
        if !s.quick_childlist_ok || s.quick_childlist_roots.is_empty() {
            return false;
        }
        if !s.transform_dirty.is_empty() && s.quick_cleared_geom_epoch != s.geom_epoch {
            return false;
        }
        for r in &s.quick_childlist_roots {
            if Self::quick_container_metrics(&s, *r).is_none() {
                return false;
            }
        }
        Self::quick_settle_transforms(&mut s);
        for r in &s.quick_childlist_roots {
            let mut cur = Some(node);
            while let Some(c) = cur {
                if c == *r {
                    return false;
                }
                cur = s.doc.parent(c);
            }
            let mut cur = Some(*r);
            while let Some(c) = cur {
                if c == node {
                    return false;
                }
                cur = s.doc.parent(c);
            }
        }
        true
    }

    pub fn ensure_layout(&mut self) {
        if self.layout.is_none() {
            self.rebuild();
        } else if self.state.borrow().dirty {
            self.refresh();
        }
    }

    /// Brings the layout up to date after script changes. When the changes
    /// since the last layout only recolor elements, their new styles are
    /// copied into the existing tree and only paint runs again; otherwise
    /// this is a full `rebuild`.
    pub fn refresh(&mut self) {
        let t = Instant::now();
        let patched = self.try_paint_patch();
        let t_patch = t.elapsed();
        if !patched {
            self.rebuild();
        }
        if std::env::var_os("VEYRA_DEBUG_PUMP").is_some() && t.elapsed() > Duration::from_millis(20) {
            eprintln!("REFRESH patch={t_patch:?} patched={patched} rebuild={:?}", t.elapsed() - t_patch);
        }
    }

    fn try_paint_patch(&mut self) -> bool {
        if self.layout.is_none() {
            return false;
        }
        {
            let mut s = self.state.borrow_mut();
            let wanted = Size::new(self.viewport.w.max(1.0), self.viewport.h.max(1.0));
            if s.geom_epoch != self.layout_epoch
                || s.styles.media.viewport != wanted
                || s.style_sources_cache.is_none()
                || s.styles.styles.is_empty()
            {
                return false;
            }
            if s.styles_seq != s.mutation_seq {
                s.restyle_dirty();
                s.styles_seq = s.mutation_seq;
            }
            if s.geom_epoch != self.layout_epoch {
                return false;
            }
        }
        let mut s = self.state.borrow_mut();
        if let Some(layout) = self.layout.as_mut() {
            if !s.paint_patch.is_empty() {
                fn patch(b: &mut veyra_layout::LayoutBox, s: &DomState) {
                    if let (Some(n), None) = (b.node, b.pseudo) {
                        let owner = if b.tag == "#text" { s.doc.parent(n) } else { Some(n) };
                        if let Some(owner) = owner {
                            if s.paint_patch.contains(&owner) {
                                if let Some(st) = s.styles.styles.get(&owner) {
                                    b.style = st.clone();
                                }
                            }
                        }
                    }
                    for c in b.children.iter_mut() {
                        patch(c, s);
                    }
                }
                if let Some(root) = layout.root.as_mut() {
                    patch(root, &s);
                }
                for t in layout.texts.iter_mut() {
                    let t = veyra_layout::layout::make_text_mut(t);
                    if t.node.is_none() && !t.is_marker {
                        continue;
                    }
                    if let Some(owner) = t.owner {
                        if s.paint_patch.contains(&owner) {
                            if let Some(st) = s.styles.styles.get(&owner) {
                                t.color = st.color;
                                t.decoration_color = st.text_decoration_color;
                            }
                        }
                    }
                }
            }
        }
        s.paint_patch.clear();
        s.dirty = false;
        s.layout_key = Some((s.mutation_seq, s.styles_seq));
        s.boxes_epoch = s.geom_epoch;
        s.quick_childlist_ok = true;
        s.quick_childlist_roots.clear();
        s.quick_style_pending = false;
        s.quick_cleared_geom_epoch = s.geom_epoch;
        drop(s);
        // A paint-only restyle can change pixels beyond the element's own box
        // (a shadow, a background that propagates, an inherited decoration),
        // so keep this a full repaint instead of guessing at rectangles.
        self.paint_cache = None;
        self.band_cache.borrow_mut().clear();
        self.paint_stale = false;
        self.rebuild_damage = None;
        self.layout_generation += 1;
        true
    }

    /// Re-runs layout when the document or its styles changed, so script that
    /// reads geometry sees the current tree instead of the boxes from the last
    /// paint pass. A browser flushes layout on these reads; pages rely on it to
    /// size themselves (they measure a node right after inserting it).
    /// Apply pending transform-only changes to the derived geometry now.
    /// Only needed when a read depends on a transform (a getBoundingClientRect
    /// of the transformed element or a descendant, or a scroll extent that
    /// contains one); unrelated geometry reads stay on the cached path.
    pub fn flush_pending_transforms(state: &Rc<RefCell<DomState>>) {
        let pending = !state.borrow().transform_dirty.is_empty();
        if !pending {
            return;
        }
        {
            let mut s = state.borrow_mut();
            s.geom_epoch += 1;
            s.layout_key = None;
        }
        Self::flush_layout(state);
    }

    pub fn flush_layout(state: &Rc<RefCell<DomState>>) {
        let (fonts, viewport) = {
            let s = state.borrow();
            let key = (s.mutation_seq, s.styles_seq);
            if s.layout_key == Some(key) {
                let need_env = s.styles.has_scroll_timeline_animations();
                let vp = s.viewport;
                drop(s);
                if need_env {
                    update_timeline_env_from_state(state, vp);
                }
                return;
            }
            let fonts = match &s.fonts {
                Some(f) => f.clone(),
                None => return,
            };
            (fonts, s.viewport)
        };
        // Styles before layout: a node added since the last full pass has no
        // computed style yet, and an unstyled node is dropped from layout, so
        // it would still measure as a zero-sized box. The same path a paint-time
        // restyle uses, so a `<style>` the script just inserted (or edited) is
        // part of the cascade by the time the geometry read happens.
        let flush_t0 = std::time::Instant::now();
        let flush_cpu_t0 = thread_cpu_ns();
        let mut flush_style = std::time::Duration::ZERO;
        let prof = veyra_layout::layout::profile_on();
        if prof {
            veyra_layout::layout::reset_profile_fragment_group_ns();
        }
        let mut prof_style_ns: u64 = 0;
        let mut prof_layout_ns: u64 = 0;
        let mut prof_full_document_ns: u64 = 0;
        if prof {
            veyra_layout::layout::reset_full_doc_subphases();
        }
        {
            let mut s = state.borrow_mut();
            if s.styles_seq != s.mutation_seq {
                let st = std::time::Instant::now();
                s.styles.set_viewport(viewport.w, viewport.h);
                s.restyle_dirty();
                let elapsed = st.elapsed();
                flush_style += elapsed;
                prof_style_ns += elapsed.as_nanos() as u64;
            }
            // Nothing that moves a box changed since the last layout (a class
            // that only recolors, an aria attribute): the geometry stands.
            if s.geom_epoch == s.boxes_epoch {
                s.layout_key = Some((s.mutation_seq, s.styles_seq));
                drop(s);
                if state.borrow().styles.has_scroll_timeline_animations() {
                    update_timeline_env_from_state(state, viewport);
                }
                return;
            }
        }
        let layout_started = std::time::Instant::now();
        let mut geometry_current_without_layout = false;
        let dirty: Vec<NodeId> = {
            let mut s = state.borrow_mut();
            let mut dirty: Vec<NodeId> = s.flush_dirty.drain().collect();
            if dirty.len() > 1 {
                let mut seen = HashSet::new();
                dirty.retain(|n| seen.insert(*n));
                let all: HashSet<NodeId> = dirty.iter().copied().collect();
                dirty.retain(|n| {
                    let mut cur = s.doc.parent(*n);
                    while let Some(p) = cur {
                        if all.contains(&p) {
                            return false;
                        }
                        cur = s.doc.parent(p);
                    }
                    true
                });
            }
            // Detached dirty roots have no box in the layout tree. When no
            // connected root remains and the cached tree is current, the
            // geometry boxes are still exact: return them without layout.
            let no_layout_roots = dirty.iter().all(|n| !s.doc.is_in_document(*n));
            let tree_current = s
                .flush_tree
                .as_ref()
                .map(|(_, tree)| tree.viewport == viewport)
                .unwrap_or(false);
            if no_layout_roots
                && tree_current
                && !s.layout_full
                && !s.styles.uses_anchor_positioning()
            {
                s.layout_key = Some((s.mutation_seq, s.styles_seq));
                s.boxes_epoch = s.geom_epoch;
                geometry_current_without_layout = true;
            }
            dirty
        };
        if geometry_current_without_layout {
            if state.borrow().styles.has_scroll_timeline_animations() {
                update_timeline_env_from_state(state, viewport);
            }
            return;
        }
        let prev_laid = state
            .borrow()
            .flush_tree
            .as_ref()
            .map(|t| t.1.boxes_laid)
            .unwrap_or(0);
        let prof_layout_started = prof.then(std::time::Instant::now);
        let cached = {
            let mut s = state.borrow_mut();
            let try_cache = !s.styles.uses_anchor_positioning()
                && !dirty.is_empty()
                && std::env::var_os("VEYRA_NO_INCREMENTAL").is_none();
            if try_cache {
                let pending_transforms: Vec<NodeId> = s.transform_dirty.iter().copied().collect();
                if let Some((_, mut tree)) = s.flush_tree.take() {
                    if tree.viewport == viewport {
                        let DomState { doc, styles, images, .. } = &mut *s;
                        // This mirror serves DOM reads only. The page keeps a
                        // separate layout tree with its own paint history.
                        tree.discard_paint_history();
                        // Pending transforms do not change layout boxes. Patch
                        // their cached box styles so this layout's finish_tree
                        // refreshes the exact derived geometry; do not add them
                        // as extra dirty roots that could force a full layout.
                        veyra_layout::layout::patch_box_transform_styles(
                            &mut tree,
                            styles,
                            &pending_transforms,
                        );
                        if veyra_layout::relayout_subtree(
                            doc,
                            styles,
                            &*fonts,
                            &EngineImages(images),
                            viewport,
                            &mut tree,
                            &dirty,
                        ) {
                            Some(tree)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        let used_incremental = cached.is_some();
        let tree = match cached {
            Some(tree) => {
                if let Some(t) = prof_layout_started { prof_layout_ns = t.elapsed().as_nanos() as u64; }
                tree
            }
            None => {
                let s = state.borrow();
                let doc_t = prof.then(std::time::Instant::now);
                let tree = layout_document_at(
                    &s.doc,
                    &s.styles,
                    &*fonts,
                    &EngineImages(&s.images),
                    viewport,
                    s.scroll,
                );
                if let Some(t) = doc_t {
                    prof_full_document_ns = t.elapsed().as_nanos() as u64;
                }
                tree
            }
        };
        if !used_incremental {
            if let Some(t) = prof_layout_started { prof_layout_ns = t.elapsed().as_nanos() as u64; }
        }
        let laid_this_flush = if used_incremental {
            tree.boxes_laid.saturating_sub(prev_laid)
        } else {
            veyra_layout::layout::layout_box_count(&tree)
        };
        let flush_layout_time = layout_started.elapsed();
        if std::env::var_os("VEYRA_DEBUG_FLUSH").is_some() {
            let sdbg = state.borrow();
            let names: Vec<String> = dirty
                .iter()
                .map(|n| format!("{}#{}", sdbg.doc.tag_name(*n), sdbg.doc.attr(*n, "id").unwrap_or_default()))
                .collect();
            eprintln!(
                "FLUSH {} seq={} dirty={} roots={:?}",
                if used_incremental { "incremental" } else { "full" },
                sdbg.mutation_seq,
                dirty.len(),
                names
            );
        }
        if std::env::var_os("VEYRA_DEBUG_FLUSH").is_some() {
            eprintln!(
                "FLUSH layout seq={} total_ms={:.1} style_ms={:.1} layout_ms={:.1}",
                state.borrow().mutation_seq,
                flush_t0.elapsed().as_secs_f64() * 1000.0,
                flush_style.as_secs_f64() * 1000.0,
                flush_layout_time.as_secs_f64() * 1000.0
            );
        }
        let prof_copy_started = prof.then(std::time::Instant::now);
        let mut copy_t = prof_copy_started;
        let mut copy_boxes_ns: u64 = 0;
        let mut copy_metrics_ns: u64 = 0;
        let mut copy_text_ns: u64 = 0;
        let mut copyback_ns: u64 = 0;
        let mut s = state.borrow_mut();
        // The flush tree is already the live geometry tree. DOM readers use
        // its boxes and metrics directly, so the old per-flush copy into
        // `s.boxes`/`s.metrics` is skipped here; rebuild moves the maps out
        // once when it needs the paint-side comparison views.
        s.flush_copy_skipped += 1;
        if prof {
            copyback_ns = copy_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
            copy_t = Some(std::time::Instant::now());
        }
        // Only rebuild advances the text signatures. The next paint must
        // compare against the previous frame, even after several DOM reads.
        s.svg_boxes.clear();
        s.grid_tracks = tree
            .grid_tracks
            .iter()
            .map(|(n, gt)| (*n, (gt.columns.clone(), gt.rows.clone())))
            .collect();
        if prof {
            copy_text_ns = copy_t.as_ref().map_or(0, |t| t.elapsed().as_nanos() as u64);
        }
        if prof {
            eprintln!(
                "PROBE_COPY boxes_ns={} metrics_ns={} grid_ns={}",
                copy_boxes_ns, copy_metrics_ns, copy_text_ns
            );
        }
        s.content_size = tree.content_size;
        s.layout_key = Some((s.mutation_seq, s.styles_seq));
        s.boxes_epoch = s.geom_epoch;
        s.flush_tree = Some((s.mutation_seq, tree));
        s.transform_dirty.clear();
        s.quick_childlist_ok = true;
        s.quick_childlist_roots.clear();
        s.quick_style_pending = false;
        s.flush_boxes_laid += laid_this_flush;
        s.flush_layout_calls += 1;
        if !used_incremental {
            s.flush_layout_full += 1;
        }
        s.flush_layout_ns += flush_t0.elapsed().as_nanos() as u64;
        s.flush_layout_cpu_ns += thread_cpu_ns().saturating_sub(flush_cpu_t0);
        s.flush_style_ns += flush_style.as_nanos() as u64;
        s.flush_layout_only_ns += flush_layout_time.as_nanos() as u64;
        let flush_total_ns = flush_t0.elapsed().as_nanos() as u64;
        if prof {
            let fragment_group_ns =
                veyra_layout::layout::profile_fragment_group_ns().min(prof_layout_ns);
            let layout_ns = prof_layout_ns.saturating_sub(fragment_group_ns);
            let paint_prep_ns = copy_text_ns;
            let other_ns = flush_total_ns
                .saturating_sub(prof_style_ns)
                .saturating_sub(layout_ns)
                .saturating_sub(fragment_group_ns)
                .saturating_sub(copyback_ns)
                .saturating_sub(paint_prep_ns);
            let share = |ns: u64| {
                if flush_total_ns > 0 {
                    ns as f64 / flush_total_ns as f64
                } else {
                    0.0
                }
            };
            let layout_subs = veyra_layout::layout::profile_layout_subphases();
            let ft_subs = veyra_layout::layout::profile_finish_tree_subphases();
            let full_subs = veyra_layout::layout::profile_full_doc_subphases();
            let layout_full_doc_ns = prof_full_document_ns.min(layout_ns);
            let layout_sub_sum = layout_full_doc_ns
                .saturating_add(layout_subs.iter().copied().fold(0u64, u64::saturating_add));
            let layout_other_ns = layout_ns.saturating_sub(layout_sub_sum);
            eprintln!(
                "PROF_FLUSH total_ns={} style_ns={} layout_ns={} fragment_group_ns={} copyback_ns={} paint_prep_ns={} other_ns={} dirty_roots={} incremental={} full={} style_ms={:.3} style_share={:.4} layout_ms={:.3} layout_share={:.4} fragment_group_ms={:.3} fragment_group_share={:.4} copyback_ms={:.3} copyback_share={:.4} paint_prep_ms={:.3} paint_prep_share={:.4} other_ms={:.3} other_share={:.4} layout_map_ns={} layout_children_ns={} layout_fixed_h_ns={} layout_abs_w_ns={} layout_table_ns={} layout_transform_ns={} layout_finish_full_ns={} layout_finish_incr_ns={} layout_post_swap_ns={} layout_post_text_ns={} layout_post_image_ns={} layout_prepare_ns={} layout_analysis_ns={} layout_absolute_ns={} layout_rejected_ns={} layout_profiler_output_ns={} layout_dispatch_ns={} layout_tail_ns={} ft_full_text_ink_ns={} ft_full_walk_ns={} ft_full_boxes_ns={} ft_inc_path_ns={} ft_inc_text_ink_ns={} ft_inc_remove_ns={} ft_inc_walk_ns={} ft_inc_gen_ns={} ft_inc_metrics_ns={} ft_inc_paint_ns={} ft_inc_marks_ns={} ft_inc_overflow_ns={} ft_inc_prelude_ns={} ft_inc_tail_ns={} layout_full_doc_ns={} layout_other_ns={} full_boxes_ns={} full_paths_ns={} full_finish_ns={} full_style_ns={} full_children_ns={}",
                flush_total_ns,
                prof_style_ns,
                layout_ns,
                fragment_group_ns,
                copyback_ns,
                paint_prep_ns,
                other_ns,
                dirty.len(),
                if used_incremental { 1 } else { 0 },
                if used_incremental { 0 } else { 1 },
                prof_style_ns as f64 / 1e6,
                share(prof_style_ns),
                layout_ns as f64 / 1e6,
                share(layout_ns),
                fragment_group_ns as f64 / 1e6,
                share(fragment_group_ns),
                copyback_ns as f64 / 1e6,
                share(copyback_ns),
                paint_prep_ns as f64 / 1e6,
                share(paint_prep_ns),
                other_ns as f64 / 1e6,
                share(other_ns),
                layout_subs[0],
                layout_subs[1],
                layout_subs[2],
                layout_subs[3],
                layout_subs[4],
                layout_subs[5],
                layout_subs[6],
                layout_subs[7],
                layout_subs[8],
                layout_subs[9],
                layout_subs[10],
                layout_subs[11],
                layout_subs[12],
                layout_subs[13],
                layout_subs[14],
                layout_subs[15],
                layout_subs[16],
                layout_subs[17],
                ft_subs[0],
                ft_subs[1],
                ft_subs[2],
                ft_subs[3],
                ft_subs[4],
                ft_subs[5],
                ft_subs[6],
                ft_subs[7],
                ft_subs[8],
                ft_subs[9],
                ft_subs[10],
                ft_subs[11],
                ft_subs[12],
                ft_subs[13],
                layout_full_doc_ns,
                layout_other_ns,
                full_subs[0],
                full_subs[1],
                full_subs[2],
                full_subs[3],
                full_subs[4]
            );
        }
        drop(s);
        if state.borrow().styles.has_scroll_timeline_animations() {
            update_timeline_env_from_state(state, viewport);
        }
    }

    /// Bounding box of an element nested inside an `<svg>`. Those elements have
    /// no layout box of their own — the SVG is laid out and drawn as one
    /// replaced image — so their geometry comes from the same walk the
    /// rasteriser makes, mapped into the root's box. `None` outside an SVG.
    pub fn svg_rect_of(state: &Rc<RefCell<DomState>>, node: NodeId) -> Option<Rect> {
        let mut s = state.borrow_mut();
        let (root, root_rect, markup) = {
            // Use the outermost `<svg>`: only that element has a layout box,
            // while a nested `<svg>` establishes a viewport inside it. Walking
            // to the nearest ancestor made boxes of shapes inside a nested
            // `<svg>` come back as 0x0.
            let mut cur = s.doc.parent(node)?;
            let mut svg_root = None;
            loop {
                if s.doc.tag_name(cur).eq_ignore_ascii_case("svg") {
                    svg_root = Some(cur);
                }
                match s.doc.parent(cur) {
                    Some(parent) => cur = parent,
                    None => break,
                }
            }
            let cur = svg_root?;
            let root_rect = *s.layout_boxes().get(&cur)?;
            if root_rect.w <= 0.0 || root_rect.h <= 0.0 {
                return None;
            }
            let markup = s.doc.outer_html(cur);
            (cur, root_rect, markup)
        };
        if !s.svg_boxes.contains_key(&root) {
            // The rasteriser only sees markup, so the computed font of each
            // text element has to be handed to it: a stylesheet's `font-size`
            // is what decides how wide `<text>` is. Only properties the cascade
            // actually declares are passed, so SVG presentation attributes
            // keep deciding everything the stylesheet did not set.
            let font_props = [
                "font-size",
                "font-family",
                "font-weight",
                "font-style",
                "letter-spacing",
            ];
            let mut fonts_used: Vec<veyra_paint::svg::SvgFont> = Vec::new();
            let mut stack = vec![root];
            while let Some(n) = stack.pop() {
                let mut font = veyra_paint::svg::SvgFont::default();
                if s.styles.is_styled(n) {
                    let wins = s.styles.winning_declarations(&s.doc, n, &font_props);
                    if !wins.is_empty() {
                        let st = s.styles.style(n);
                        for d in wins {
                            match d.property.as_str() {
                                "font-size" => {
                                    font.size = st.font_size_px();
                                    font.flags |= veyra_paint::svg::SvgFont::FONT_SIZE;
                                }
                                "font-family" => {
                                    font.family = st.font_family.clone();
                                    font.flags |= veyra_paint::svg::SvgFont::FAMILY;
                                }
                                "font-weight" => {
                                    font.weight = st.font_weight;
                                    font.flags |= veyra_paint::svg::SvgFont::WEIGHT;
                                }
                                "font-style" => {
                                    font.italic =
                                        st.font_style != veyra_css::style::FontStyle::Normal;
                                    font.flags |= veyra_paint::svg::SvgFont::ITALIC;
                                }
                                "letter-spacing" => {
                                    font.letter_spacing = st.letter_spacing;
                                    font.flags |= veyra_paint::svg::SvgFont::LETTER_SPACING;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                // `text-anchor` lives only on the presentation attributes,
                // so the markup keeps deciding it.
                font.anchor = 3;
                fonts_used.push(font);
                for child in s.doc.children(n).iter().rev() {
                    if s.doc.is_element(*child) {
                        stack.push(*child);
                    }
                }
            }
            let style_overrides = veyra_layout::svg_subtree_overrides(
                &s.doc,
                &s.styles,
                root,
                Some((root_rect.w, root_rect.h)),
            );
            let boxes = veyra_paint::svg::element_boxes_with_styles(
                &markup,
                root_rect.w,
                root_rect.h,
                s.fonts.as_deref(),
                &fonts_used,
                &style_overrides,
            );
            s.svg_boxes.insert(root, boxes);
        }
        let boxes = s.svg_boxes.get(&root)?;
        // Match the pre-order the measurement made over the markup.
        let mut idx = 0usize;
        let mut stack = vec![root];
        let mut found = None;
        while let Some(n) = stack.pop() {
            if n == node {
                found = Some(idx);
                break;
            }
            idx += 1;
            for child in s.doc.children(n).iter().rev() {
                if s.doc.is_element(*child) {
                    stack.push(*child);
                }
            }
        }
        let b = boxes.get(found?)?;
        // An SVG element with no geometry has an empty bounding box, which
        // `getBoundingClientRect` reports at the origin, not at the SVG's
        // corner. `<title>` and empty groups are the common cases.
        if b.w == 0.0 && b.h == 0.0 {
            return Some(Rect::new(0.0, 0.0, 0.0, 0.0));
        }
        Some(Rect::new(root_rect.x + b.x, root_rect.y + b.y, b.w, b.h))
    }

    /// True when the next `paint` would do work: the document changed, the
    /// scroll offset moved, or the caret moved. The shell uses it to skip the
    /// whole frame when an idle page is not changing, instead of redrawing and
    /// converting the framebuffer at 60 fps forever.
    pub fn needs_paint(&self) -> bool {
        let state = self.state.borrow();
        if state.dirty || self.paint_stale || state.media.wants_paint() {
            return true;
        }
        let caret = self.focused_caret();
        let bitmap_current = self.paint_cache.is_some()
            && self.paint_viewport == self.viewport
            && (self.paint_dpr - self.dpr).abs() < 0.001
            && self.paint_scroll == state.scroll
            && caret == self.painted_caret;
        // A GPU shell paints from the recorded display list instead.
        let list_current = self
            .recorded
            .as_ref()
            .map(|(key, recorded_caret, _)| *key == self.record_key(state.scroll) && *recorded_caret == caret)
            .unwrap_or(false);
        !(bitmap_current || list_current)
    }

    fn record_key(&self, scroll: Point) -> (u32, u32, u32, u32, u32, u64) {
        (scroll.x.to_bits(), scroll.y.to_bits(), self.viewport.w.to_bits(), self.viewport.h.to_bits(), self.dpr.to_bits(), self.layout_generation)
    }

    pub fn paint(&mut self) -> &Canvas {
        self.state.borrow_mut().flush_gl_canvases();
        if self.media_refresh() {
            self.paint_cache = None;
            self.band_cache.borrow_mut().clear();
            self.paint_stale = false;
            self.layout_generation += 1;
        }
        // Images the fetcher finished since the last frame must reach the
        // bitmap even when this frame would otherwise reuse it: the incremental
        // paths do not rasterise from scratch and would keep the placeholder.
        if self.layout.is_some() && self.ensure_layout_images() {
            self.paint_cache = None;
            self.band_cache.borrow_mut().clear();
            self.paint_stale = false;
            self.layout_generation += 1;
        }
        let scroll = self.state.borrow().scroll;
        let dirty = self.state.borrow().dirty;
        // A caret that moved (or a value edited in place) only needs pixels.
        if self.paint_cache.is_some() && self.focused_caret() != self.painted_caret {
            self.paint_cache = None;
        self.layout_generation += 1;
        }
        if self.paint_cache.is_some()
            && !dirty
            && self.paint_viewport == self.viewport
            && (self.paint_dpr - self.dpr).abs() < 0.001
        {
            if self.paint_scroll == scroll && !self.paint_stale {
                return self.paint_cache.as_ref().expect("paint cache");
            }
            let dx = scroll.x - self.paint_scroll.x;
            let dy = scroll.y - self.paint_scroll.y;
            // Only a whole-pixel scroll can reuse painted pixels: glyphs and
            // borders snap to the device grid, so an integer shift produces
            // exactly the pixels a full repaint would.
            if dx.fract() == 0.0
                && dy.fract() == 0.0
                && dx.abs() < self.viewport.w
                && dy.abs() < self.viewport.h
            {
                // A frame can scroll and also carry a bounded rebuild (testsite
                // logs a line on each scroll event). Bring the layout up to
                // date first: when the rebuild has damage rectangles,
                // paint_scrolled shifts the cached bitmap and repairs only
                // those regions. A paint-only patch or an unbounded rebuild
                // leaves the cache cleared or damage None, and paint_scrolled
                // falls back to a full repaint for that.
                if self.state.borrow().dirty || self.paint_stale {
                    self.ensure_layout();
                }
                if self.paint_cache.is_some() {
                    let (sw, sh) = self
                        .paint_cache
                        .as_ref()
                        .map(|c| (c.width, c.height))
                        .unwrap_or((1, 1));
                    veyra_paint::paint_stats_reset(sw, sh);
                    let t = Instant::now();
                    let cpu = thread_cpu_ns();
                    self.paint_scrolled(dx as i32, dy as i32);
                    self.timings.paint_ms += t.elapsed().as_millis() as u64;
                    self.timings.paint_cpu_ns += thread_cpu_ns().saturating_sub(cpu);
                    self.timings.paints += 1;
                    self.absorb_paint_stats();
                    return self.paint_cache.as_ref().expect("paint cache");
                }
            }
        }
        let scale = self.dpr.clamp(0.25, 8.0);
        let sw = (self.viewport.w * scale).round().max(1.0) as usize;
        let sh = (self.viewport.h * scale).round().max(1.0) as usize;
        veyra_paint::paint_stats_reset(sw, sh);
        let t = Instant::now();
        let cpu = thread_cpu_ns();
        self.paint_full();
        self.timings.paint_ms += t.elapsed().as_millis() as u64;
        self.timings.paint_cpu_ns += thread_cpu_ns().saturating_sub(cpu);
        self.timings.paints += 1;
        self.absorb_paint_stats();
        self.paint_cache.as_ref().expect("paint cache")
    }

    fn absorb_paint_stats(&mut self) {
        let st = veyra_paint::paint_stats_take();
        if st.rects == 0 {
            return;
        }
        let t = &mut self.timings;
        t.paint_rects += st.rects;
        t.paint_rects_max = t.paint_rects_max.max(st.rects);
        t.paint_area_px += st.area_px;
        t.paint_area_px_max = t.paint_area_px_max.max(st.area_px);
        t.paint_overdraw_px += st.overdraw_px;
        t.paint_overdraw_px_max = t.paint_overdraw_px_max.max(st.overdraw_px);
        t.paint_overdraw_extra_px += st.overdraw_extra_px;
    }

    /// The viewport as a display list for a GPU renderer: the same document,
    /// scroll offset, images and caret `paint` rasterises, recorded as
    /// drawing operations. Cached until any of those change.
    pub fn display_list(&mut self) -> Arc<veyra_paint::DisplayList> {
        self.state.borrow_mut().flush_gl_canvases();
        if self.media_refresh() {
            self.recorded = None;
            self.layout_generation += 1;
        }
        self.ensure_layout();
        if self.ensure_layout_images() {
            self.paint_cache = None;
            self.layout_generation += 1;
        }
        let scroll = self.state.borrow().scroll;
        let caret_now = self.focused_caret();
        let (sel_rects, sel_caret) = self.selection_overlay();
        let key = self.record_key(scroll);
        if let Some((cached_key, caret, list)) = &self.recorded {
            if *cached_key == key && *caret == caret_now {
                return list.clone();
            }
        }
        let layout = self.layout.as_ref().expect("layout");
        let list = {
            let state = self.state.borrow();
            let config = PaintConfig {
                tree: layout,
                fonts: &self.fonts,
                images: &state.images,
                viewport: self.viewport,
                scroll,
                scale: self.dpr,
                background: veyra_common::Color::WHITE,
                caret: caret_now,
                text_selection: if sel_rects.is_empty() { None } else { Some(sel_rects.as_slice()) },
                text_caret: sel_caret,
                canvases: Some(&state.canvas_images),
                cache: Some(&self.paint_snapshot_cache),
                paint_key: Some(veyra_paint::PaintKey {
                    layout: self.layout_generation,
                    styles: state.styles_seq,
                    mutation: state.mutation_seq,
                }),
                opaque_holes: None,
                opaque_covers: None,
            };
            Arc::new(veyra_paint::record_page(&config))
        };
        self.recorded = Some((key, caret_now, list.clone()));
        list
    }

    /// Forces the next `paint` to rasterise the whole viewport. Tests and
    /// screenshot tools use it to compare the incremental scroll path against
    /// a ground-truth repaint.
    pub fn invalidate_paint(&mut self) {
        self.paint_cache = None;
        self.band_cache.borrow_mut().clear();
        self.paint_stale = false;
        self.rebuild_damage = None;
        self.layout_generation += 1;
    }

    /// Band raster cache counters: rasterised, reused, direct fallbacks,
    /// invalidated by damage, and entries dropped by a full clear.
    pub fn band_stats(&self) -> (u64, u64, u64, u64, u64) {
        let bc = self.band_cache.borrow();
        (bc.rasterised, bc.reused, bc.fallbacks, bc.invalidated, bc.cleared)
    }

    fn paint_full(&mut self) {
        self.ensure_layout();
        // Paint is the last chance to load an image the page needs: CSS
        // `background-image` sources and images script inserted after the
        // last DOM scan never reach the earlier load pass.
        if self.ensure_layout_images() {
            self.paint_cache = None;
            self.band_cache.borrow_mut().clear();
            self.layout_generation += 1;
        }
        let scroll = self.state.borrow().scroll;
        let caret_now = self.focused_caret();
        // A rebuild that moved a bounded set of boxes can be repaired in place:
        // everywhere the damage rectangles do not cover is still exactly what a
        // full repaint would draw. Only the damaged rects get a backdrop fill
        // and a fresh paint, the same way a scroll band does.
        if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
            eprintln!(
                "DAMAGE paint_full stale={} cache={} vp_ok={} scroll_ok={} caret_ok={} damage={:?}",
                self.paint_stale,
                self.paint_cache.is_some(),
                self.paint_viewport == self.viewport,
                self.paint_scroll == scroll,
                self.painted_caret == caret_now,
                self.rebuild_damage.as_ref().map(|d| d.len())
            );
        }
        if self.paint_stale
            && std::env::var_os("VEYRA_NO_DAMAGE").is_none()
            && self.paint_cache.is_some()
            && self.paint_viewport == self.viewport
            && (self.paint_dpr - self.dpr).abs() < 0.001
            && self.paint_scroll == scroll
            && self.painted_caret == caret_now
        {
            if let Some(damage) = self.rebuild_damage.take() {
                if let Some(mut canvas) = self.paint_cache.take() {
                    let (background, margin, bounds, regions) = {
                        let layout = self.layout.as_ref().expect("layout");
                        let bounds = Rect::new(0.0, 0.0, canvas.width as f32, canvas.height as f32);
                        let margin = ink_margin(layout);
                        let regions: Vec<Rect> = damage
                            .iter()
                            .map(|r| {
                                let d = self.dpr;
                                let reach = local_ink_margin(layout, r);
                                expand_rect(
                                    Rect::new((r.x - scroll.x) * d, (r.y - scroll.y) * d, r.w * d, r.h * d),
                                    (reach + 16.0) * d,
                                    &bounds,
                                )
                            })
                            .collect();
                        (page_background(layout, veyra_common::Color::WHITE), margin, bounds, regions)
                    };
                    let area: f32 = regions.iter().map(|r| r.w * r.h).sum();
                    if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                        eprintln!(
                            "DAMAGE candidate rects={} area={:.0} bg_same={} caret_same={}",
                            regions.len(), area, background == self.paint_background, self.painted_caret == caret_now
                        );
                    }
                    if background == self.paint_background
                        && !regions.is_empty()
                        && area <= bounds.w * bounds.h * 0.55
                        && regions.len() <= 64
                    {
                        self.paint_margin = margin;
                        let mut fixed = Vec::new();
                        if let Some(layout) = &self.layout {
                            if let Some(root) = &layout.root {
                                collect_fixed_rects(root, &mut fixed, &layout.texts);
                            }
                        }
                        let d = self.dpr;
                        let fixed: Vec<(Rect, f32)> = fixed
                            .into_iter()
                            .map(|(r, reach)| (
                                Rect::new(r.x * d, r.y * d, r.w * d, r.h * d),
                                reach * d,
                            ))
                            .collect();
                        if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                            eprintln!("DAMAGE paint regions={} area={:.0} viewport={:.0}", regions.len(), area, bounds.w * bounds.h);
                        }
                        let use_bands = self.timings.paints > 0;
                        canvas = self.repaint_regions(canvas, regions, &fixed, use_bands);
                        self.paint_cache = Some(canvas);
                        self.paint_scroll = scroll;
                        self.paint_viewport = self.viewport;
                        self.paint_dpr = self.dpr;
                        self.painted_caret = caret_now;
                        self.paint_stale = false;
                        self.timings.damage_paints += 1;
                        self.timings.damage_only_paints += 1;
                        self.state.borrow_mut().dirty = false;
                        return;
                    }
                    self.paint_cache = Some(canvas);
                }
            }
        }
        let layout = self.layout.as_ref().expect("layout");
        let (sel_rects_full, sel_caret_full) = self.selection_overlay();
        let (canvas, background) = {
            let state = self.state.borrow();
            let background = page_background(layout, veyra_common::Color::WHITE);
            if background != self.paint_background {
                self.band_cache.borrow_mut().clear();
            }
            let scale = self.dpr.clamp(0.25, 8.0);
            let w = (self.viewport.w * scale).round().max(1.0) as usize;
            let h = (self.viewport.h * scale).round().max(1.0) as usize;
            let bounds = Rect::new(0.0, 0.0, w as f32, h as f32);
            let (full_cover, full_holes) = opaque_backdrop_rects(layout, scroll, self.dpr, bounds);
            let config = PaintConfig {
                tree: layout,
                fonts: &self.fonts,
                images: &state.images,
                viewport: self.viewport,
                scroll,
                scale: self.dpr,
                background: veyra_common::Color::WHITE,
                caret: caret_now,
                text_selection: if sel_rects_full.is_empty() { None } else { Some(sel_rects_full.as_slice()) },
                text_caret: sel_caret_full,
                canvases: Some(&state.canvas_images),
                cache: Some(&self.paint_snapshot_cache),
                paint_key: Some(veyra_paint::PaintKey {
                    layout: self.layout_generation,
                    styles: state.styles_seq,
                    mutation: state.mutation_seq,
                }),
                opaque_holes: Some(&full_holes),
                opaque_covers: Some(&full_cover),
            };
            let mut composed = None;
            // The first paint builds the initial frame directly; band reuse is
            // only useful once a later repaint can hit an unchanged range.
            let use_bands = self.timings.paints > 0 && bands_usable(self.dpr, scroll, w, bounds);
            if use_bands {
                let mut cand = Canvas::new(w, h);
                cand.fill(background);
                if paint_region_from_bands(
                    &config,
                    &mut cand,
                    bounds,
                    &self.band_cache,
                    self.layout_generation,
                    state.styles_seq,
                ) {
                    let mut fixed = Vec::new();
                    if let Some(root) = &layout.root {
                        collect_fixed_rects(root, &mut fixed, &layout.texts);
                    }
                    if !fixed.is_empty() {
                        cand = paint_region(&config, cand, bounds, FixedMode::Only);
                    }
                    composed = Some(cand);
                } else {
                    self.band_cache.borrow_mut().fallbacks += 1;
                }
            } else if self.timings.paints > 0 {
                self.band_cache.borrow_mut().fallbacks += 1;
            }
            (composed.unwrap_or_else(|| paint_page(&config)), background)
        };
        self.paint_background = background;
        self.paint_margin = ink_margin(layout);
        self.paint_cache = Some(canvas);
        self.paint_scroll = scroll;
        self.paint_viewport = self.viewport;
        self.paint_dpr = self.dpr;
        self.painted_caret = caret_now;
        self.paint_stale = false;
        self.rebuild_damage = None;
        self.timings.full_frame_paints += 1;
        self.state.borrow_mut().dirty = false;
    }

    /// Repaints only what a scroll exposed, over the pixels the previous frame
    /// already painted.
    ///
    /// A full viewport repaint was the whole cost of scrolling a long page
    /// (over 100 ms on a simple card grid). Shifting the painted canvas and
    /// rasterising the newly exposed band is a memmove plus a fraction of the
    /// pixels, and it is pixel-identical to a full repaint for an integer
    /// scroll delta. `overflow`/`fixed` boxes are the two things that break
    /// that assumption, so fixed boxes are painted separately in every region
    /// that is rebuilt.
    fn paint_scrolled(&mut self, dx: i32, dy: i32) {
        let Some(mut canvas) = self.paint_cache.take() else {
            self.paint_full();
            return;
        };
        // A rebuild that moved a bounded set of boxes: repaint those rects in
        // this same pass. If it cannot describe its damage (a stacking change,
        // a new sheet) the whole viewport has to be rasterised instead.
        let mut damage = Vec::new();
        let stale = self.paint_stale;
        let d = self.dpr;
        // The blit and the region backdrop assume the page background did not
        // change since the cached frame was painted. A rebuild that changed it
        // needs a full repaint.
        if let Some(layout) = &self.layout {
            if page_background(layout, veyra_common::Color::WHITE) != self.paint_background {
                self.paint_cache = Some(canvas);
                self.paint_full();
                return;
            }
        }
        if self.paint_stale && std::env::var_os("VEYRA_NO_DAMAGE").is_some() {
            self.paint_cache = Some(canvas);
            self.paint_full();
            return;
        }
        if self.paint_stale {
            if std::env::var_os("VEYRA_DEBUG_DAMAGE").is_some() {
                let s = self.state.borrow().scroll;
                eprintln!("DAMAGE scroll-paint at {s:?} rects={:?}", self.rebuild_damage.as_ref().map(|d| d.len()));
            }
            let margin = self.layout.as_ref().map(|l| ink_margin(l)).unwrap_or(self.paint_margin);
            match self.rebuild_damage.take() {
                Some(rects) => {
                    let scroll_now = self.state.borrow().scroll;
                    let bounds = Rect::new(0.0, 0.0, canvas.width as f32, canvas.height as f32);
                    let layout_now = self.layout.as_ref();
                    damage = rects
                        .iter()
                        .map(|r| {
                            let reach = layout_now
                                .map(|l| local_ink_margin(l, r))
                                .unwrap_or(margin);
                            expand_rect(
                                Rect::new((r.x - scroll_now.x) * d, (r.y - scroll_now.y) * d, r.w * d, r.h * d),
                                (reach + 16.0) * d,
                                &bounds,
                            )
                        })
                        .collect();
                    let area: f32 = damage.iter().map(|r| r.w * r.h).sum();
                    if damage.len() > 64 || area > bounds.w * bounds.h * 0.55 {
                        self.paint_cache = Some(canvas);
                        self.paint_full();
                        return;
                    }
                }
                None => {
                    self.paint_cache = Some(canvas);
                    self.paint_full();
                    return;
                }
            }
        }
        let scroll = self.state.borrow().scroll;
        let bounds = Rect::new(0.0, 0.0, canvas.width as f32, canvas.height as f32);
        // Content moves opposite to the scroll offset. Scroll deltas are CSS
        // pixels; the bitmap and its regions are device pixels.
        let (ddx, ddy) = ((dx as f32 * d) as i32, (dy as f32 * d) as i32);
        canvas.scroll_blit(-ddx, -ddy, self.paint_background);

        let damaged = !damage.is_empty();
        let mut regions = exposed_regions(ddx, ddy, bounds.w, bounds.h);
        regions.extend(damage);
        let mut fixed = Vec::new();
        if let Some(layout) = &self.layout {
            if let Some(root) = &layout.root {
                collect_fixed_rects(root, &mut fixed, &layout.texts);
            }
        }
        let fixed: Vec<(Rect, f32)> = fixed
            .into_iter()
            .map(|(r, reach)| (Rect::new(r.x * d, r.y * d, r.w * d, r.h * d), reach * d))
            .collect();
        // Fixed content stays on screen while the document moves, so the blit
        // dragged its pixels along with the content. Repaint the area it was
        // dragged into (content only), then paint the fixed boxes back where
        // they belong. The union of the old and moved rect is not damage: the
        // pixels at the new rect are already correct content from the blit and
        // only need the fixed layer drawn over them, and the old rect's own
        // pixels are covered by painting the box back on top. css2's 992x122
        // fixed header made a 312 px full-width region of that union, most of
        // it a pointless backdrop fill plus content repaint under the header.
        for (r, reach) in &fixed {
            let moved = Rect::new(r.x - ddx as f32, r.y - ddy as f32, r.w, r.h);
            regions.push(expand_rect(moved, *reach, &bounds));
        }
        let canvas = self.repaint_regions(canvas, regions, &fixed, stale);
        self.paint_cache = Some(canvas);
        self.paint_scroll = scroll;
        self.paint_viewport = self.viewport;
        self.paint_dpr = self.dpr;
        self.paint_stale = false;
        if stale && damaged {
            self.timings.damage_paints += 1;
        }
        self.timings.damage_only_paints += 1;
        self.state.borrow_mut().dirty = false;
    }

    /// Repaints `regions` (viewport coordinates) from scratch over `canvas`:
    /// backdrop, then content, then every fixed box that touches a region.
    /// A full repaint paints in the same order, so each region ends up
    /// byte-identical to what a full repaint would put there.
    ///
    /// With `use_bands`, full-width whole-pixel regions come from the cached
    /// document bands instead of a fresh clipped paint. A clean one-way scroll
    /// leaves `use_bands` false: `scroll_blit` already carries the retained
    /// pixels and each exposed band is rasterised exactly once, so a band copy
    /// would add memory traffic without any reuse. Frames that carry rebuild
    /// damage can repaint the same rows again, so they use the band cache.
    fn repaint_regions(
        &mut self,
        mut canvas: Canvas,
        mut regions: Vec<Rect>,
        fixed: &[(Rect, f32)],
        use_bands: bool,
    ) -> Canvas {
        let scroll = self.state.borrow().scroll;
        let caret_now = self.focused_caret();
        let bounds = Rect::new(0.0, 0.0, canvas.width as f32, canvas.height as f32);
        // Clip every damage rect to the visible viewport and merge overlapping
        // rects before painting, so no pixel is painted twice in one frame by
        // two regions (or by a region reaching outside the canvas).
        let mut kept: Vec<Rect> = Vec::with_capacity(regions.len());
        for r in regions {
            let mut r = r.intersection(&bounds);
            if r.is_empty() {
                continue;
            }
            loop {
                if let Some(pos) = kept.iter().position(|k| !k.intersection(&r).is_empty()) {
                    let k = kept.swap_remove(pos);
                    r = Rect::new(
                        k.x.min(r.x),
                        k.y.min(r.y),
                        k.right().max(r.right()) - k.x.min(r.x),
                        k.bottom().max(r.bottom()) - k.y.min(r.y),
                    );
                } else {
                    break;
                }
            }
            kept.push(r);
        }
        if kept.is_empty() {
            return canvas;
        }
        if std::env::var_os("VEYRA_DEBUG_SCROLL").is_some() {
            eprintln!("PAINT regions={kept:?} fixed={fixed:?}");
        }
        let layout = self.layout.as_ref().expect("layout");
        let (sel_rects_dmg, sel_caret_dmg) = self.selection_overlay();
        let state = self.state.borrow();
        let config = PaintConfig {
            tree: layout,
            fonts: &self.fonts,
            images: &state.images,
            viewport: self.viewport,
            scroll,
            scale: self.dpr,
            background: veyra_common::Color::WHITE,
            caret: caret_now,
            text_selection: if sel_rects_dmg.is_empty() { None } else { Some(sel_rects_dmg.as_slice()) },
            text_caret: sel_caret_dmg,
            canvases: Some(&state.canvas_images),
            cache: Some(&self.paint_snapshot_cache),
            paint_key: Some(veyra_paint::PaintKey {
                layout: self.layout_generation,
                styles: state.styles_seq,
                mutation: state.mutation_seq,
            }),
            opaque_holes: None,
            opaque_covers: None,
        };
        // Content first, fixed boxes last: a full repaint paints them in that
        // order too, so doing it per region instead would let a later region's
        // backdrop erase an earlier region's fixed pixels.
        for region in &kept {
            if use_bands {
                let served = paint_region_from_bands(
                    &config,
                    &mut canvas,
                    *region,
                    &self.band_cache,
                    self.layout_generation,
                    state.styles_seq,
                );
                if served {
                    continue;
                }
                self.band_cache.borrow_mut().fallbacks += 1;
            }
            // An opaque background paints the final pixel itself, so clearing
            // the backdrop under it is extra work that also counts as overdraw.
            // Fill only the parts of the region outside opaque boxes; their
            // own background still covers the old pixels.
            let (cover, holes) = opaque_backdrop_rects(layout, scroll, self.dpr, *region);
            let mut pieces = vec![*region];
            for k in &cover {
                pieces = pieces.into_iter().flat_map(|p| subtract_rect(p, k)).collect();
                if pieces.is_empty() {
                    break;
                }
            }
            for piece in pieces {
                canvas.fill_rect(piece, self.paint_background, bounds);
            }
            let direct_cfg = PaintConfig { opaque_holes: Some(&holes), ..config };
            canvas = paint_region(&direct_cfg, canvas, *region, FixedMode::Skip);
        }
        if !fixed.is_empty() {
            // Fixed pixels must be painted exactly once: a translucent header
            // painted twice turns 0.86 alpha into 0.98. Start from the boxes'
            // own rects, add every region a fixed box crosses (it was erased
            // there too), then union the overlapping ones so the passes are
            // disjoint.
            let mut cover: Vec<Rect> = fixed.iter().map(|(r, reach)| expand_rect(*r, *reach, &bounds)).collect();
            for region in &kept {
                if fixed.iter().any(|(r, reach)| {
                    !expand_rect(*r, *reach, &bounds).intersection(region).is_empty()
                }) {
                    cover.push(*region);
                }
            }
            cover.retain(|r| !r.is_empty());
            // Disjoint pieces of the exact union. Merging overlapping rects
            // into their bounding box made a full-height fixed sidebar plus
            // the full-width exposed band one viewport-sized pass every
            // scroll frame (Rust Book). Pixels in the box but outside every
            // cover rect hold no fixed ink, so leaving them out changes
            // nothing. Edges are snapped out to whole pixels so neighbouring
            // pieces never share (and paint twice) a partial pixel.
            let mut merged: Vec<Rect> = Vec::with_capacity(cover.len());
            for r in cover {
                let r = snap_out(r).intersection(&bounds);
                let mut pieces = vec![r];
                for m in &merged {
                    pieces = pieces.into_iter().flat_map(|p| subtract_rect(p, m)).collect();
                    if pieces.is_empty() {
                        break;
                    }
                }
                merged.extend(pieces);
            }
            for rect in merged {
                canvas = paint_region(&config, canvas, rect, FixedMode::Only);
            }
        }
        canvas
    }

    pub fn screenshot_png(&mut self) -> Vec<u8> {
        self.paint().to_png()
    }

    /// Case-insensitive matches of `query` across the whole laid-out text, in
    /// page document order.
    ///
    /// The finder matches in one stream built from every laid-out fragment: a
    /// space is inserted only where the layout itself had one (a gap between
    /// fragments) or where a fragment starts a new line. Adjacent inline runs
    /// such as `hel`<b>`lo`</b> therefore join without a space and match as one
    /// word. `N of M` counts a match once, however many fragments it covers.
    /// The fold is ASCII-only, so a non-ASCII capital does not match its lower
    /// case (documented in HANDOFF).
    pub fn find(&mut self, query: &str) -> Vec<FindMatch> {
        let needle: Vec<char> = query.chars().map(|c| c.to_ascii_lowercase()).collect();
        if needle.is_empty() {
            return Vec::new();
        }
        self.ensure_layout();
        let Some(layout) = self.layout.as_ref() else { return Vec::new() };
        // The joined text and, for each fragment, the char range it owns.
        let mut hay: Vec<char> = Vec::new();
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        let mut prev: Option<Rect> = None;
        for (i, frag) in layout.texts.iter().enumerate() {
            if frag.is_marker || frag.text.is_empty() {
                continue;
            }
            if let Some(p) = prev {
                let new_line = (frag.rect.y - p.y).abs() > 0.5 || frag.rect.x < p.x;
                let gap = frag.rect.x > p.right() + 0.5;
                if new_line || gap {
                    hay.push(' ');
                }
            }
            let start = hay.len();
            hay.extend(frag.text.chars().map(|c| c.to_ascii_lowercase()));
            spans.push((start, hay.len(), i));
            prev = Some(frag.rect);
        }
        let n = needle.len();
        let mut out = Vec::new();
        let mut i = 0;
        while i + n <= hay.len() {
            if hay[i..i + n] != needle[..] {
                i += 1;
                continue;
            }
            let end = i + n;
            let mut rects = Vec::new();
            let mut node = None;
            for (start, stop, frag_index) in &spans {
                if *stop <= i || *start >= end {
                    continue;
                }
                let frag = &layout.texts[*frag_index];
                let chars: Vec<char> = frag.text.chars().collect();
                let a = i.max(*start) - start;
                let b = (end.min(*stop) - start).min(chars.len());
                if a >= b {
                    continue;
                }
                let prefix: String = chars[..a].iter().collect();
                let body: String = chars[a..b].iter().collect();
                let x = TextMeasure::measure(&*self.fonts, &prefix, &frag.font);
                let w = TextMeasure::measure(&*self.fonts, &body, &frag.font).max(1.0);
                rects.push(Rect::new(frag.rect.x + x, frag.rect.y, w, frag.rect.h));
                node = node.or(frag.node);
            }
            if !rects.is_empty() {
                out.push(FindMatch { rects, node });
            }
            // Non-overlapping, like Chrome's find: "aa" in "aaa" is one match.
            i = end;
        }
        out
    }

    /// Scrolls the page so `rect` (page coordinates) sits inside the viewport
    /// with a small margin, and returns the new scroll position.
    pub fn scroll_into_view(&mut self, rect: Rect) -> Point {
        let scroll = self.state.borrow().scroll;
        let mut y = scroll.y;
        if rect.y < scroll.y + 8.0 {
            y = (rect.y - 24.0).max(0.0);
        } else if rect.bottom() > scroll.y + self.viewport.h - 8.0 {
            y = (rect.bottom() - self.viewport.h + 24.0).max(0.0);
        }
        let content = self.content_size();
        let y = y.min((content.h - self.viewport.h).max(0.0));
        let point = Point::new(scroll.x, y);
        self.set_scroll(point);
        point
    }

    /// Prints the page as one PNG sheet per viewport height into `folder`, so
    /// the output is a real file a viewer can open and step through. Fixed
    /// headers repeat on every sheet, as they do in a print preview.
    pub fn print_pages(&mut self, folder: &std::path::Path, name: &str) -> std::io::Result<Vec<PathBuf>> {
        std::fs::create_dir_all(folder)?;
        let before = self.state.borrow().scroll;
        let content = self.content_size();
        let sheet = self.viewport.h.max(1.0);
        let count = ((content.h / sheet).ceil() as usize).clamp(1, 400);
        let mut out = Vec::new();
        for i in 0..count {
            self.set_scroll(Point::new(0.0, i as f32 * sheet));
            let path = folder.join(format!("{name}-page-{}.png", i + 1));
            std::fs::write(&path, self.screenshot_png())?;
            out.push(path);
        }
        self.set_scroll(before);
        Ok(out)
    }

    /// Rasterise the whole document, not just the viewport. Layout keeps the
    /// page's real viewport (so `vh` and media queries are unchanged); only the
    /// paint surface grows to the layout's content height. Fixed boxes are
    /// painted at their viewport positions, as in a full-page browser capture.
    pub fn screenshot_full_png(&mut self) -> Vec<u8> {
        self.ensure_layout();
        self.state.borrow_mut().flush_gl_canvases();
        if self.ensure_layout_images() {
            self.layout_generation += 1;
        }
        let content = self.content_size();
        let viewport = Size::new(self.viewport.w, content.h.max(self.viewport.h));
        let layout = self.layout.as_ref().expect("layout");
        let state = self.state.borrow();
        let config = PaintConfig {
            tree: layout,
            fonts: &self.fonts,
            images: &state.images,
            viewport,
            scroll: Point::new(0.0, 0.0),
            scale: self.dpr,
            background: veyra_common::Color::WHITE,
            caret: None,
            text_selection: None,
            text_caret: None,
            canvases: Some(&state.canvas_images),
            cache: Some(&self.paint_snapshot_cache),
            paint_key: Some(veyra_paint::PaintKey {
                layout: self.layout_generation,
                styles: state.styles_seq,
                mutation: state.mutation_seq,
            }),
            opaque_holes: None,
            opaque_covers: None,
        };
        veyra_paint::paint_page(&config).to_png()
    }

    /// Dispatch a click at content coordinates and return a navigation target
    /// when a link/JS navigation was requested.
    pub fn handle_click(&mut self, x: f32, y: f32) -> Option<Url> {
        self.handle_pointer_down(x, y, 0, false);
        self.handle_pointer_up(x, y)
    }

    /// Left/right button press in page content coordinates. Starts a text
    /// selection drag, sets a field caret, focuses a control and fires
    /// `mousedown`.
    pub fn handle_pointer_down(&mut self, x: f32, y: f32, button: u8, shift: bool) {
        self.ensure_layout();
        let now = Instant::now();
        let mut count = 1u8;
        if button == 0 {
            if let Some((lx, ly, t, lb, lc)) = self.last_press {
                if lb == button
                    && now.duration_since(t) <= std::time::Duration::from_millis(450)
                    && (lx - x).abs() <= 4.0
                    && (ly - y).abs() <= 4.0
                {
                    count = lc.saturating_add(1).min(3);
                }
            }
            self.last_press = Some((x, y, now, button, count));
        }
        self.press_pos = Some((x, y));
        self.press_moved = false;
        let scroll = self.state.borrow().scroll;
        let point = Point::new(x + scroll.x, y + scroll.y);
        let hit = self
            .layout
            .as_ref()
            .and_then(|l| l.hit_test(point))
            .unwrap_or_else(|| self.state.borrow().doc.root);
        let target = {
            let s = self.state.borrow();
            let mut n = hit;
            while !s.doc.is_element(n) && n != s.doc.root {
                match s.doc.parent(n) {
                    Some(p) => n = p,
                    None => break,
                }
            }
            n
        };
        let down_prevented = self.dispatch_mouse("mousedown", target, x, y);
        if button == 0 && !down_prevented {
            self.focus_from_pointer(target, point, count, shift);
        }
    }

    /// Pointer movement with a button held (or hovering): extends a page or
    /// field selection drag.
    pub fn handle_pointer_move(&mut self, x: f32, y: f32) {
        if let Some((px, py)) = self.press_pos {
            if (px - x).abs() > 3.0 || (py - y).abs() > 3.0 {
                self.press_moved = true;
            }
        }
        let Some(drag) = self.drag else { return };
        self.ensure_layout();
        let scroll = self.state.borrow().scroll;
        let point = Point::new(x + scroll.x, y + scroll.y);
        match drag {
            DragState::Page { .. } => {
                let Some(map) = self.page_text_map() else { return };
                let Some(pos) = crate::textsel::hit_test(&self.fonts, &map, point, true) else { return };
                let mut changed = false;
                {
                    let mut s = self.state.borrow_mut();
                    if let Some(sel) = s.page_sel.as_mut() {
                        if sel.sig == map.sig && sel.focus != pos {
                            sel.focus = pos;
                            changed = true;
                        }
                    }
                }
                if changed {
                    self.invalidate_selection_paint();
                }
            }
            DragState::Field { node, .. } => {
                let Some(c) = self.caret_at_point(node, point) else { return };
                let mut changed = false;
                {
                    let mut s = self.state.borrow_mut();
                    let anchor = s.carets.get(&node).map(|(_, a)| *a).unwrap_or(c);
                    if s.carets.get(&node).copied() != Some((c, anchor)) {
                        s.carets.insert(node, (c, anchor));
                        changed = true;
                    }
                }
                if changed {
                    self.invalidate_selection_paint();
                }
            }
        }
    }

    /// Button release: ends a drag, then fires `mouseup` and (unless the
    /// pointer dragged) `click` with its default actions.
    pub fn handle_pointer_up(&mut self, x: f32, y: f32) -> Option<Url> {
        self.ensure_layout();
        self.drag = None;
        let moved = self.press_moved;
        self.press_pos = None;
        let scroll = self.state.borrow().scroll;
        let point = Point::new(x + scroll.x, y + scroll.y);
        let hit = self
            .layout
            .as_ref()
            .and_then(|l| l.hit_test(point))
            .unwrap_or_else(|| self.state.borrow().doc.root);
        let target = {
            let s = self.state.borrow();
            let mut n = hit;
            while !s.doc.is_element(n) && n != s.doc.root {
                match s.doc.parent(n) {
                    Some(p) => n = p,
                    None => break,
                }
            }
            n
        };
        self.dispatch_mouse("mouseup", target, x, y);
        if moved {
            self.press_moved = false;
            self.pump();
            return self.take_navigation();
        }
        // `click` runs the default actions (links, checkboxes, submit).
        self.state.borrow_mut().media.autoplay_allowed = true;
        let click = self.mouse_event("click", x, y);
        if let Err(e) = dispatch_event_object(&mut self.js, &self.state, target, "click", Some(click)) {
            self.errors.push(format!("click: {e}"));
        }
        self.pump();
        self.take_navigation()
    }

    /// Deepest element box that contains `point` (walks boxes, preferring
    /// descendants so an inline link resolves to its own node).
    fn deep_hit(&mut self, point: Point) -> Option<veyra_dom::NodeId> {
        let layout = self.layout.as_ref()?;
        let root = layout.root.as_ref()?;
        let mut found: Option<(u32, veyra_dom::NodeId)> = None;
        fn visit(b: &veyra_layout::LayoutBox, p: Point, depth: u32, best: &mut Option<(u32, veyra_dom::NodeId)>) {
            if b.clip && !b.rect.contains(p) {
                return;
            }
            if b.rect.contains(p) {
                if let Some(n) = b.node {
                    if best.map(|(d, _)| depth >= d).unwrap_or(true) {
                        *best = Some((depth, n));
                    }
                }
            }
            for c in &b.children {
                visit(c, p, depth + 1, best);
            }
        }
        visit(root, point, 0, &mut found);
        found.map(|(_, n)| n)
    }

    /// Focuses an editable field (input, textarea or contenteditable) without
    /// changing its caret.
    fn set_focus_for_field(&mut self, node: veyra_dom::NodeId) {
        let old = self.state.borrow().focused;
        if old == Some(node) {
            return;
        }
        if let Some(o) = old {
            let _ = self.dispatch_simple(o, "blur");
            let _ = self.dispatch_simple(o, "focusout");
        }
        self.state.borrow_mut().focused = Some(node);
        let _ = self.dispatch_simple(node, "focus");
        let _ = self.dispatch_simple(node, "focusin");
        self.paint_cache = None;
        self.band_cache.borrow_mut().clear();
        self.recorded = None;
        self.layout_generation += 1;
    }

    /// Context-menu request at page coordinates: fires `contextmenu` and
    /// reports what the menu can act on. `None` when the page cancelled it.
    pub fn context_menu_info(&mut self, x: f32, y: f32) -> Option<ContextMenuInfo> {
        self.ensure_layout();
        let scroll = self.state.borrow().scroll;
        let point = Point::new(x + scroll.x, y + scroll.y);
        let hit = self
            .layout
            .as_ref()
            .and_then(|l| l.hit_test(point))
            .unwrap_or_else(|| self.state.borrow().doc.root);
        // The hit box for inline text is the paragraph; find the deepest
        // element whose box contains the point so links and inline controls
        // resolve to their own node.
        let hit = self.deep_hit(point).unwrap_or(hit);
        // A right click inside an editable field focuses it first, the way a
        // browser does, so Cut/Paste apply to that field.
        {
            let s = self.state.borrow();
            let mut cur = Some(hit);
            let mut field = None;
            while let Some(n) = cur {
                if s.doc.is_element(n) {
                    let tag = s.doc.tag_name(n);
                    let ce = s.doc.attr(n, "contenteditable").map(|v| v != "false").unwrap_or(false);
                    if (matches!(tag, "input" | "textarea") || ce)
                        && s.doc.attr(n, "disabled").is_none()
                        && !(tag == "input" && s.doc.attr(n, "type").map(|t| t.eq_ignore_ascii_case("hidden")).unwrap_or(false))
                    {
                        field = Some(n);
                        break;
                    }
                }
                cur = s.doc.parent(n);
            }
            drop(s);
            if let Some(node) = field {
                self.set_focus_for_field(node);
                let had_sel = self.state.borrow().carets.get(&node).map(|(c, a)| c != a).unwrap_or(false);
                if !had_sel {
                    if let Some(caret) = self.caret_at_point(node, point) {
                        self.state.borrow_mut().carets.insert(node, (caret, caret));
                    }
                }
                self.invalidate_selection_paint();
            }
        }
        // A right click on unselected page text places a collapsed caret there
        // (it is not a visible highlight); a right click on an existing
        // selection leaves it alone, as in Chrome.
        let place_caret = self.state.borrow().page_sel.is_none() && self.editable_focus().is_none();
        if place_caret {
            if let Some(map) = self.page_text_map() {
                if let Some(pos) = crate::textsel::hit_test(&self.fonts, &map, point, false) {
                    let mut s = self.state.borrow_mut();
                    s.page_sel = Some(crate::textsel::PageSelection { anchor: pos, focus: pos, sig: map.sig });
                }
            }
        }
        let target = {
            let s = self.state.borrow();
            let mut n = hit;
            while !s.doc.is_element(n) && n != s.doc.root {
                match s.doc.parent(n) {
                    Some(p) => n = p,
                    None => break,
                }
            }
            n
        };
        let prevented = self.dispatch_mouse("contextmenu", target, x, y);
        if prevented {
            return None;
        }
        let editable = self.editable_focus();
        let (editable_flag, has_selection) = match editable {
            Some(node) => {
                let edit = self.field_edit(node);
                (true, edit.has_selection() && !edit.selected_text().is_empty())
            }
            None => {
                let map = self.page_text_map();
                let has = map
                    .as_ref()
                    .zip(self.state.borrow().page_sel)
                    .map(|(m, sel)| sel.sig == m.sig && sel.anchor != sel.focus)
                    .unwrap_or(false);
                (false, has)
            }
        };
        let has_text = editable.is_some()
            || self
                .page_text_map()
                .map(|m| !m.is_empty())
                .unwrap_or(false);
        let link = {
            let s = self.state.borrow();
            let mut cur = Some(target);
            let mut found = None;
            while let Some(n) = cur {
                if s.doc.is_element(n) && s.doc.tag_name(n) == "a" {
                    if let Some(href) = s.doc.attr(n, "href") {
                        let resolved = s.base.resolve(href).to_string();
                        found = Some(resolved);
                        break;
                    }
                }
                cur = s.doc.parent(n);
            }
            // The hit box can be the paragraph that holds the inline link, so
            // check the text fragments under the point for a link ancestor.
            if found.is_none() {
                if let Some(layout) = self.layout.as_ref() {
                    for t in &layout.texts {
                        if t.rect.contains(point) {
                            let mut n = t.node;
                            while let Some(id) = n {
                                if s.doc.is_element(id) && s.doc.tag_name(id) == "a" {
                                    if let Some(href) = s.doc.attr(id, "href") {
                                        found = Some(s.base.resolve(href).to_string());
                                        break;
                                    }
                                }
                                n = s.doc.parent(id);
                            }
                            if found.is_some() {
                                break;
                            }
                        }
                    }
                }
            }
            found
        };
        Some(ContextMenuInfo { editable: editable_flag, has_selection, has_text, link })
    }

    /// Selects everything: the focused field's text, or all selectable page
    /// text.
    pub fn select_all(&mut self) {
        self.ensure_layout();
        if let Some(node) = self.editable_focus() {
            let mut edit = self.field_edit(node);
            let changed = edit.apply(veyra_common::EditCommand::SelectAll);
            self.commit_field(node, &edit, changed, "selectAll", None);
            self.invalidate_selection_paint();
            return;
        }
        if let Some(map) = self.page_text_map() {
            if !map.is_empty() {
                let mut s = self.state.borrow_mut();
                s.page_sel = Some(crate::textsel::PageSelection {
                    anchor: 0,
                    focus: map.len(),
                    sig: map.sig,
                });
                drop(s);
                self.invalidate_selection_paint();
            }
        }
    }

    /// Clears the page selection, if any.
    pub fn clear_selection(&mut self) {
        let had = self.state.borrow_mut().page_sel.take().is_some();
        if had {
            self.invalidate_selection_paint();
        }
    }

    /// Text of the current selection (field or page), for clipboard copy.
    pub fn selected_text(&self) -> String {
        if let Some(node) = self.editable_focus() {
            return self.field_edit(node).selected_text();
        }
        let Some(map) = self.page_text_map() else { return String::new() };
        let s = self.state.borrow();
        let Some(sel) = s.page_sel else { return String::new() };
        if sel.sig != map.sig {
            return String::new();
        }
        crate::textsel::selection_text(&map, sel.anchor, sel.focus)
    }

    /// True when the focused editable element has a non-empty selection.
    pub fn has_selection(&self) -> bool {
        if let Some(node) = self.editable_focus() {
            return self.field_edit(node).has_selection();
        }
        let Some(map) = self.page_text_map() else { return false };
        let s = self.state.borrow();
        s.page_sel
            .map(|sel| sel.sig == map.sig && sel.anchor != sel.focus)
            .unwrap_or(false)
    }

    fn invalidate_selection_paint(&mut self) {
        self.paint_cache = None;
        self.band_cache.borrow_mut().clear();
        self.recorded = None;
        self.layout_generation += 1;
    }

    /// Nearest contenteditable root at or above `node`, stopping at
    /// `contenteditable="false"`.
    pub fn contenteditable_root(&self, node: veyra_dom::NodeId) -> Option<veyra_dom::NodeId> {
        let s = self.state.borrow();
        let mut cur = Some(node);
        while let Some(n) = cur {
            if s.doc.is_element(n) {
                if let Some(v) = s.doc.attr(n, "contenteditable") {
                    let low = v.trim().to_ascii_lowercase();
                    if low == "false" {
                        return None;
                    }
                    if low.is_empty() || low == "true" || low == "plaintext-only" {
                        return Some(n);
                    }
                }
            }
            cur = s.doc.parent(n);
        }
        None
    }

    /// Builds the selectable page map: fragments not inside disabled or
    /// `user-select: none` elements, form controls, or script/style content.
    fn page_text_map(&self) -> Option<crate::textsel::TextMap> {
        let layout = self.layout.as_ref()?;
        let s = self.state.borrow();
        let doc = &s.doc;
        let mut user_select: HashMap<veyra_dom::NodeId, veyra_css::style::UserSelect> = HashMap::new();
        fn collect(
            b: &veyra_layout::LayoutBox,
            out: &mut HashMap<veyra_dom::NodeId, veyra_css::style::UserSelect>,
        ) {
            if let Some(n) = b.node {
                out.insert(n, b.style.user_select);
            }
            for c in &b.children {
                collect(c, out);
            }
        }
        if let Some(root) = layout.root.as_ref() {
            collect(root, &mut user_select);
        }
        let wanted = |frag: &veyra_layout::TextFragment| -> bool {
            if frag.is_marker || frag.text.is_empty() {
                return false;
            }
            let Some(start) = frag.node.or(frag.owner) else { return false };
            let mut elem = start;
            while !doc.is_element(elem) {
                match doc.parent(elem) {
                    Some(p) => elem = p,
                    None => return false,
                }
            }
            if let Some(veyra_css::style::UserSelect::None) = user_select.get(&elem) {
                return false;
            }
            let mut cur = Some(elem);
            while let Some(n) = cur {
                if doc.is_element(n) {
                    let tag = doc.tag_name(n);
                    if matches!(tag, "input" | "textarea" | "select" | "option" | "button" | "script" | "style" | "noscript") {
                        return false;
                    }
                    if doc.attr(n, "disabled").is_some() {
                        return false;
                    }
                }
                cur = doc.parent(n);
            }
            true
        };
        Some(crate::textsel::build_map(&self.fonts, layout, wanted))
    }

    /// Text geometry for a contenteditable element: the fragment map plus the
    /// map flat position -> document text char index alignment.
    fn contenteditable_map(&self, node: veyra_dom::NodeId) -> Option<(crate::textsel::TextMap, Vec<usize>, usize)> {
        let layout = self.layout.as_ref()?;
        let text = {
            let s = self.state.borrow();
            s.form_values
                .get(&node)
                .cloned()
                .unwrap_or_else(|| s.doc.text_content(node))
        };
        let map = {
            let s = self.state.borrow();
            crate::textsel::build_map_under(&self.fonts, layout, &s.doc, node)
        };
        let text_chars: Vec<char> = text.chars().collect();
        let mut m2d = Vec::with_capacity(map.chars.len());
        let mut from = 0usize;
        for c in &map.chars {
            let mut found = None;
            for j in from..text_chars.len() {
                if text_chars[j] == c.ch {
                    found = Some(j);
                    break;
                }
            }
            let j = found.unwrap_or(from.min(text_chars.len()));
            m2d.push(j);
            from = if j < text_chars.len() { j + 1 } else { j };
        }
        Some((map, m2d, text_chars.len()))
    }

    fn ce_doc_to_flat(m2d: &[usize], caret: usize, map_len: usize) -> usize {
        m2d.iter().filter(|&&j| j < caret).count().min(map_len)
    }

    fn ce_flat_to_doc(m2d: &[usize], flat: usize, doc_len: usize) -> usize {
        if flat < m2d.len() {
            m2d[flat]
        } else {
            doc_len
        }
    }

    /// Selection highlight rectangles (page coords) and contenteditable caret
    /// rectangle for the current paint.
    fn selection_overlay(&self) -> (Vec<Rect>, Option<Rect>) {
        let editable = self.editable_focus();
        if let Some(node) = editable {
            // A focused input/textarea paints its own selection in the field
            // painter; only contenteditable needs the overlay.
            if self.contenteditable_root(node) == Some(node) {
                let edit = self.field_edit(node);
                if let Some((map, m2d, doc_len)) = self.contenteditable_map(node) {
                    let a = Self::ce_doc_to_flat(&m2d, edit.anchor.min(edit.caret), map.len());
                    let b = Self::ce_doc_to_flat(&m2d, edit.anchor.max(edit.caret), map.len());
                    let rects = crate::textsel::selection_rects(&map, a, b);
                    if a == b {
                        let caret = crate::textsel::caret_rect(&map, a).or_else(|| {
                            // Empty contenteditable: draw at the element's box.
                            let layout = self.layout.as_ref()?;
                            fn find(b: &veyra_layout::LayoutBox, node: veyra_dom::NodeId) -> Option<Rect> {
                                if b.node == Some(node) {
                                    return Some(b.content);
                                }
                                b.children.iter().find_map(|c| find(c, node))
                            }
                            let r = find(layout.root.as_ref()?, node)?;
                            let _ = doc_len;
                            Some(Rect::new(r.x + 1.0, r.y + 2.0, 1.0, (r.h - 4.0).max(12.0)))
                        });
                        return (Vec::new(), caret);
                    }
                    return (rects, None);
                }
            }
            return (Vec::new(), None);
        }
        let Some(map) = self.page_text_map() else { return (Vec::new(), None) };
        let s = self.state.borrow();
        let Some(sel) = s.page_sel else { return (Vec::new(), None) };
        if sel.sig != map.sig {
            return (Vec::new(), None);
        }
        (crate::textsel::selection_rects(&map, sel.anchor, sel.focus), None)
    }

    fn mouse_event(&mut self, ty: &str, x: f32, y: f32) -> Value {
        let ev = self.js.object();
        if let Some(o) = ev.as_object() {
            use veyra_js::value::define;
            let scroll = self.state.borrow().scroll;
            define(o, "type", Value::string(ty));
            for (k, v) in [
                ("clientX", x),
                ("clientY", y),
                ("x", x),
                ("y", y),
                ("pageX", x + scroll.x),
                ("pageY", y + scroll.y),
                ("screenX", x),
                ("screenY", y),
                ("offsetX", 0.0),
                ("offsetY", 0.0),
                ("button", 0.0),
                ("buttons", if ty == "mousedown" { 1.0 } else { 0.0 }),
                ("detail", 1.0),
            ] {
                define(o, k, Value::Number(v as f64));
            }
            for k in ["ctrlKey", "shiftKey", "altKey", "metaKey"] {
                define(o, k, Value::Bool(false));
            }
            define(o, "bubbles", Value::Bool(true));
            define(o, "cancelable", Value::Bool(true));
            define(o, "composed", Value::Bool(true));
            define(o, "isTrusted", Value::Bool(true));
        }
        ev
    }

    fn dispatch_mouse(&mut self, ty: &str, target: veyra_dom::NodeId, x: f32, y: f32) -> bool {
        let ev = self.mouse_event(ty, x, y);
        match dispatch_event_object(&mut self.js, &self.state, target, ty, Some(ev)) {
            Ok(p) => p,
            Err(e) => {
                self.errors.push(format!("{ty}: {e}"));
                false
            }
        }
    }

    /// Mousedown's default action: focus the nearest focusable ancestor (or
    /// clear focus), then set a field caret/selection or start a page text
    /// selection.
    fn focus_from_pointer(
        &mut self,
        target: veyra_dom::NodeId,
        point: Point,
        count: u8,
        shift: bool,
    ) {
        let focusable = {
            let s = self.state.borrow();
            let mut cur = Some(target);
            let mut found = None;
            while let Some(n) = cur {
                if s.doc.is_element(n) {
                    let tag = s.doc.tag_name(n);
                    let ce = s.doc.attr(n, "contenteditable").map(|v| v != "false").unwrap_or(false);
                    let ok = s.doc.attr(n, "disabled").is_none()
                        && (matches!(tag, "input" | "textarea" | "select" | "button")
                            || (tag == "a" && s.doc.attr(n, "href").is_some())
                            || s.doc.attr(n, "tabindex").is_some()
                            || ce);
                    if ok {
                        found = Some(n);
                        break;
                    }
                }
                cur = s.doc.parent(n);
            }
            found
        };
        let old = self.state.borrow().focused;
        if old != focusable {
            if let Some(o) = old {
                let _ = self.dispatch_simple(o, "blur");
                let _ = self.dispatch_simple(o, "focusout");
            }
            self.state.borrow_mut().focused = focusable;
            if let Some(n) = focusable {
                let _ = self.dispatch_simple(n, "focus");
                let _ = self.dispatch_simple(n, "focusin");
            }
            self.paint_cache = None;
            self.band_cache.borrow_mut().clear();
            self.recorded = None;
            self.layout_generation += 1;
        }
        let Some(node) = focusable else {
            // Clicking plain content drops any page selection.
            let had = self.state.borrow_mut().page_sel.take().is_some();
            self.drag = None;
            if had {
                self.invalidate_selection_paint();
            }
            return;
        };
        if let Some(edit_node) = self.editable_focus() {
            // Contenteditable, input or textarea: select text in the field.
            let text = self.field_edit(edit_node).text;
            let is_input = self.state.borrow().doc.tag_name(edit_node) == "input";
            let caret = self.caret_at_point(edit_node, point).unwrap_or_else(|| text.chars().count());
            let prev = self.state.borrow().carets.get(&edit_node).copied().unwrap_or((caret, caret));
            let (c_new, a_new) = if count >= 3 {
                if is_input {
                    (text.chars().count(), 0)
                } else {
                    let (a, b) = field_line_bounds(&text, caret);
                    (b, a)
                }
            } else if count == 2 {
                let (a, b) = field_word_bounds(&text, caret);
                (b, a)
            } else if shift {
                (caret, prev.1)
            } else {
                (caret, caret)
            };
            {
                let mut s = self.state.borrow_mut();
                s.carets.insert(edit_node, (c_new, a_new));
                s.page_sel = None;
            }
            self.drag = Some(DragState::Field { node: edit_node, multiline: !is_input });
            self.invalidate_selection_paint();
            return;
        }
        // Page content: hit test selectable text.
        let Some(map) = self.page_text_map() else {
            let had = self.state.borrow_mut().page_sel.take().is_some();
            self.drag = None;
            if had {
                self.invalidate_selection_paint();
            }
            return;
        };
        let hit = crate::textsel::hit_test(&self.fonts, &map, point, false);
        if let Some(pos) = hit {
            let (anchor, focus) = if count >= 3 {
                crate::textsel::line_range(&map, pos)
            } else if count == 2 {
                crate::textsel::word_range(&map, pos)
            } else if shift {
                match self.state.borrow().page_sel {
                    Some(sel) if sel.sig == map.sig => (sel.anchor, pos),
                    _ => (pos, pos),
                }
            } else {
                (pos, pos)
            };
            {
                let mut s = self.state.borrow_mut();
                // A plain click only places the caret; drag, double and triple
                // clicks create a highlight.
                s.page_sel = if count == 1 && !shift && anchor == focus {
                    None
                } else {
                    Some(crate::textsel::PageSelection { anchor, focus, sig: map.sig })
                };
            }
            self.drag = Some(DragState::Page { keep_x: None });
            self.invalidate_selection_paint();
        } else {
            let had = self.state.borrow_mut().page_sel.take().is_some();
            self.drag = None;
            if had {
                self.invalidate_selection_paint();
            }
        }
    }

    /// Character index nearest to `point` inside a field or contenteditable.
    fn caret_at_point(&self, node: veyra_dom::NodeId, point: Point) -> Option<usize> {
        if let Some((map, m2d, doc_len)) = self.contenteditable_map(node) {
            if map.is_empty() {
                return Some(0);
            }
            let pos = crate::textsel::hit_test(&self.fonts, &map, point, false)
                .or_else(|| crate::textsel::hit_test(&self.fonts, &map, point, true))?;
            return Some(Self::ce_flat_to_doc(&m2d, pos, doc_len));
        }
        fn find(b: &LayoutBox, node: veyra_dom::NodeId) -> Option<&LayoutBox> {
            if b.node == Some(node) && b.form.is_some() {
                return Some(b);
            }
            b.children.iter().find_map(|c| find(c, node))
        }
        let layout = self.layout.as_ref()?;
        let b = find(layout.root.as_ref()?, node)?;
        let form = b.form.as_ref()?;
        let text: Vec<char> = if form.kind == FormControlKind::PasswordInput {
            std::iter::repeat('•').take(form.value.chars().count()).collect()
        } else {
            form.value.chars().collect()
        };
        let spec = veyra_layout::FontSpec::from_style(&b.style);
        let content = b.content;
        let pad = 2.0;
        if form.kind == FormControlKind::Textarea {
            let (asc, desc) = self.fonts.ascent_descent(&spec);
            let line_h = asc + desc;
            let inner_w = (content.w - pad * 2.0).max(1.0);
            let mut lines: Vec<(usize, usize)> = Vec::new();
            let mut start = 0usize;
            let mut w = 0.0f32;
            for (i, ch) in text.iter().enumerate() {
                if *ch == '\n' {
                    lines.push((start, i));
                    start = i + 1;
                    w = 0.0;
                    continue;
                }
                let cw = self.fonts.measure(&ch.to_string(), &spec);
                if w + cw > inner_w && i > start {
                    lines.push((start, i));
                    start = i;
                    w = 0.0;
                }
                w += cw;
            }
            lines.push((start, text.len()));
            let top = content.y + pad;
            let li = ((point.y - top) / line_h.max(1.0)).floor();
            let li = li.clamp(0.0, (lines.len().saturating_sub(1)) as f32) as usize;
            let (s, e) = lines[li];
            let mut best = (s, f32::INFINITY);
            for i in s..=e {
                let prefix: String = text[s..i].iter().collect();
                let x = content.x + pad + veyra_layout::TextMeasure::measure(&*self.fonts, &prefix, &spec);
                let d = (x - point.x).abs();
                if d < best.1 {
                    best = (i, d);
                }
            }
            return Some(best.0);
        }
        // Single-line input: nearest boundary to the click x, honouring the
        // field's horizontal caret scroll the painter applies.
        let rel = point.x - (content.x + pad);
        let caret_now = self
            .state
            .borrow()
            .carets
            .get(&node)
            .map(|(c, _)| (*c).min(text.len()))
            .unwrap_or(text.len());
        let caret_prefix: String = text[..caret_now].iter().collect();
        let inner_w = (content.w - pad * 2.0).max(1.0);
        let scroll_x = (veyra_layout::TextMeasure::measure(&*self.fonts, &caret_prefix, &spec) - inner_w + 2.0).max(0.0);
        let rel = rel + scroll_x;
        let mut best = (text.len(), f32::INFINITY);
        for i in 0..=text.len() {
            let prefix: String = text[..i].iter().collect();
            let w = veyra_layout::TextMeasure::measure(&*self.fonts, &prefix, &spec);
            let d = (w - rel).abs();
            if d < best.1 {
                best = (i, d);
            }
        }
        Some(best.0)
    }

    /// The deepest element under a viewport point, or `None` over the page
    /// background. Used to drive `:hover` for image comparisons.
    pub fn node_at(&mut self, x: f32, y: f32) -> Option<veyra_dom::NodeId> {
        self.ensure_layout();
        let scroll = self.state.borrow().scroll;
        let point = Point::new(x + scroll.x, y + scroll.y);
        self.layout.as_ref().and_then(|l| l.hit_test(point))
    }

    /// Pins the `:hover` and `:focus` pseudo-class state for the next paint.
    ///
    /// The window shell does not track a pointer for styles yet, so nothing
    /// sets these on a normal load; `veyra shot --hover` and `--focus` use this
    /// to compare a page in a live state against a reference render.
    pub fn set_style_state(
        &mut self,
        hover: Option<veyra_dom::NodeId>,
        focus: Option<veyra_dom::NodeId>,
    ) {
        {
            let mut s = self.state.borrow_mut();
            s.styles.hover = hover;
            s.styles.focus = focus;
            s.dirty = true;
            s.full_restyle = true;
            s.layout_full = true;
            s.geom_epoch += 1;
            s.mutation_seq = s.mutation_seq.wrapping_add(1);
        }
        self.ensure_layout();
    }

    pub fn handle_mouse(&mut self, event: &str, x: f32, y: f32) {
        self.ensure_layout();
        let scroll = self.state.borrow().scroll;
        let point = Point::new(x + scroll.x, y + scroll.y);
        let hit = self.layout.as_ref().and_then(|l| l.hit_test(point)).unwrap_or_else(|| self.state.borrow().doc.root);
        if let Err(e) = dispatch_event(&mut self.js, &self.state, hit, event) {
            self.errors.push(format!("{event}: {e}"));
        }
        self.pump();
    }

    /// Legacy entry point: a key with only the Ctrl modifier known.
    pub fn handle_key(&mut self, key: &str, ctrl: bool) {
        let input = KeyInput { key: key.to_string(), ctrl, ..KeyInput::default() };
        if key.chars().count() == 1 && !ctrl {
            self.handle_text_input(key);
        } else {
            self.handle_key_input(&input);
        }
    }

    /// A non-character key (or a Ctrl/Alt shortcut) pressed in the page:
    /// `keydown`, the browser's default action unless the page cancelled it
    /// (editing the focused field, Tab focus, page scrolling), then `keyup`.
    /// Returns text for the clipboard after Ctrl+C / Ctrl+X in a field.
    pub fn handle_key_input(&mut self, k: &KeyInput) -> Option<String> {
        let focused = self.state.borrow().focused;
        let target = self.key_target();
        let prevented = self.dispatch_key("keydown", k, target);
        let mut copied = None;
        if !prevented {
            copied = self.key_default_action(k, focused);
        }
        self.dispatch_key("keyup", k, target);
        self.pump();
        copied
    }

    /// Characters the user typed (already resolved by the keyboard layout):
    /// each one is a `keydown` and `keypress` the page may cancel, then an
    /// insertion into the focused field with an `input` event, then `keyup`.
    pub fn handle_text_input(&mut self, text: &str) {
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            let k = KeyInput { key: ch.to_string(), code: key_code_for(ch), ..KeyInput::default() };
            let target = self.key_target();
            let mut prevented = self.dispatch_key("keydown", &k, target);
            if !prevented {
                prevented = self.dispatch_key("keypress", &k, target);
            }
            if !prevented {
                if let Some(node) = self.editable_focus() {
                    let mut edit = self.field_edit(node);
                    edit.insert(&ch.to_string());
                    self.commit_field(node, &edit, true, "insertText", Some(&ch.to_string()));
                } else if ch == ' ' {
                    // Space scrolls the page when nothing editable has focus.
                    let page = (self.viewport.h * 0.875).max(40.0);
                    self.scroll_by(0.0, page);
                }
            }
            self.dispatch_key("keyup", &k, target);
        }
        self.pump();
    }

    /// Pastes `text` into the focused field (after a `paste` event the page
    /// may cancel).
    pub fn paste_text(&mut self, text: &str) {
        let Some(node) = self.editable_focus() else { return };
        if self.dispatch_simple(node, "paste") {
            return;
        }
        let single_line = self.state.borrow().doc.tag_name(node) == "input";
        let text = if single_line { text.replace(['\r', '\n'], " ") } else { text.replace("\r\n", "\n") };
        let mut edit = self.field_edit(node);
        edit.insert(&text);
        self.commit_field(node, &edit, true, "insertFromPaste", Some(&text));
        self.pump();
    }

    /// The focused field's caret and selection, for painting.
    pub fn focused_caret(&self) -> Option<(veyra_dom::NodeId, usize, usize)> {
        let node = self.editable_focus()?;
        let edit = self.field_edit(node);
        Some((node, edit.caret, edit.anchor))
    }

    fn key_target(&self) -> veyra_dom::NodeId {
        let s = self.state.borrow();
        s.focused.unwrap_or_else(|| s.doc.body().unwrap_or(s.doc.root))
    }

    fn dispatch_key(&mut self, ty: &str, k: &KeyInput, target: veyra_dom::NodeId) -> bool {
        if ty == "keydown" {
            self.state.borrow_mut().media.autoplay_allowed = true;
        }
        let ev = self.js.object();
        if let Some(o) = ev.as_object() {
            use veyra_js::value::define;
            define(o, "type", Value::string(ty));
            define(o, "key", Value::string(k.key.clone()));
            define(o, "code", Value::string(k.code.clone()));
            define(o, "ctrlKey", Value::Bool(k.ctrl));
            define(o, "shiftKey", Value::Bool(k.shift));
            define(o, "altKey", Value::Bool(k.alt));
            define(o, "metaKey", Value::Bool(false));
            define(o, "repeat", Value::Bool(k.repeat));
            define(o, "bubbles", Value::Bool(true));
            define(o, "cancelable", Value::Bool(true));
            define(o, "composed", Value::Bool(true));
            define(o, "isTrusted", Value::Bool(true));
        }
        match crate::event_api::dispatch_event_object(&mut self.js, &self.state, target, ty, Some(ev)) {
            Ok(prevented) => prevented,
            Err(e) => {
                self.errors.push(format!("{ty}: {e}"));
                false
            }
        }
    }

    fn dispatch_simple(&mut self, target: veyra_dom::NodeId, ty: &str) -> bool {
        match dispatch_event(&mut self.js, &self.state, target, ty) {
            Ok(prevented) => prevented,
            Err(e) => {
                self.errors.push(format!("{ty}: {e}"));
                false
            }
        }
    }

    /// The focused element when it is a text field the user can type into:
    /// an input, a textarea, or a contenteditable element.
    pub fn editable_focus(&self) -> Option<veyra_dom::NodeId> {
        let (node, editable, blocked, plain) = {
            let s = self.state.borrow();
            let node = s.focused?;
            let tag = s.doc.tag_name(node);
            let editable = match tag {
                "textarea" => true,
                "input" => matches!(
                    s.doc.attr(node, "type").unwrap_or("text").to_ascii_lowercase().as_str(),
                    "text" | "search" | "email" | "url" | "tel" | "password" | "number" | ""
                ),
                _ => false,
            };
            let blocked = s.doc.attr(node, "disabled").is_some() || s.doc.attr(node, "readonly").is_some();
            let plain = matches!(tag, "input" | "textarea" | "select" | "button" | "option");
            (node, editable, blocked, plain)
        };
        if editable {
            return if blocked { None } else { Some(node) };
        }
        if plain {
            return None;
        }
        self.contenteditable_root(node)
    }

    fn field_edit(&self, node: veyra_dom::NodeId) -> veyra_common::TextEdit {
        let s = self.state.borrow();
        let is_ce = s.doc.tag_name(node) != "input" && s.doc.tag_name(node) != "textarea";
        let text = s.form_values.get(&node).cloned().unwrap_or_else(|| {
            if s.doc.tag_name(node) == "textarea" || is_ce {
                s.doc.text_content(node)
            } else {
                s.doc.attr(node, "value").unwrap_or("").to_string()
            }
        });
        let mut edit = veyra_common::TextEdit::new(&text);
        if let Some((caret, anchor)) = s.carets.get(&node) {
            let n = edit.len();
            edit.caret = (*caret).min(n);
            edit.anchor = (*anchor).min(n);
        }
        edit
    }

    /// Stores a field's new text and caret; when the text changed, updates the
    /// DOM, restyles the field and fires `input` (with `inputType`/`data`).
    fn commit_field(
        &mut self,
        node: veyra_dom::NodeId,
        edit: &veyra_common::TextEdit,
        changed: bool,
        input_type: &str,
        data: Option<&str>,
    ) {
        {
            let mut s = self.state.borrow_mut();
            s.carets.insert(node, (edit.caret, edit.anchor));
            if changed {
                let was_empty = s
                    .form_values
                    .get(&node)
                    .map(|v| v.is_empty())
                    .unwrap_or_else(|| s.doc.attr(node, "value").map(|v| v.is_empty()).unwrap_or(true));
                s.form_values.insert(node, edit.text.clone());
                let content_editable = s.doc.tag_name(node) != "input" && s.doc.tag_name(node) != "textarea";
                if s.doc.tag_name(node) == "textarea" || content_editable {
                    s.doc.set_text_content(node, &edit.text);
                    // Contenteditable text is regular page text, so a change
                    // must re-lay it out to paint and hit-test the new glyphs.
                    s.mark_node_dirty(node);
                } else {
                    s.doc.set_attr(node, "value", &edit.text);
                }
                // A value change paints inside the field's own box; only a
                // flip between empty and filled can restyle it
                // (`:placeholder-shown`). Relaying out the page per keystroke
                // made typing lag on long pages.
                if s.doc.tag_name(node) == "input" && was_empty != edit.text.is_empty() {
                    s.mark_node_dirty(node);
                }
            }
        }
        if changed {
            if let Some(layout) = self.layout.as_mut() {
                if let Some(root) = layout.root.as_mut() {
                    set_form_value(root, node, &edit.text);
                }
            }
            self.paint_cache = None;
            self.band_cache.borrow_mut().clear();
            self.layout_generation += 1;
        }
        if changed {
            let ev = self.js.object();
            if let Some(o) = ev.as_object() {
                use veyra_js::value::define;
                define(o, "type", Value::string("input"));
                define(o, "inputType", Value::string(input_type));
                define(o, "data", data.map(Value::string).unwrap_or(Value::Null));
                define(o, "bubbles", Value::Bool(true));
                define(o, "cancelable", Value::Bool(false));
                define(o, "composed", Value::Bool(true));
            }
            if let Err(e) = crate::event_api::dispatch_event_object(&mut self.js, &self.state, node, "input", Some(ev)) {
                self.errors.push(format!("input: {e}"));
            }
        }
    }

    fn key_default_action(&mut self, k: &KeyInput, focused: Option<veyra_dom::NodeId>) -> Option<String> {
        use veyra_common::EditCommand as C;
        if k.key == "Tab" {
            self.move_focus(!k.shift);
            return None;
        }
        if let Some(node) = self.editable_focus() {
            let mut edit = self.field_edit(node);
            let (sel, word) = (k.shift, k.ctrl);
            let cmd = match k.key.as_str() {
                "Backspace" => Some(C::Backspace { word }),
                "Delete" => Some(C::Delete { word }),
                "ArrowLeft" => Some(C::Left { select: sel, word }),
                "ArrowRight" => Some(C::Right { select: sel, word }),
                "Home" | "ArrowUp" if k.key == "Home" || self.state.borrow().doc.tag_name(node) == "input" => Some(C::Home { select: sel }),
                "End" | "ArrowDown" if k.key == "End" || self.state.borrow().doc.tag_name(node) == "input" => Some(C::End { select: sel }),
                "a" | "A" if k.ctrl => Some(C::SelectAll),
                _ => None,
            };
            if let Some(cmd) = cmd {
                let changed = edit.apply(cmd);
                let kind = if matches!(cmd, C::Backspace { .. }) { "deleteContentBackward" } else { "deleteContentForward" };
                self.commit_field(node, &edit, changed, kind, None);
                return None;
            }
            if k.ctrl && matches!(k.key.as_str(), "c" | "C" | "x" | "X") {
                let text = edit.selected_text();
                let is_password = self.state.borrow().doc.attr(node, "type").map(|t| t.eq_ignore_ascii_case("password")).unwrap_or(false);
                if text.is_empty() || is_password {
                    return None;
                }
                if matches!(k.key.as_str(), "x" | "X") && !self.dispatch_simple(node, "cut") {
                    let changed = edit.apply(C::Delete { word: false });
                    self.commit_field(node, &edit, changed, "deleteByCut", None);
                } else if !self.dispatch_simple(node, "copy") {
                    // copied below
                }
                return Some(text);
            }
            if k.key == "Enter" {
                let is_textarea = {
                    let s = self.state.borrow();
                    s.doc.tag_name(node) == "textarea" || (s.doc.tag_name(node) != "input" && self.contenteditable_root(node) == Some(node))
                };
                if is_textarea {
                    edit.insert("\n");
                    self.commit_field(node, &edit, true, "insertLineBreak", None);
                } else {
                    // Implicit submission: Enter in a text field submits its form.
                    let form = {
                        let s = self.state.borrow();
                        let mut cur = s.doc.parent(node);
                        let mut found = None;
                        while let Some(n) = cur {
                            if s.doc.tag_name(n) == "form" {
                                found = Some(n);
                                break;
                            }
                            cur = s.doc.parent(n);
                        }
                        found
                    };
                    if let Some(form) = form {
                        let _ = self.dispatch_simple(node, "change");
                        if let Err(e) = crate::event_api::submit_form_default(&mut self.js, &self.state, form, None) {
                            self.errors.push(format!("submit: {e}"));
                        }
                    }
                }
                return None;
            }
            return None;
        }
        // Page text selection keys when no field has focus.
        if k.key == "Escape" {
            if self.state.borrow().page_sel.is_some() {
                self.clear_selection();
            }
            return None;
        }
        if k.ctrl && matches!(k.key.as_str(), "a" | "A") {
            self.select_all();
            return None;
        }
        if k.ctrl && matches!(k.key.as_str(), "c" | "C" | "x" | "X") {
            let text = self.selected_text();
            if !text.is_empty() {
                return Some(text);
            }
            return None;
        }
        if k.shift
            && matches!(
                k.key.as_str(),
                "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp" | "PageDown"
            )
        {
            self.extend_page_selection(k);
            return None;
        }
        // Keyboard scrolling when no field has focus.
        let _ = focused;
        let page = (self.viewport.h * 0.875).max(40.0);
        match k.key.as_str() {
            "ArrowDown" => self.scroll_by(0.0, 40.0),
            "ArrowUp" => self.scroll_by(0.0, -40.0),
            "ArrowRight" => self.scroll_by(40.0, 0.0),
            "ArrowLeft" => self.scroll_by(-40.0, 0.0),
            "PageDown" => self.scroll_by(0.0, page),
            "PageUp" => self.scroll_by(0.0, -page),
            " " => self.scroll_by(0.0, if k.shift { -page } else { page }),
            "Home" => self.set_scroll(Point::new(self.scroll().x, 0.0)),
            "End" => {
                let max = self.max_scroll();
                self.set_scroll(Point::new(self.scroll().x, max.y));
            }
            _ => {}
        }
        None
    }

    /// Shift+arrow / Home / End / PageUp / PageDown on page text: moves the
    /// selection focus and scrolls for the paging keys.
    fn extend_page_selection(&mut self, k: &KeyInput) {
        self.ensure_layout();
        let Some(map) = self.page_text_map() else { return };
        if map.is_empty() {
            return;
        }
        let page = (self.viewport.h * 0.875).max(40.0);
        let (sel, new_focus, scroll_dy) = {
            let s = self.state.borrow();
            let mut sel = match s.page_sel {
                Some(sel) if sel.sig == map.sig => sel,
                _ => crate::textsel::PageSelection { anchor: 0, focus: 0, sig: map.sig },
            };
            let pos = sel.focus.min(map.len());
            let (new_focus, dy) = match k.key.as_str() {
                "ArrowLeft" => (
                    if k.ctrl {
                        crate::textsel::move_word(&map, pos, -1)
                    } else {
                        crate::textsel::move_horizontal(&map, pos, -1)
                    },
                    None,
                ),
                "ArrowRight" => (
                    if k.ctrl {
                        crate::textsel::move_word(&map, pos, 1)
                    } else {
                        crate::textsel::move_horizontal(&map, pos, 1)
                    },
                    None,
                ),
                "ArrowUp" => (crate::textsel::move_line(&map, pos, -1, None).map(|(p, _)| p).unwrap_or(pos), None),
                "ArrowDown" => (crate::textsel::move_line(&map, pos, 1, None).map(|(p, _)| p).unwrap_or(pos), None),
                "Home" => (
                    if k.ctrl {
                        0
                    } else {
                        crate::textsel::line_bounds(&map, pos).0
                    },
                    None,
                ),
                "End" => (
                    if k.ctrl {
                        map.len()
                    } else {
                        crate::textsel::line_bounds(&map, pos).1
                    },
                    None,
                ),
                "PageDown" | "PageUp" => {
                    let dir = if k.key == "PageDown" { 1.0f32 } else { -1.0f32 };
                    let (x, y, _) = crate::textsel::pos_geometry(&map, pos).unwrap_or((0.0, 0.0, 16.0));
                    let target_y = y + dir * page;
                    let target = crate::textsel::hit_test(&self.fonts, &map, Point::new(x, target_y), true)
                        .unwrap_or(pos);
                    (target, Some(dir * page))
                }
                _ => (pos, None),
            };
            sel.focus = new_focus.min(map.len());
            (sel, new_focus, dy)
        };
        let _ = new_focus;
        if let Some(dy) = scroll_dy {
            self.scroll_by(0.0, dy);
        }
        self.state.borrow_mut().page_sel = Some(sel);
        self.invalidate_selection_paint();
    }

    /// Moves focus to the next (or previous) focusable element in tree
    /// order, firing `blur`/`focus`, with the caret at the end of a field.
    fn move_focus(&mut self, forward: bool) {
        let (list, current) = {
            let s = self.state.borrow();
            let list: Vec<veyra_dom::NodeId> = s
                .doc
                .elements_in_document_order()
                .into_iter()
                .filter(|n| {
                    let tag = s.doc.tag_name(*n);
                    if s.doc.attr(*n, "disabled").is_some() {
                        return false;
                    }
                    if let Some(t) = s.doc.attr(*n, "tabindex") {
                        return t.trim().parse::<i32>().map(|v| v >= 0).unwrap_or(false);
                    }
                    match tag {
                        "a" => s.doc.attr(*n, "href").is_some(),
                        "input" => !s.doc.attr(*n, "type").map(|t| t.eq_ignore_ascii_case("hidden")).unwrap_or(false),
                        "button" | "select" | "textarea" => true,
                        _ => false,
                    }
                })
                .filter(|n| s.layout_boxes().get(n).map(|r| r.w > 0.0 || r.h > 0.0).unwrap_or(false))
                .collect();
            (list, s.focused)
        };
        if list.is_empty() {
            return;
        }
        let pos = current.and_then(|c| list.iter().position(|n| *n == c));
        let next = match (pos, forward) {
            (Some(i), true) => list[(i + 1) % list.len()],
            (Some(i), false) => list[(i + list.len() - 1) % list.len()],
            (None, true) => list[0],
            (None, false) => list[list.len() - 1],
        };
        if let Some(old) = current {
            let _ = self.dispatch_simple(old, "blur");
            let _ = self.dispatch_simple(old, "focusout");
        }
        self.state.borrow_mut().focused = Some(next);
        self.state.borrow_mut().dirty = true;
        let _ = self.dispatch_simple(next, "focus");
        let _ = self.dispatch_simple(next, "focusin");
        // Bring it into view.
        let rect = self.state.borrow().layout_boxes().get(&next).copied();
        if let Some(r) = rect {
            let sc = self.scroll();
            if r.y < sc.y || r.bottom() > sc.y + self.viewport.h {
                self.set_scroll(Point::new(sc.x, (r.y - self.viewport.h / 3.0).max(0.0)));
            }
        }
    }

    pub fn take_navigation(&mut self) -> Option<Url> {
        self.state.borrow_mut().navigation.take()
    }

    /// The URL a `target="_blank"` click asked to open in a new window, if any.
    /// The document itself did not move.
    pub fn take_new_window(&mut self) -> Option<Url> {
        self.state.borrow_mut().new_window.take()
    }

    pub fn reload_requested(&mut self) -> bool {
        let r = self.state.borrow().reload;
        if r {
            self.state.borrow_mut().reload = false;
        }
        r
    }

    /// Evaluate one content script in a fresh isolated world. The world gets
    /// its own `Interp`, global object and `window`, but binds the same DOM
    /// state as the page; no page JS value is reachable from it and its values
    /// are not reachable from the page.
    /// True when a resource belongs to the page's own package or disk rather
    /// than the network: `file:`, `data:`, and installed `chrome-extension:`.
    fn is_local_url(&self, url: &Url) -> bool {
        matches!(url.scheme.as_str(), "file" | "data")
            || (url.scheme == "chrome-extension"
                && self.extension_resource(url).is_some())
    }

    fn local_bytes(&self, url: &Url) -> Option<Vec<u8>> {
        if url.scheme == "chrome-extension" {
            return std::fs::read(self.extension_resource(url)?).ok();
        }
        local_resource(url)
    }

    /// The package file a page at this host's URL may read, if any.
    fn extension_resource(&self, url: &Url) -> Option<PathBuf> {
        extension_readable(
            &self.extension_packages,
            &self.extension_war,
            &self.url,
            url,
        )
    }

    /// Run the content scripts whose `run_at` point is `phase`. `document_end`
    /// runs right after `DOMContentLoaded`; `document_idle` after `load`.
    pub fn run_deferred_content_scripts(&mut self, phase: &str) {
        let Some(host) = self.extension_host.clone() else { return };
        let url = self.url.to_string();
        let all = std::mem::take(&mut self.deferred_content);
        let (ready, rest): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|script| script.3 == phase);
        self.deferred_content = rest;
        for (id, name, source, _) in ready {
            if let Err(e) = self.run_extension_script(&source, &name, host.clone(), &id, &url) {
                host.borrow_mut().errors.push(format!("content {name}: {e}"));
            }
        }
    }

    pub fn run_extension_script(
        &mut self,
        source: &str,
        name: &str,
        host: Rc<RefCell<crate::extensions::ExtensionHost>>,
        extension_id: &str,
        page_url: &str,
    ) -> Result<(), String> {
        let storage = host
            .borrow()
            .instance(extension_id)
            .map(|i| i.storage_handle())
            .ok_or_else(|| format!("extension {extension_id} is not loaded"))?;
        let mut js = Interp::new(Box::new(veyra_js::NullHost::default()));
        js.extension_csp = true;
        {
            let _registry = js.enter_registry();
            bindings::install(&mut js, self.state.clone());
        }
        let listeners = Rc::new(RefCell::new(crate::extensions::WorldListeners::default()));
        crate::extensions::install_api(
            &mut js,
            host,
            extension_id,
            page_url,
            false,
            listeners.clone(),
            storage,
        );
        js.note_source(name, source);
        js.current_source = Some(name.to_string());
        let result = js.eval_script(source);
        js.current_source = None;
        match result {
            Ok(_) => {
                let _ = js.run_microtasks();
                if !js.output.is_empty() {
                    let mut logs = self.console.borrow_mut();
                    for line in js.output.drain(..) {
                        if logs.len() < 2000 {
                            logs.push(format!("[{name}] {line}"));
                        }
                    }
                }
                self.extension_worlds.push(ExtensionWorld { name: name.to_string(), js, listeners });
                Ok(())
            }
            Err(e) => {
                let message = format!("{name}: {e}");
                self.extension_errors.push(message.clone());
                Err(message)
            }
        }
    }

    /// Run a `chrome.scripting` injection in a fresh isolated world and return
    /// the script's completion value as JSON. The world stays attached to the
    /// page so its timers and listeners keep working, like a content script.
    pub fn execute_extension_script(
        &mut self,
        source: &str,
        name: &str,
        host: Rc<RefCell<crate::extensions::ExtensionHost>>,
        extension_id: &str,
        page_url: &str,
    ) -> Result<Option<String>, String> {
        let storage = host
            .borrow()
            .instance(extension_id)
            .map(|i| i.storage_handle())
            .ok_or_else(|| format!("extension {extension_id} is not loaded"))?;
        let mut js = Interp::new(Box::new(veyra_js::NullHost::default()));
        js.extension_csp = true;
        {
            let _registry = js.enter_registry();
            bindings::install(&mut js, self.state.clone());
        }
        let listeners = Rc::new(RefCell::new(crate::extensions::WorldListeners::default()));
        crate::extensions::install_api(
            &mut js,
            host,
            extension_id,
            page_url,
            false,
            listeners.clone(),
            storage,
        );
        js.note_source(name, source);
        js.current_source = Some(name.to_string());
        let result = js.eval_script(source);
        js.current_source = None;
        match result {
            Ok(value) => {
                let _ = js.run_microtasks();
                let json = js.json_stringify(&value).ok();
                self.extension_worlds.push(ExtensionWorld {
                    name: name.to_string(),
                    js,
                    listeners,
                });
                Ok(json)
            }
            Err(e) => Err(format!("{name}: {e}")),
        }
    }

    pub fn run_js(&mut self, source: &str) -> Result<String, String> {
        match self.js.eval_script(source) {
            Ok(v) => {
                let text = self.js.to_string(&v).unwrap_or_default();
                self.pump();
                Ok(text)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn pump(&mut self) {
        self.pump_within(None);
    }

    /// Caps how long a single pump may spend. A windowed browser sets this so
    /// timers, observers and late stylesheets share the frame instead of
    /// taking it over; the CLI leaves it unset for reproducible timing.
    pub fn set_frame_budget(&mut self, budget: Option<Duration>) {
        self.frame_budget = budget;
    }

    /// Caps how long one script turn in a windowed page may run. This is a
    /// separate knob from `set_frame_budget`: `perf_page` sets a frame budget
    /// after settling to fetch lazy images like the window does, and must not
    /// inherit the window's JS turn cap (which aborted legitimate multi-second
    /// Polymer hydration timers as "script exceeded its time limit").
    pub fn set_js_turn_limit_ms(&mut self, ms: u64) {
        self.js.set_turn_limit_ms(ms);
    }

    /// Pumps timers, observers and late stylesheets, giving up after `budget`.
    /// The shell pumps once per frame with a small budget, so a page whose
    /// timer loop never settles cannot hold the window.
    pub fn pump_for(&mut self, budget: Duration) {
        self.pump_within(Some(budget));
    }

    /// One media turn: sync media elements with the DOM, fetch sources on
    /// worker threads, poll decoders, resolve play() promises and dispatch
    /// media and MediaSource events.
    fn media_pump(&mut self) {
        {
            let mut s = self.state.borrow_mut();
            let DomState { media, doc, base, mutation_seq, .. } = &mut *s;
            media.sync_from_doc(doc, base, *mutation_seq);
        }
        let requests = self.state.borrow_mut().media.take_fetch_requests();
        for req in requests {
            let client = self.client.clone();
            let tx = self.state.borrow().media.fetch_sender();
            let _ = std::thread::Builder::new().name("veyra-media-fetch".into()).spawn(move || {
                let result = match client.fetch(Request::get(req.url.clone()).kind(ResourceType::Other)) {
                    Ok(resp) if resp.status < 400 => Ok(resp.body),
                    Ok(resp) => Err(format!("HTTP {}", resp.status)),
                    Err(e) => Err(e.to_string()),
                };
                let _ = tx.send(crate::media_api::FetchResult {
                    node: req.node,
                    generation: req.generation,
                    url: req.url,
                    result,
                });
            });
        }
        self.state.borrow_mut().media.poll();
        let (ok, bad) = self.state.borrow_mut().media.take_settled_plays();
        for p in ok {
            self.js.resolve_promise(&p, Value::Undefined);
        }
        for (p, (_code, msg)) in bad {
            let e = self.js.make_error("NotSupportedError", &msg);
            if let Some(o) = e.as_object() {
                define(o, "name", Value::string("NotSupportedError"));
            }
            self.js.reject_promise(&p, e);
        }
        let events = self.state.borrow_mut().media.take_element_events();
        for (node, kind) in events {
            if let Err(e) = fire_event(&mut self.js, &self.state, node, &kind, false) {
                self.errors.push(format!("media {kind}: {e}"));
            }
        }
        let mse_events = self.state.borrow_mut().media.take_mse_events();
        if !mse_events.is_empty() {
            if let Some(hook) = self.js.get_global("__veyraMsePump") {
                if hook.is_callable() {
                    let arr = self.js.array_from(mse_events.into_iter().map(Value::string).collect());
                    if let Err(e) = self.js.call_value(&hook, Value::Undefined, vec![arr]) {
                        self.errors.push(format!("mse pump: {e}"));
                    }
                }
            }
        }
        let _ = self.js.run_microtasks();
    }

    /// Copies decoded video frames into `canvas_images` so the painter draws
    /// the current frame at the element's content box. Returns true when the
    /// pixels changed.
    fn media_refresh(&mut self) -> bool {
        let mut s = self.state.borrow_mut();
        let DomState { media, canvas_images, .. } = &mut *s;
        media.update_frames(canvas_images)
    }

    fn pump_websocket_events(&mut self) -> bool {
        if !self.js.host.ws_has_pending() {
            return false;
        }
        if !self.ws_pump.is_callable() {
            return false;
        }
        let f = self.ws_pump.clone();
        match self.js.call_value(&f, Value::Undefined, Vec::new()) {
            Ok(v) => v.as_f64().map(|n| n > 0.0).unwrap_or(false),
            Err(e) => {
                self.errors.push(format!("websocket: {e}"));
                false
            }
        }
    }

    fn pump_eventsource_events(&mut self) -> bool {
        if !self.js.host.es_has_pending() {
            return false;
        }
        if !self.es_pump.is_callable() {
            return false;
        }
        let f = self.es_pump.clone();
        match self.js.call_value(&f, Value::Undefined, Vec::new()) {
            Ok(v) => v.as_f64().map(|n| n > 0.0).unwrap_or(false),
            Err(e) => {
                self.errors.push(format!("eventsource: {e}"));
                false
            }
        }
    }

    fn pump_within(&mut self, budget: Option<Duration>) {
        let pt0 = Instant::now();
        self.drain_image_fetches();
        let pt_drain = pt0.elapsed();
        let deadline = budget.map(|b| Instant::now() + b);
        let expired = |d: Option<Instant>| d.map(|d| Instant::now() >= d).unwrap_or(false);
        let ws_initial = self.pump_websocket_events();
        let es_initial = self.pump_eventsource_events();
        let worker_initial = crate::worker::deliver_events(&mut self.js, &self.state);
        if ws_initial || es_initial || worker_initial {
            self.drain_script_errors();
        }
        // Errors raised from promises, timers and observers used to vanish
        // here, which hid real bootstrap failures behind a silent page.
        if let Err(e) = self.js.run_microtasks() {
            self.errors.push(format!("uncaught: {e} [stack: {}]", e.stack.join("; ")));
        }
        self.poll_module_runs();
        let now = self.started.elapsed().as_secs_f64() * 1000.0;
        // Content-script worlds have their own timer queues. They were only
        // evaluated once in the first slice; long-lived ports and ordinary
        // setTimeout in a content script need their turns too.
        for world in &mut self.extension_worlds {
            let _ = world.js.run_due_timers(now);
            if let Err(e) = world.js.run_microtasks() {
                self.extension_errors.push(format!("content timer: {e}"));
            }
        }
        let turn_started = Instant::now();
        for round in 0..4 {
            // Always give due timers one pass: the initial microtask drain
            // above is not bounded by the slice deadline, so checking it here
            // first skipped every timer on a page whose promise work alone
            // exceeded the budget.
            if round > 0 && expired(deadline) {
                break;
            }
            let ws_ran = self.pump_websocket_events();
            let es_ran = self.pump_eventsource_events();
            let worker_ran = crate::worker::deliver_events(&mut self.js, &self.state);
            self.flush_pending_imports();
            let scripts_ran = self.run_pending_scripts();
            let ran = match self.js.run_due_timers_within(now, deadline) {
                Ok(n) => n,
                Err(e) => {
                    self.errors.push(format!("uncaught timer: {e} [stack: {}]", e.stack.join("; ")));
                    let filename = self.url.to_string();
                    report_exception(&mut self.js, &self.state, &e, &filename);
                    0
                }
            };
            if let Err(e) = self.js.run_microtasks() {
                self.errors.push(format!("uncaught: {e} [stack: {}]", e.stack.join("; ")));
            }
            self.poll_module_runs();
            // Template stamping can attach a shadow tree after its host was
            // already connected; settle any custom elements that appeared in
            // a tree without a connected insertion path. Both calls walk the
            // whole document, and pages with one defined custom element paid
            // that walk on every pump turn (about 1,000 ms over testsite's 4 s
            // settle). DOM insertions already call connect_subtree themselves,
            // so the walk only runs after a rendering mutation, a queued
            // attribute callback, or a new element definition.
            let (seq, pending_attrs, defined) = {
                let s = self.state.borrow();
                (s.mutation_seq, !s.attribute_changes.is_empty(), s.lifecycle_dirty)
            };
            if seq != self.lifecycle_scan || pending_attrs || defined {
                self.lifecycle_scan = seq;
                self.state.borrow_mut().lifecycle_dirty = false;
                let root = self.state.borrow().doc.root;
                crate::bindings::connect_subtree(&mut self.js, &self.state, root);
                crate::bindings::run_custom_element_lifecycle(&mut self.js, &self.state);
            }
            let mutated = self.flush_observers();
            if ran == 0 && !mutated && !scripts_ran && !ws_ran && !es_ran && !worker_ran {
                break;
            }
        }
        self.timings.evloop_ms += turn_started.elapsed().as_millis() as u64;
        let pt_js = pt0.elapsed();
        // Stylesheet links inserted during the JS turn: fetch them and let the
        // new rules reach the next layout pass.
        // `note_mutation` records whether a `<link>` appeared, went away or
        // changed, so the frame no longer walks every element to recount them.
        let links_dirty = {
            let mut s = self.state.borrow_mut();
            std::mem::take(&mut s.css_links_dirty)
        };
        if links_dirty {
            self.collect_stylesheets();
        }
        let pt_links = pt0.elapsed();
        // Images created or src-swapped by script (lazy loaders use
        // IntersectionObserver) are fetched after the JS turn settles.
        let images_dirty = self.state.borrow().images_dirty;
        if images_dirty {
            self.state.borrow_mut().images_dirty = false;
            self.load_images();
        }
        if images_dirty || self.state.borrow().images_settled != self.image_events_seen {
            self.fire_image_events();
        }
        let pt_images = pt0.elapsed();
        // The document scrolled since the last turn (the user, or script's
        // `scrollTo`): one `scroll` event, which bubbles to the window.
        let scroll = self.state.borrow().scroll;
        if scroll != self.last_scroll_event && !self.loading {
            self.last_scroll_event = scroll;
            let root = self.state.borrow().doc.root;
            if let Err(e) = fire_event(&mut self.js, &self.state, root, "scroll", true) {
                self.errors.push(format!("scroll: {e}"));
            }
        }
        let pt_scroll = pt0.elapsed();
        // Media: load new sources, advance clocks, decode results, events.
        self.media_pump();
        // CSS transitions advance in the frame loop and flow through the same
        // dirty restyle, layout damage and paint path as script changes.
        let (_, transition_events) = {
            let mut s = self.state.borrow_mut();
            s.tick_transitions()
        };
        if !transition_events.is_empty() {
            for ev in transition_events {
                let event = self.js.object();
                if let Some(o) = event.as_object() {
                    define(o, "propertyName", Value::string(ev.property.clone()));
                    define(o, "elapsedTime", Value::Number(ev.elapsed_ms / 1000.0));
                    define(o, "pseudoElement", Value::string(""));
                }
                if self.loading {
                    continue;
                }
                if let Err(e) = dispatch_event_object(
                    &mut self.js,
                    &self.state,
                    ev.node,
                    ev.kind.name(),
                    Some(event),
                ) {
                    self.errors.push(format!("{}: {e}", ev.kind.name()));
                }
            }
        }
        // CSS `@keyframes` animations run on the same clock as transitions.
        let (_, animation_events) = {
            let mut s = self.state.borrow_mut();
            s.tick_animations()
        };
        if !animation_events.is_empty() {
            for ev in animation_events {
                let event = self.js.object();
                if let Some(o) = event.as_object() {
                    define(o, "animationName", Value::string(ev.name.clone()));
                    define(o, "elapsedTime", Value::Number(ev.elapsed_ms / 1000.0));
                    define(o, "pseudoElement", Value::string(""));
                }
                if self.loading {
                    continue;
                }
                if let Err(e) = dispatch_event_object(
                    &mut self.js,
                    &self.state,
                    ev.node,
                    ev.kind.name(),
                    Some(event),
                ) {
                    self.errors.push(format!("{}: {e}", ev.kind.name()));
                }
            }
        }
        let waiters = {
            let mut s = self.state.borrow_mut();
            std::mem::take(&mut s.waapi_waiters)
        };
        if !waiters.is_empty() {
            let now = std::time::Instant::now();
            let mut keep = Vec::new();
            for (kind_byte, id, obj, data) in waiters {
                let kind = if kind_byte == 0 {
                    veyra_css::cascade::WaapiKind::Animation
                } else {
                    veyra_css::cascade::WaapiKind::Transition
                };
                let state = {
                    let s = self.state.borrow();
                    s.styles.waapi_info(kind, id, now).map(|i| i.play_state)
                };
                match state {
                    Some("finished") => self.js.resolve_promise(&data, obj),
                    Some("idle") | None => {
                        let err = self.js.make_error("Error", "The animation was cancelled");
                        let _ = self.js.set_member(err.clone(), "name", Value::string("AbortError"));
                        self.js.reject_promise(&data, err);
                    }
                    _ => keep.push((kind_byte, id, obj, data)),
                }
            }
            self.state.borrow_mut().waapi_waiters.extend(keep);
        }
        if self.state.borrow().dirty && !self.loading {
            self.refresh();
        }
        // Intersection observers see the layout this turn produced (and the
        // current scroll). Their callbacks usually toggle classes or start
        // image loads; those are picked up on the next turn.
        let observed = !self.loading && {
            let resized = crate::bindings::deliver_resizes(&mut self.js, &self.state);
            crate::bindings::deliver_intersections(&mut self.js, &self.state) || resized
        };
        if observed {
            if let Err(e) = self.js.run_microtasks() {
                self.errors.push(format!("uncaught: {e} [stack: {}]", e.stack.join("; ")));
            }
            let images_dirty = self.state.borrow().images_dirty;
            if images_dirty {
                self.state.borrow_mut().images_dirty = false;
                self.load_images();
            }
        }
        let pt_refresh = pt0.elapsed();
        // Pages that build their UI from script (every app) detach as many
        // nodes as they attach; release the bookkeeping those nodes can no
        // longer be reached through.
        if self.state.borrow().garbage_hint > 0 {
            self.state.borrow_mut().sweep_dead_references();
        }
        // A page whose handler throws on every frame must not grow the error
        // list without bound.
        if self.errors.len() > 200 {
            let keep = self.errors.len() - 200;
            self.errors.drain(..keep);
        }
            if std::env::var_os("VEYRA_DEBUG_PUMP").is_some() && (pt0.elapsed() > Duration::from_millis(20) || std::env::var_os("VEYRA_DEBUG_PUMP_ALL").is_some()) {
            eprintln!(
                "PUMP total={:?} drain={:?} js={:?} links={:?} images={:?} scroll_ev={:?} refresh={:?}",
                pt0.elapsed(), pt_drain, pt_js - pt_drain, pt_links - pt_js, pt_images - pt_links,
                pt_scroll - pt_images, pt_refresh - pt_scroll
            );
        }
    }

    fn flush_observers(&mut self) -> bool {
        match crate::event_api::deliver_mutation_records(&mut self.js, &self.state) {
            Ok(ran) => ran,
            Err(e) => {
                self.errors.push(format!("MutationObserver: {e} [{}]", e.stack.join("; ")));
                false
            }
        }
    }

    /// Every `<link rel=stylesheet>` in document order, with its media query
    /// and whether an `onload` handler will activate it (the common
    /// `media="print" onload="this.media='all'"` lazy-loading pattern).
    fn stylesheet_links(&self) -> Vec<(Url, String, bool)> {
        {
            let s = self.state.borrow();
            s.doc
                .elements_in_document_order()
                .into_iter()
                .filter(|n| s.doc.tag_name(*n) == "link")
                .filter_map(|n| {
                    let rel = s.doc.attr(n, "rel")?.to_ascii_lowercase();
                    if !rel.split_whitespace().any(|r| r == "stylesheet") {
                        return None;
                    }
                    let href = s.doc.attr(n, "href")?;
                    Some((
                        s.base.resolve(href),
                        s.doc.attr(n, "media").unwrap_or("").to_string(),
                        s.doc.attr(n, "onload").is_some(),
                    ))
                })
                // A page may ship any number of stylesheet links (GitHub's
                // marketing home sends 37, with the component CSS last). The
                // URL set is already de-duplicated by `css_seen`, so fetch
                // every one instead of silently dropping the tail.
                .collect()
        }
    }

    fn collect_stylesheets(&mut self) {
        let links = self.stylesheet_links();
        for (url, media, activates_on_load) in links {
            if !media.is_empty()
                && !crate::style_api::media_matches(&media, self.viewport, false)
                && !activates_on_load
            {
                continue;
            }
            self.fetch_css(url);
        }
    }

    fn load_images(&mut self) {
        let urls = self.image_urls();
        self.fetch_images(urls, image_budget_ms());
    }

    /// Fires `load` or `error` at `<img>` elements whose fetch settled since
    /// the last look, once per source. Preloaders (`new Image()` with an
    /// `onload`), lazy loaders, galleries and `img.decode()` wait on these.
    /// Detached images script gave a source to are fetched here, since no
    /// DOM scan sees them.
    fn fire_image_events(&mut self) {
        let detached: Vec<Url> = {
            let s = self.state.borrow();
            s.script_images
                .iter()
                .filter(|n| !s.doc.is_in_document(**n))
                .filter_map(|n| s.doc.image_source(*n).map(|src| s.resolve(&src)))
                .take(64)
                .collect()
        };
        if !detached.is_empty() {
            self.fetch_images(detached, image_budget_ms());
        }
        let due: Vec<(NodeId, &'static str)> = {
            let mut s = self.state.borrow_mut();
            let mut candidates: Vec<NodeId> = s
                .doc
                .elements_in_document_order()
                .into_iter()
                .filter(|n| s.doc.tag_name(*n) == "img")
                .collect();
            candidates.extend(s.script_images.iter().copied().filter(|n| !s.doc.is_in_document(*n)));
            let mut due = Vec::new();
            for n in candidates {
                let Some(src) = s.doc.image_source(n) else { continue };
                let key = s.resolve(&src).to_string();
                if s.image_events.get(&n) == Some(&key) {
                    continue;
                }
                let kind = if s.images.get_str(&key).is_some() {
                    "load"
                } else if s.images.failed(&key) {
                    "error"
                } else {
                    continue;
                };
                // Images no script can observe are only marked: no wrapper,
                // no listener and no `on…` attribute.
                let observed = s.wrappers.contains_key(&n)
                    || s.doc.attr(n, if kind == "load" { "onload" } else { "onerror" }).is_some()
                    || s.listeners.iter().any(|l| l.event == kind && l.node != WINDOW);
                s.image_events.insert(n, key);
                s.script_images.remove(&n);
                if observed {
                    due.push((n, kind));
                }
            }
            self.image_events_seen = s.images_settled;
            due
        };
        for (node, kind) in due {
            if let Err(e) = fire_event(&mut self.js, &self.state, node, kind, false) {
                self.errors.push(format!("image {kind}: {e}"));
            }
        }
        if let Err(e) = self.js.run_microtasks() {
            self.errors.push(format!("uncaught: {e} [stack: {}]", e.stack.join("; ")));
        }
    }

    /// Fetches uncached images for at most `budget_ms` and reports how many
    /// were added, so the loader can move on once nothing more is reachable
    /// (a missing file must not keep the load spinning).
    fn load_images_step(&mut self, budget_ms: u128) -> usize {
        let urls = self.image_urls();
        self.fetch_images(urls, budget_ms)
    }

    /// Every image source the document references. A `loading=lazy` image is
    /// left for `ensure_layout_images` once a layout can say where it is.
    fn image_urls(&self) -> Vec<Url> {
        let urls: Vec<Url> = {
            let s = self.state.borrow();
            s.doc
                .elements_in_document_order()
                .into_iter()
                .filter(|n| {
                    let tag = s.doc.tag_name(*n);
                    match &*tag {
                        "img" => !s
                            .doc
                            .attr(*n, "loading")
                            .is_some_and(|v| v.eq_ignore_ascii_case("lazy")),
                        // `<source>` names an image only inside <picture>; under
                        // <video>/<audio> it points at a movie, and decoding
                        // those as bitmaps only burns the fetch budget.
                        "source" => s
                            .doc
                            .parent(*n)
                            .map(|p| s.doc.tag_name(p) == "picture")
                            .unwrap_or(false),
                        _ => false,
                    }
                })
                .filter_map(|n| s.doc.image_source(n))
                .map(|src| s.base.resolve(&src))
                .take(250)
                .collect()
        };
        urls
    }

    /// Fetches what the layout tree paints but the cache lacks. Layout knows
    /// about images a DOM scan misses (an `<img>` script inserted after the
    /// last turn, a `srcset`-only candidate) and about CSS `background-image`
    /// sources, which no `<img>` element mentions at all.
    fn ensure_layout_images(&mut self) -> bool {
        let mut urls: Vec<Url> = Vec::new();
        let mut visible: Vec<Url> = Vec::new();
        if let Some(layout) = &self.layout {
            // Images near the viewport may be decoded again after the cache
            // evicted them; the rest of the document only gets its first try.
            let scroll = self.state.borrow().scroll;
            let near = Rect::new(
                scroll.x - self.viewport.w,
                scroll.y - self.viewport.h,
                self.viewport.w * 3.0,
                self.viewport.h * 3.0,
            );
            // CSS background images come first. A page with many content
            // images can spend the whole per-call budget before reaching the
            // URLs appended after them, leaving an above-the-fold header
            // texture unpainted only at wider viewports where more images fit.
            if let Some(root) = &layout.root {
                collect_background_urls(root, &mut visible);
            }
            for p in &layout.images {
                // Deferred images stay unfetched until they come near the
                // viewport (HTML's lazy-loading distance); a below-fold image
                // must not reserve height before it loads.
                let lazy = self
                    .state
                    .borrow()
                    .doc
                    .attr(p.node, "loading")
                    .is_some_and(|v| v.eq_ignore_ascii_case("lazy"));
                if lazy && !p.rect.intersects(&near) {
                    continue;
                }
                if p.rect.intersects(&near) {
                    visible.push(p.url.clone());
                } else {
                    urls.push(p.url.clone());
                }
            }
        }
        for url in &visible {
            self.image_attempts.remove(&url.to_string());
        }
        visible.extend(urls);
        self.fetch_images(visible, image_budget_ms()) > 0
    }

    /// Decodes every uncached image of `urls`; returns how many were added.
    fn fetch_images(&mut self, urls: Vec<Url>, budget_ms: u128) -> usize {
        let started = Instant::now();
        let debug_images = std::env::var_os("VEYRA_DEBUG_IMAGES").is_some();
        let mut added = 0usize;
        let mut sync_settled = 0usize;
        for url in urls {
            if started.elapsed().as_millis() >= budget_ms {
                break;
            }
            let key = url.to_string();
            if debug_images {
                eprintln!("IMG want {key}");
            }
            if self.state.borrow().images.get_str(&key).is_some() {
                continue;
            }
            if !self.image_attempts.insert(key.clone()) {
                continue;
            }
            if self.state.borrow().images.failed(&key) {
                continue;
            }
            // Inline `data:` images are already in memory; sending them to the
            // network client fails with "unsupported URL scheme" and leaves
            // every inlined icon/spacer unpainted.
            if url.scheme == "data" {
                let decoded = veyra_common::util::parse_data_url(&key).map(|d| d.bytes);
                match decoded {
                    Some(bytes) if self.state.borrow_mut().images.insert_bytes(&key, bytes.as_slice()) => {}
                    _ => self.state.borrow_mut().images.mark_failed(&key),
                }
                sync_settled += 1;
                continue;
            }
            if url.scheme == "blob" {
                match self.blob_url_bytes(&url) {
                    Some(bytes) if self.state.borrow_mut().images.insert_bytes(&key, bytes.as_slice()) => {
                        added += 1;
                    }
                    _ => self.state.borrow_mut().images.mark_failed(&key),
                }
                sync_settled += 1;
                continue;
            }
            if url.scheme == "chrome-extension" {
                match self.local_bytes(&url) {
                    Some(bytes) if self.state.borrow_mut().images.insert_bytes(&key, bytes.as_slice()) => {
                        added += 1;
                    }
                    _ => self.state.borrow_mut().images.mark_failed(&key),
                }
                sync_settled += 1;
                continue;
            }
            // A page opened from disk paints its own images; `file:` never
            // reaches the network client, so read and decode it here.
            if url.scheme == "file" {
                match local_resource(&url) {
                    Some(bytes)
                        if self
                            .state
                            .borrow_mut()
                            .images
                            .insert_bytes(&key, bytes.as_slice()) =>
                    {
                        added += 1;
                    }
                    _ => self.state.borrow_mut().images.mark_failed(&key),
                }
                sync_settled += 1;
                continue;
            }
            if let Some(res) = self.sw_subresource(&url, "GET", "image") {
                match res {
                    Ok(resp) if resp.status < 400 => {
                        if !self.state.borrow_mut().images.insert_bytes(&key, &resp.body) {
                            self.state.borrow_mut().images.mark_failed(&key);
                        } else {
                            added += 1;
                        }
                    }
                    Ok(resp) => {
                        if debug_images {
                            eprintln!("IMG sw-http-{} {key}", resp.status);
                        }
                        self.state.borrow_mut().images.mark_failed(&key);
                    }
                    Err(e) => {
                        self.errors.push(format!("image {url}: {e}"));
                        self.state.borrow_mut().images.mark_failed(&key);
                    }
                }
                sync_settled += 1;
                continue;
            }
            // In the window, a slow image host must not hold a frame (or the
            // load) hostage. Queue HTTP(S) images on workers and decode the
            // results as they arrive; batch callers keep the synchronous path.
            if self.frame_budget.is_some() {
                // Visible images are re-attempted every frame; one already on
                // a worker must not be queued again (each duplicate decoded
                // and dropped the painted bitmap while a slow image loaded).
                if self.image_inflight.contains(&key) {
                    continue;
                }
                if self.image_inflight.len() >= 12 {
                    // Leave it unattempted so a later pump can pick it up.
                    self.image_attempts.remove(&key);
                    continue;
                }
                self.image_inflight.insert(key.clone());
                self.queue_image_fetch(url);
                continue;
            }
            match self.client.fetch(Request::get(key.clone()).kind(ResourceType::Image)) {
                Ok(resp) if resp.status < 400 => {
                    if !self.state.borrow_mut().images.insert_bytes(&key, &resp.body) {
                        self.state.borrow_mut().images.mark_failed(&key);
                        if debug_images {
                            eprintln!("IMG decode-fail {key} ({} bytes)", resp.body.len());
                        }
                    } else {
                        added += 1;
                        if debug_images {
                            eprintln!("IMG ok {key} ({} bytes)", resp.body.len());
                        }
                    }
                }
                Ok(resp) => {
                    if debug_images {
                        eprintln!("IMG http-{} {key}", resp.status);
                    }
                    self.state.borrow_mut().images.mark_failed(&key)
                }
                Err(e) => {
                    self.errors.push(format!("image {url}: {e}"));
                    self.state.borrow_mut().images.mark_failed(&key);
                }
            }
            sync_settled += 1;
        }
        // Synchronous fetches settled here (decoded or failed): let the next
        // turn fire `load`/`error`. Windowed queues settle in the drain path.
        if sync_settled > 0 {
            let mut s = self.state.borrow_mut();
            s.images_settled = s.images_settled.wrapping_add(1);
        }
        added
    }

    fn queue_image_fetch(&mut self, url: Url) {
        if self.image_fetcher.is_none() {
            let (tx, rx) = mpsc::channel();
            let mut jobs = Vec::new();
            for _ in 0..3 {
                let (job_tx, job_rx) = mpsc::channel();
                let client = self.client.clone();
                let tx = tx.clone();
                std::thread::spawn(move || image_fetch_worker(client, job_rx, tx));
                jobs.push(job_tx);
            }
            self.image_fetcher = Some(ImageFetcher { jobs, results: rx, next: 0 });
        }
        let Some(fetcher) = self.image_fetcher.as_mut() else { return };
        if fetcher.jobs.is_empty() {
            return;
        }
        let index = fetcher.next % fetcher.jobs.len();
        fetcher.next = fetcher.next.wrapping_add(1);
        let _ = fetcher.jobs[index].send(url);
    }

    /// Decodes image bodies the workers finished downloading, a few per frame
    /// so one huge photo cannot stall scrolling. New pixels invalidate the
    /// painted cache, and settled fetches fire their `load`/`error` events.
    fn drain_image_fetches(&mut self) {
        let Some(mut fetcher) = self.image_fetcher.take() else { return };
        let mut settled = 0usize;
        let started = Instant::now();
        while settled < 4 && started.elapsed() < Duration::from_millis(25) {
            match fetcher.results.try_recv() {
                Ok(item) => {
                    self.image_inflight.remove(&item.key);
                    let key = item.key;
                    if std::env::var_os("VEYRA_DEBUG_IMAGES").is_some() {
                        eprintln!("IMG drained {key} ok={}", item.result.is_ok());
                    }
                    match item.result {
                        Ok(decoded) => {
                            let Some(image) = decoded else {
                                self.state.borrow_mut().images.mark_failed(&key);
                                let mut s = self.state.borrow_mut();
                                s.images_settled = s.images_settled.wrapping_add(1);
                                settled += 1;
                                continue;
                            };
                            self.state.borrow_mut().images.insert(&key, Arc::new(image));
                            {
                                self.paint_cache = None;
                                self.band_cache.borrow_mut().clear();
                                self.layout_generation += 1;
                                // A deferred image got its pixels after the
                                // placeholder layout: it now has an intrinsic
                                // size, so the page must reflow on the next
                                // frame (this is Chromium's lazy-image shift).
                                let lazy_node = {
                                    let s = self.state.borrow();
                                    s.doc.elements_in_document_order().into_iter().find(|n| {
                                        s.doc.tag_name(*n) == "img"
                                            && s.doc
                                                .attr(*n, "loading")
                                                .is_some_and(|v| v.eq_ignore_ascii_case("lazy"))
                                            && s.doc
                                                .image_source(*n)
                                                .map(|src| s.resolve(&src).to_string() == key)
                                                .unwrap_or(false)
                                    })
                                };
                                if let Some(node) = lazy_node {
                                    self.state.borrow_mut().mark_node_dirty(node);
                                }
                            }
                        }
                        Err(e) => {
                            self.errors.push(format!("image {key}: {e}"));
                            self.state.borrow_mut().images.mark_failed(&key);
                        }
                    }
                    let mut s = self.state.borrow_mut();
                    s.images_settled = s.images_settled.wrapping_add(1);
                    settled += 1;
                }
                Err(_) => break,
            }
        }
        self.image_fetcher = Some(fetcher);
        if settled > 0 {
            self.fire_image_events();
        }
    }

    /// Records the `@font-face` rules of a stylesheet. `base` is the URL of the
    /// sheet (or the document for an inline `<style>`), which is what relative
    /// `src` values resolve against.
    fn queue_font_faces(&mut self, css: &str, base: &Url) {
        for face in veyra_css::parser::parse_font_faces(css, base) {
            // Two rules for one family can differ only in weight or style (the
            // same file serving 400 and 700, say), so both belong in the key.
            let key = font_face_key(
                &face.family,
                face.weight.unwrap_or(400),
                face.italic,
                &face.urls.join(","),
            );
            if self.faces_seen.insert(key) {
                self.pending_fonts.push((face, base.clone()));
            }
        }
    }

    /// Downloads the queued fonts of families the page uses. Waiting for the
    /// first style pass keeps a page that declares dozens of unicode-range
    /// subsets (MDN ships ~30) from spending its whole load budget on fonts
    /// it never draws.
    /// Loads the faces a page's styles actually use, best candidates first.
    ///
    /// Google Fonts lists ten italic subsets before any upright face. With a
    /// per-family cap of three, those italics took every slot and regular text
    /// fell back to DejaVu, which is several percent wider and wrapped a line
    /// early across whole grids. Upright faces that cover basic Latin and the
    /// used weights now come first; italic and non-Latin subsets follow.
    fn load_pending_fonts(&mut self, used: &HashSet<(String, bool, u16)>) {
        const MAX_FONTS: usize = 24;
        const MAX_PER_FAMILY: usize = 8;
        const DEFAULT_WEIGHT: u16 = 400;
        const BUDGET_MS: u128 = 4000;
        if self.fonts_loaded >= MAX_FONTS || self.fonts_ms >= BUDGET_MS {
            return;
        }
        let debug = std::env::var_os("VEYRA_DEBUG_FONTS").is_some();
        let family_of = |face: &veyra_css::FontFaceRule| {
            face.family
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim()
                .to_ascii_lowercase()
        };
        let covers_basic_latin = |face: &veyra_css::FontFaceRule| {
            face.unicode_range.is_empty()
                || face
                    .unicode_range
                    .iter()
                    .any(|&(lo, hi)| lo <= 0x007A && hi >= 0x0041)
        };
        let face_serves = |face: &veyra_css::FontFaceRule, italic: bool, weight: u16| {
            if face.italic != italic {
                return false;
            }
            match face.weight_range {
                Some((lo, hi)) => weight >= lo && weight <= hi,
                None => face.weight.unwrap_or(DEFAULT_WEIGHT) == weight,
            }
        };
        self.pending_fonts.sort_by_key(|(face, _)| {
            let family = family_of(face);
            let family_used = used.iter().any(|(f, _, _)| *f == family);
            let exact = used
                .iter()
                .any(|(f, italic, weight)| *f == family && face_serves(face, *italic, *weight));
            let used_weight = |italic: bool| {
                used.iter()
                    .filter(|(f, i, _)| *f == family && *i == italic)
                    .map(|(_, _, weight)| *weight)
                    .min()
            };
            let face_weight = face.weight.unwrap_or(DEFAULT_WEIGHT);
            let distance = used_weight(face.italic)
                .map(|weight| face_weight.abs_diff(weight))
                .unwrap_or_else(|| face_weight.abs_diff(DEFAULT_WEIGHT));
            (
                !family_used,
                family,
                !exact,
                !covers_basic_latin(face),
                face.italic,
                distance,
            )
        });
        // A face limited by `unicode-range` is only downloaded when the
        // document has text in that range, as in browsers: Google-Fonts-style
        // CSS declares cyrillic, greek and vietnamese subsets that a Latin
        // page never uses (rust-lang.org fetched 11 faces for 4). A canvas can
        // draw any string, so a page with one keeps every face.
        let code_points: Option<Vec<u32>> = {
            let s = self.state.borrow();
            let has_canvas = s.doc.elements_in_document_order().iter().any(|n| s.doc.tag_name(*n) == "canvas");
            (!has_canvas && self.pending_fonts.iter().any(|(f, _)| !f.unicode_range.is_empty())).then(|| {
                let mut points = s.doc.used_code_points();
                for style in s.styles.pseudo.values() {
                    if let Some(content) = &style.content {
                        points.extend(content.chars().filter(|c| !c.is_ascii()).map(|c| c as u32));
                    }
                }
                points.sort_unstable();
                points.dedup();
                points
            })
        };
        let needed = |face: &veyra_css::FontFaceRule| match &code_points {
            Some(points) if !face.unicode_range.is_empty() => face.unicode_range.iter().any(|&(lo, hi)| {
                hi >= 0x20 && lo < 0x80 || {
                    let at = points.partition_point(|&p| p < lo);
                    points.get(at).is_some_and(|&p| p <= hi)
                }
            }),
            _ => true,
        };
        // Start every face the loop below will want at once: fetched one by
        // one inside the style pass, usa.gov's 14 faces cost ~0.5 s. The pass
        // mirrors the loop's choices assuming each face loads; a guess that
        // turns out wrong only leaves an unclaimed speculative response.
        {
            let mut per_family: HashMap<String, usize> = HashMap::new();
            let mut wanted: Vec<String> = Vec::new();
            for (face, base) in &self.pending_fonts {
                if self.fonts_loaded + wanted.len() >= MAX_FONTS {
                    break;
                }
                let family = family_of(face);
                if (!used.is_empty() && !used.iter().any(|(f, _, _)| *f == family)) || !needed(face) {
                    continue;
                }
                let count = per_family.entry(family).or_insert(0);
                if *count >= MAX_PER_FAMILY {
                    continue;
                }
                let weight = face.weight.unwrap_or(DEFAULT_WEIGHT);
                let first = face.urls.iter().map(|src| base.resolve(src)).find(|url| {
                    (url.scheme == "http" || url.scheme == "https") && !self.is_local_url(url)
                });
                let Some(url) = first else { continue };
                let key = url.to_string();
                if self.font_bytes.contains_key(&key)
                    || self.faces_registered.contains(&font_face_key(&face.family, weight, face.italic, &key))
                {
                    continue;
                }
                *count += 1;
                if !wanted.contains(&key) {
                    wanted.push(key);
                }
            }
            if wanted.len() > 1 {
                self.client.prefetch(wanted, ResourceType::Font);
            }
        }
        let mut per_family: HashMap<String, usize> = HashMap::new();
        let mut i = 0usize;
        while i < self.pending_fonts.len() {
            if self.fonts_loaded >= MAX_FONTS || self.fonts_ms >= BUDGET_MS {
                break;
            }
            let (face, base) = self.pending_fonts[i].clone();
            let family = family_of(&face);
            // Kept pending: a later rebuild may add text the face covers.
            if (!used.is_empty() && !used.iter().any(|(f, _, _)| *f == family)) || !needed(&face) {
                i += 1;
                continue;
            }
            let count = per_family.entry(family.clone()).or_insert(0);
            if *count >= MAX_PER_FAMILY {
                self.pending_fonts.remove(i);
                continue;
            }
            let started = std::time::Instant::now();
            let mut loaded = false;
            let weight = face.weight.unwrap_or(400);
            for src in &face.urls {
                let url = base.resolve(src);
                // A page opened from disk uses its own webfonts: `file:` and
                // `data:` sources never go through the network client.
                let local = self.is_local_url(&url);
                if !local && url.scheme != "http" && url.scheme != "https" {
                    continue;
                }
                let key = url.to_string();
                if !self.faces_registered.insert(font_face_key(&face.family, weight, face.italic, &key)) {
                    continue;
                }
                // A file shared by several faces is downloaded once; the same
                // bytes are registered under each family and weight range.
                let body = match self.font_bytes.get(&key) {
                    Some(Some(bytes)) => bytes.clone(),
                    // Already tried and failed: do not refetch for every face.
                    Some(None) => continue,
                    None => {
                        let fetched = if local {
                            self.local_bytes(&url)
                        } else {
                            match self
                                .client
                                .fetch(Request::get(key.clone()).kind(ResourceType::Font))
                            {
                                Ok(resp) if resp.status < 400 && !resp.body.is_empty() => {
                                    Some(resp.body)
                                }
                                _ => None,
                            }
                        };
                        // A font that fails to load is not a page error: the
                        // embedded fallback stack still renders the text.
                        match fetched {
                            Some(body) => {
                                self.font_bytes.insert(key.clone(), Some(body.clone()));
                                body
                            }
                            None => {
                                self.font_bytes.insert(key.clone(), None);
                                continue;
                            }
                        }
                    }
                };
                let (weight_min, weight_max) = face.weight_range.unwrap_or((weight, weight));
                let desc = veyra_paint::fonts::FaceDescriptor {
                    weight_min,
                    weight_max,
                    italic: face.italic,
                    ranges: face.unicode_range.clone(),
                    size_adjust: face.size_adjust.unwrap_or(1.0),
                };
                let ok = self.fonts.add_web_face(&face.family, desc, &body);
                if debug {
                    eprintln!("FONT {} {} bytes={} ok={ok}", face.family, key, body.len());
                }
                if ok {
                    self.fonts_loaded += 1;
                    loaded = true;
                    break;
                }
            }
            self.fonts_ms += started.elapsed().as_millis();
            if loaded {
                *per_family.entry(family).or_insert(0) += 1;
            }
            self.pending_fonts.remove(i);
        }
    }

    fn fetch_css(&mut self, url: Url) {
        self.fetch_css_imports(url, 0);
    }

    /// Fetches one stylesheet and, before recording it, the sheets it imports.
    /// CSS imports behave as if their rules were written at the `@import`,
    /// which in practice is before the importing sheet's own rules. Pushing the
    /// imported sheet first preserves that order in `net_css`.
    fn fetch_css_imports(&mut self, url: Url, depth: usize) {
        let key = url.to_string();
        if !self.css_seen.insert(key.clone()) {
            return;
        }
        let fetched = if self.is_local_url(&url) {
            self.local_bytes(&url).map(|body| (body, url.clone()))
        } else if let Some(res) = self.sw_subresource(&url, "GET", "style") {
            match res {
                Ok(resp) if resp.status < 400 => {
                    let final_url = Url::parse(&resp.url).unwrap_or_else(|| url.clone());
                    Some((resp.body, final_url))
                }
                _ => None,
            }
        } else {
            self.client
                .fetch(Request::get(key.clone()).kind(ResourceType::StyleSheet))
                .ok()
                .map(|resp| (resp.body, resp.url))
        };
        match fetched {
            Some((body, resp_url)) => {
                if body.len() <= 5_000_000 {
                    let css = String::from_utf8_lossy(&body).to_string();
                    if depth < 8 && css.contains("@import") {
                        let imported = veyra_css::parser::parse_stylesheet(
                            &css,
                            &resp_url,
                            veyra_css::Origin::Author,
                        );
                        let env = veyra_css::values::MediaEnv {
                            viewport: self.viewport,
                            prefers_dark: self.state.borrow().media_dark,
                            ..Default::default()
                        };
                        for rule in imported.imports {
                            if !veyra_css::parser::media_matches(&rule.media, &env) {
                                continue;
                            }
                            let import_url = resp_url.resolve(&rule.url);
                            if matches!(import_url.scheme.as_str(), "http" | "https")
                                || self.is_local_url(&import_url)
                            {
                                self.fetch_css_imports(import_url, depth + 1);
                            }
                        }
                    }
                    // Relative `src` URLs belong to this sheet, so its font
                    // rules are resolved now, while its URL is known.
                    self.queue_font_faces(&css, &resp_url);
                    self.state.borrow_mut().net_css.push((key.clone(), css));
                    self.state.borrow_mut().mark_sheets_dirty();
                }
            }
            None => self.errors.push(format!("stylesheet {url}: could not load")),
        }
    }

    /// Modern bundlers (Next.js, Vite, Nuxt) often inject stylesheet links from
    /// JavaScript. Until script execution can hydrate CSS modules, scan script
    /// and RSC payload text for same-origin `.css` chunks and fetch them.
    fn harvest_css(&mut self) {
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for text in &self.script_texts {
            for href in extract_css_urls(text) {
                if seen.insert(href.clone()) {
                    candidates.push(self.state.borrow().base.resolve(&href));
                }
            }
        }
        for url in candidates.into_iter().take(20) {
            self.fetch_css(url);
        }
    }

    /// Reads `<script type="importmap">` into a flat specifier map.
    fn collect_import_map(&mut self) {
        let text = {
            let s = self.state.borrow();
            s.doc
                .elements_in_document_order()
                .into_iter()
                .find(|n| {
                    s.doc.tag_name(*n) == "script"
                        && s.doc.attr(*n, "type").map(|t| t.trim().eq_ignore_ascii_case("importmap")).unwrap_or(false)
                })
                .map(|n| s.doc.text_content(n))
        };
        let Some(text) = text else { return };
        let expr = format!(
            "(function(){{try{{var m=JSON.parse({:?});return Object.entries((m&&m.imports)||{{}});}}catch(e){{return [];}}}})()",
            text
        );
        let Ok(value) = self.js.eval_expression(&expr) else { return };
        let Ok(entries) = self.js.iterate(&value) else { return };
        for entry in entries {
            let Ok(pair) = self.js.iterate(&entry) else { continue };
            if pair.len() < 2 {
                continue;
            }
            let key = self.js.to_string(&pair[0]).unwrap_or_default();
            let value = self.js.to_string(&pair[1]).unwrap_or_default();
            if !key.is_empty() && !value.is_empty() {
                self.import_map.insert(key, value);
            }
        }
    }

    fn resolve_specifier(&self, specifier: &str, module_url: &str) -> Result<String, String> {
        let base = if module_url.starts_with("inline:") {
            self.url.clone()
        } else {
            Url::parse(module_url).unwrap_or_else(|| self.url.clone())
        };
        let relative = specifier.starts_with('/')
            || specifier.starts_with("./")
            || specifier.starts_with("../")
            || specifier.contains(':');
        if relative {
            return Ok(base.resolve(specifier).to_string());
        }
        if let Some(mapped) = self.import_map.get(specifier) {
            return Ok(base.resolve(mapped).to_string());
        }
        // Prefix import-map entries end in `/` (scoped package maps).
        let mut best: Option<(&String, &String)> = None;
        for (key, value) in &self.import_map {
            if key.ends_with('/') && specifier.starts_with(key.as_str()) {
                if best.map(|(k, _)| key.len() > k.len()).unwrap_or(true) {
                    best = Some((key, value));
                }
            }
        }
        if let Some((key, value)) = best {
            let suffix = &specifier[key.len()..];
            let joined = format!("{}{}", value.trim_end_matches('/'), format!("/{suffix}"));
            return Ok(base.resolve(&joined).to_string());
        }
        Err(format!("unresolved bare module specifier `{specifier}`"))
    }

    /// Settles `import()` calls made by classic scripts. Module evaluation
    /// drains its own dynamic imports on the way out, but a classic script has
    /// no module frame to return to, so without this the promise would stay
    /// pending forever (bundlers split their bootstrap into dynamic chunks).
    /// Starts fetching module URLs that are not loaded yet (see
    /// `Client::prefetch`); `load_module`'s own fetch then takes them.
    fn prefetch_modules(&self, urls: Vec<String>) {
        if std::env::var_os("VEYRA_NO_PREFETCH").is_some() || self.extension_page {
            return;
        }
        let wanted: Vec<String> = urls
            .into_iter()
            .filter(|r| {
                (r.starts_with("http://") || r.starts_with("https://"))
                    && !self.module_cache.contains_key(r)
                    && !self.module_namespaces.contains_key(r)
            })
            .collect();
        if !wanted.is_empty() {
            self.client.prefetch(wanted, ResourceType::Script);
        }
    }

    fn prepare_module(
        &mut self,
        key: &str,
        inline: Option<&str>,
    ) -> Result<Rc<RefCell<ModuleRecord>>, String> {
        if let Some(rec) = self.module_records.get(key) {
            let rec = rec.clone();
            let (state, err) = {
                let b = rec.borrow();
                (b.state, b.error.clone())
            };
            if state == ModuleState::Failed {
                return Err(err.unwrap_or_else(|| format!("module {key}: evaluation failed")));
            }
            return Ok(rec);
        }
        if self.extension_page
            && key.contains("://")
            && !key.starts_with("chrome-extension://")
        {
            return Err(format!("extension CSP blocked remote module {key}"));
        }
        let module_start = Instant::now();
        let debug_modules = std::env::var_os("VEYRA_DEBUG_MODULES").is_some();
        let source = match inline {
            Some(source) => source.to_string(),
            None => {
                if let Some(path) = key.strip_prefix("file:") {
                    let path = path
                        .trim_start_matches("//")
                        .split(['?', '#'])
                        .next()
                        .unwrap_or(path);
                    std::fs::read_to_string(path).map_err(|e| format!("module {key}: {e}"))?
                } else if key.starts_with("chrome-extension:") {
                    let url = Url::parse(key).ok_or_else(|| format!("module {key}: bad URL"))?;
                    let bytes = self
                        .local_bytes(&url)
                        .ok_or_else(|| format!("module {key}: not found"))?;
                    String::from_utf8_lossy(&bytes).to_string()
                } else {
                    let body = if let Some(res) =
                        Url::parse(key).and_then(|u| self.sw_subresource(&u, "GET", "script"))
                    {
                        match res {
                            Ok(resp) => {
                                if resp.status >= 400 {
                                    return Err(format!("module {key}: HTTP {}", resp.status));
                                }
                                resp.body
                            }
                            Err(e) => return Err(format!("module {key}: {e}")),
                        }
                    } else {
                        let request = Request::get(key.to_string()).kind(ResourceType::Script);
                        let resp = self
                            .client
                            .fetch(request)
                            .map_err(|e| format!("module {key}: {e}"))?;
                        resp.body
                    };
                    if body.len() > self.max_script_bytes {
                        return Err(format!("module too large: {key}"));
                    }
                    String::from_utf8_lossy(&body).to_string()
                }
            }
        };
        self.js.note_source(key, &source);
        let module = veyra_js::parser::parse_module(&source)
            .map_err(|e| format!("module {key}: line {}: {}", e.line, e.message))?;
        let module = Rc::new(module);
        let live_namespace = self.js.object();
        self.module_namespaces
            .insert(key.to_string(), live_namespace.clone());
        let rec = Rc::new(RefCell::new(ModuleRecord {
            module: module.clone(),
            live_namespace,
            resolved: HashMap::new(),
            order: Vec::new(),
            state: ModuleState::Preparing,
            run: None,
            exports: HashMap::new(),
            error: None,
            dependents: Vec::new(),
            waiters: Vec::new(),
            entry: false,
            entry_reported: false,
        }));
        self.module_records.insert(key.to_string(), rec.clone());
        if debug_modules {
            eprintln!(
                "MODULE {} bytes={} parse_ms={}",
                key,
                source.len(),
                module_start.elapsed().as_millis()
            );
        }

        let mut specs: Vec<String> = Vec::new();
        for import in &module.imports {
            specs.push(import.source.clone());
        }
        for (source, _, _) in &module.reexports {
            specs.push(source.clone());
        }
        for source in &module.export_all {
            specs.push(source.clone());
        }
        let mut seen_specs = std::collections::HashSet::new();
        specs.retain(|s| seen_specs.insert(s.clone()));
        let mut resolved_map: HashMap<String, String> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for spec in specs {
            let resolved = match self.resolve_specifier(&spec, key) {
                Ok(r) => r,
                Err(e) => {
                    let mut r = rec.borrow_mut();
                    r.state = ModuleState::Failed;
                    r.error = Some(e.clone());
                    return Err(e);
                }
            };
            resolved_map.insert(spec, resolved.clone());
            order.push(resolved);
        }
        let wanted: Vec<String> = order
            .iter()
            .filter(|r| !self.module_records.contains_key(*r))
            .cloned()
            .collect();
        self.prefetch_modules(wanted);
        for dep in order.clone() {
            if dep == key {
                continue;
            }
            let child = match self.prepare_module(&dep, None) {
                Ok(c) => c,
                Err(e) => {
                    let mut r = rec.borrow_mut();
                    r.state = ModuleState::Failed;
                    r.error = Some(e.clone());
                    return Err(e);
                }
            };
            let _ = child;
        }
        for (spec, dep) in &resolved_map {
            if let Some(child) = self.module_records.get(dep) {
                let live = child.borrow().live_namespace.clone();
                self.edge_namespaces
                    .insert((key.to_string(), spec.clone()), live);
            }
        }
        {
            let mut r = rec.borrow_mut();
            r.resolved = resolved_map;
            r.order = order;
            r.state = ModuleState::Ready;
        }
        Ok(rec)
    }

    fn module_run_error_string(
        &self,
        key: &str,
        run: &Rc<RefCell<veyra_js::runtime::ModuleRun>>,
    ) -> String {
        let r = run.borrow();
        if let Some(e) = &r.error {
            format!("module {key}: {e} [{}]", e.stack.join("; "))
        } else {
            format!("module {key}: evaluation failed")
        }
    }

    fn has_pending_module_runs(&self) -> bool {
        self.module_records.values().any(|rec| {
            let r = rec.borrow();
            r.state == ModuleState::Waiting && r.run.is_some()
        })
    }

    /// Lets finite timer chains and deferred imports finish a top-level-await
    /// module before DOMContentLoaded/load fire. A module still waiting on an
    /// external event (an unresolved page promise) does not hold up the load;
    /// it resumes when that event arrives.
    fn settle_pending_modules(&mut self) {
        let wall = self.js.now_ms();
        for _ in 0..8 {
            if !self.has_pending_module_runs() {
                break;
            }
            let _ = self.js.run_timers_until_idle(5.0, 5000.0);
            let _ = self.js.run_microtasks();
            self.poll_module_runs();
            self.flush_pending_imports();
            let _ = self.js.run_microtasks();
            self.poll_module_runs();
        }
        self.js.set_now(wall);
    }

    fn evaluate_module_record(&mut self, key: &str) -> ModuleOutcome {
        let rec = match self.module_records.get(key) {
            Some(r) => r.clone(),
            None => return ModuleOutcome::Failed(format!("module {key}: not prepared")),
        };
        let state = rec.borrow().state;
        match state {
            ModuleState::Done => return ModuleOutcome::Done,
            ModuleState::Failed => {
                return ModuleOutcome::Failed(
                    rec.borrow()
                        .error
                        .clone()
                        .unwrap_or_else(|| format!("module {key}: evaluation failed")),
                )
            }
            ModuleState::Waiting => {
                // Waiting with a live run means this module itself is paused
                // on top-level await; waiting with no run means it was waiting
                // for dependencies, which have now finished, so evaluate it.
                if rec.borrow().run.is_some() {
                    return ModuleOutcome::Pending;
                }
            }
            ModuleState::Evaluating | ModuleState::Preparing => return ModuleOutcome::Cycle,
            ModuleState::Ready => {}
        }
        rec.borrow_mut().state = ModuleState::Evaluating;
        let (order, resolved) = {
            let r = rec.borrow();
            (r.order.clone(), r.resolved.clone())
        };
        for dep in &order {
            let dep_rec = match self.module_records.get(dep) {
                Some(r) => r.clone(),
                None => {
                    let e = format!("module {dep}: not prepared");
                    self.finish_module_failure(key, e.clone());
                    return ModuleOutcome::Failed(e);
                }
            };
            match self.evaluate_module_record(dep) {
                ModuleOutcome::Done => {}
                ModuleOutcome::Cycle => {}
                ModuleOutcome::Pending => {
                    {
                        let mut d = dep_rec.borrow_mut();
                        if !d.dependents.iter().any(|k| k == key) {
                            d.dependents.push(key.to_string());
                        }
                    }
                    rec.borrow_mut().state = ModuleState::Waiting;
                    return ModuleOutcome::Pending;
                }
                ModuleOutcome::Failed(e) => {
                    self.finish_module_failure(key, e.clone());
                    return ModuleOutcome::Failed(e);
                }
            }
        }
        let module = rec.borrow().module.clone();
        let mut imports: HashMap<String, Value> = HashMap::new();
        for binding in &module.imports {
            let dep_key = resolved.get(&binding.source).cloned();
            let dep_rec = dep_key
                .as_ref()
                .and_then(|k| self.module_records.get(k))
                .cloned();
            let ns = dep_rec
                .as_ref()
                .map(|r| r.borrow().exports.clone())
                .unwrap_or_default();
            if let Some(name) = &binding.default {
                imports.insert(
                    name.clone(),
                    ns.get("default").cloned().unwrap_or(Value::Undefined),
                );
            }
            if let Some(name) = &binding.namespace {
                let live = dep_rec.as_ref().map(|r| r.borrow().live_namespace.clone());
                let value = match live {
                    Some(obj) => {
                        self.edge_namespaces
                            .insert((key.to_string(), binding.source.clone()), obj.clone());
                        obj
                    }
                    None => self.namespace_object(&ns),
                };
                imports.insert(name.clone(), value);
            }
            for (imported, local) in &binding.named {
                imports.insert(
                    local.clone(),
                    ns.get(imported).cloned().unwrap_or(Value::Undefined),
                );
            }
        }
        let live_namespace = rec.borrow().live_namespace.clone();
        let run = self
            .js
            .start_module_run(&module, &imports, key, Some(live_namespace));
        let run_state = run.borrow().state;
        rec.borrow_mut().run = Some(run.clone());
        match run_state {
            veyra_js::runtime::ModuleRunState::Done => {
                self.finish_module_success(key);
                ModuleOutcome::Done
            }
            veyra_js::runtime::ModuleRunState::Failed => {
                let e = self.module_run_error_string(key, &run);
                self.finish_module_failure(key, e.clone());
                ModuleOutcome::Failed(e)
            }
            veyra_js::runtime::ModuleRunState::Running => {
                rec.borrow_mut().state = ModuleState::Waiting;
                ModuleOutcome::Pending
            }
        }
    }

    fn finish_module_success(&mut self, key: &str) {
        let rec = match self.module_records.get(key) {
            Some(r) => r.clone(),
            None => return,
        };
        if rec.borrow().state == ModuleState::Done {
            return;
        }
        let module = rec.borrow().module.clone();
        let live = rec.borrow().live_namespace.clone();
        let direct = rec
            .borrow()
            .run
            .as_ref()
            .map(|r| r.borrow().exports.clone())
            .unwrap_or_default();
        let resolved = rec.borrow().resolved.clone();
        let mut namespace = direct;
        for (source, imported, exported) in &module.reexports {
            let dep = resolved
                .get(source)
                .and_then(|k| self.module_records.get(k))
                .map(|r| r.borrow().exports.clone())
                .unwrap_or_default();
            let value = if imported == "*" {
                self.namespace_object(&dep)
            } else {
                dep.get(imported).cloned().unwrap_or(Value::Undefined)
            };
            namespace.insert(exported.clone(), value);
        }
        for source in &module.export_all {
            if let Some(dep) = resolved
                .get(source)
                .and_then(|k| self.module_records.get(k))
                .map(|r| r.borrow().exports.clone())
            {
                for (name, value) in dep {
                    if name != "default" {
                        namespace.entry(name).or_insert(value);
                    }
                }
            }
        }
        if let Some(o) = live.as_object() {
            for (name, value) in &namespace {
                define(&o, name, value.clone());
            }
            define(&o, "__esModule", Value::Bool(true));
        }
        {
            let mut r = rec.borrow_mut();
            r.exports = namespace.clone();
            r.state = ModuleState::Done;
            r.run = None;
            r.error = None;
        }
        self.module_cache.insert(key.to_string(), namespace);
        let waiters = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.waiters)
        };
        for (resolve, _reject) in waiters {
            let _ = self
                .js
                .call_value(&resolve, Value::Undefined, vec![live.clone()]);
        }
        let parents = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.dependents)
        };
        for parent in parents {
            let _ = self.evaluate_module_record(&parent);
        }
    }

    fn finish_module_failure(&mut self, key: &str, err: String) {
        let rec = match self.module_records.get(key) {
            Some(r) => r.clone(),
            None => return,
        };
        if rec.borrow().state == ModuleState::Failed {
            return;
        }
        {
            let mut r = rec.borrow_mut();
            r.state = ModuleState::Failed;
            r.error = Some(err.clone());
            r.run = None;
        }
        self.module_cache.remove(key);
        let report = {
            let mut r = rec.borrow_mut();
            if r.entry && !r.entry_reported {
                r.entry_reported = true;
                true
            } else {
                false
            }
        };
        if report {
            self.errors.push(format!("module error [{key}]: {err}"));
        }
        let waiters = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.waiters)
        };
        for (_resolve, reject) in waiters {
            let e = self.js.make_error("TypeError", &err);
            let _ = self
                .js
                .call_value(&reject, Value::Undefined, vec![e]);
        }
        let parents = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.dependents)
        };
        for parent in parents {
            let _ = self.evaluate_module_record(&parent);
        }
    }

    fn poll_module_runs(&mut self) {
        loop {
            let mut done_keys: Vec<String> = Vec::new();
            let mut failed_keys: Vec<(String, Rc<RefCell<veyra_js::runtime::ModuleRun>>)> =
                Vec::new();
            for (key, rec) in self.module_records.iter() {
                let r = rec.borrow();
                if r.state != ModuleState::Waiting {
                    continue;
                }
                if let Some(run) = &r.run {
                    match run.borrow().state {
                        veyra_js::runtime::ModuleRunState::Done => done_keys.push(key.clone()),
                        veyra_js::runtime::ModuleRunState::Failed => {
                            failed_keys.push((key.clone(), run.clone()))
                        }
                        veyra_js::runtime::ModuleRunState::Running => {}
                    }
                }
            }
            if done_keys.is_empty() && failed_keys.is_empty() {
                break;
            }
            for key in done_keys {
                self.finish_module_success(&key);
            }
            for (key, run) in failed_keys {
                let err = self.module_run_error_string(&key, &run);
                self.finish_module_failure(&key, err);
            }
        }
    }

    fn flush_pending_imports(&mut self) {
        for _ in 0..32 {
            let pending = self.js.take_pending_imports();
            if pending.is_empty() {
                return;
            }
            let document_base = self.state.borrow().base.to_string();
            let mut count = 0usize;
            let urls: Vec<String> = pending
                .iter()
                .filter_map(|(spec, b, _, _)| {
                    let base = if b.is_empty() { document_base.as_str() } else { b.as_str() };
                    self.resolve_specifier(spec, base).ok()
                })
                .collect();
            self.prefetch_modules(urls);
            for (specifier, import_base, resolve, reject) in pending {
                let base = if import_base.is_empty() {
                    document_base.clone()
                } else {
                    import_base
                };
                let outcome: Result<Option<Value>, String> =
                    match self.resolve_specifier(&specifier, &base) {
                        Err(e) => Err(e),
                        Ok(resolved) => {
                            let prepared = if self.module_records.contains_key(&resolved) {
                                Ok(())
                            } else {
                                self.prepare_module(&resolved, None).map(|_| ())
                            };
                            match prepared {
                                Err(e) => Err(e),
                                Ok(()) => match self.evaluate_module_record(&resolved) {
                                    ModuleOutcome::Done | ModuleOutcome::Cycle => Ok(Some(
                                        self.module_namespaces
                                            .get(&resolved)
                                            .cloned()
                                            .unwrap_or(Value::Undefined),
                                    )),
                                    ModuleOutcome::Pending => {
                                        if let Some(rec) = self.module_records.get(&resolved) {
                                            rec.borrow_mut()
                                                .waiters
                                                .push((resolve.clone(), reject.clone()));
                                        }
                                        Ok(None)
                                    }
                                    ModuleOutcome::Failed(e) => Err(e),
                                },
                            }
                        }
                    };
                match outcome {
                    Ok(Some(ns)) => {
                        let _ = self.js.call_value(&resolve, Value::Undefined, vec![ns]);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let err = self.js.make_error("TypeError", &e);
                        let _ = self.js.call_value(&reject, Value::Undefined, vec![err]);
                    }
                }
                let _ = count;
                count += 1;
            }
            let _ = self.js.run_microtasks();
            self.poll_module_runs();
            let _ = self.js.run_microtasks();
        }
    }

    fn namespace_object(&mut self, ns: &HashMap<String, Value>) -> Value {
        let obj = self.js.object();
        if let Some(o) = obj.as_object() {
            for (key, value) in ns {
                define(o, key, value.clone());
            }
            define(o, "__esModule", Value::Bool(true));
        }
        obj
    }

    /// Collects the `<script type="module">` entries a load will evaluate.
    fn module_jobs(&self) -> Vec<ModuleJob> {
        let s = self.state.borrow();
        s.doc
            .elements_in_document_order()
            .into_iter()
            .filter(|n| s.doc.tag_name(*n) == "script")
            .filter(|n| {
                s.doc
                    .attr(*n, "type")
                    .map(|t| t.trim().eq_ignore_ascii_case("module"))
                    .unwrap_or(false)
            })
            .take(40)
            .map(|n| {
                let src = s.doc.attr(n, "src").map(|v| s.base.resolve(v));
                ModuleJob { node: n, src, inline: s.doc.text_content(n) }
            })
            .collect()
    }

    /// Evaluates one module entry together with its import graph.
    fn run_module_entry(&mut self, job: ModuleJob) {
        let ModuleJob { node, src, inline } = job;
        let key = src
            .as_ref()
            .map(|u| u.to_string())
            .unwrap_or_else(|| format!("inline:module:{}", node.0));
        self.state.borrow_mut().current_script = Some(node);
        self.scripts_run += 1;
        let inline_source = if src.is_some() { None } else { Some(inline.as_str()) };
        let module_started = Instant::now();
        match self.prepare_module(&key, inline_source) {
            Ok(rec) => {
                rec.borrow_mut().entry = true;
                let _ = self.evaluate_module_record(&key);
            }
            Err(e) => self.errors.push(format!("module error [{key}]: {e}")),
        }
        for _ in 0..8 {
            self.flush_pending_imports();
            let _ = self.js.run_microtasks();
            self.poll_module_runs();
        }
        self.timings.script_ms += module_started.elapsed().as_millis() as u64;
        self.state.borrow_mut().current_script = None;
        if std::env::var_os("VEYRA_DEBUG_MODULES").is_some() {
            let pending = self
                .module_records
                .get(&key)
                .map(|r| r.borrow().state == ModuleState::Waiting)
                .unwrap_or(false);
            eprintln!(
                "[veyra] module {key} -> {}",
                if pending { "pending" } else { "ok" }
            );
        }
    }

    /// Executes script elements inserted by page code after parsing. A script
    /// loader appends a script and waits for its `load` event before starting
    /// the next dependency, so fetching and evaluating here (rather than at
    /// the next navigation) is required for module/bootstrap graphs.
    /// Moves errors from scripts that ran inside DOM calls (inline scripts
    /// inserted by page code run synchronously) into the page's error log.
    fn drain_script_errors(&mut self) {
        let errs = std::mem::take(&mut self.state.borrow_mut().script_errors);
        self.errors.extend(errs);
    }

    fn run_pending_scripts(&mut self) -> bool {
        self.drain_script_errors();
        let mut any = false;
        loop {
            let pending: Vec<veyra_dom::NodeId> = {
                let mut s = self.state.borrow_mut();
                std::mem::take(&mut s.pending_scripts)
            };
            if pending.is_empty() {
                break;
            }
            for node in pending {
                let already = {
                    let mut s = self.state.borrow_mut();
                    !s.executed_scripts.insert(node)
                };
                if already {
                    continue;
                }
                let (src, ty, inline, nomodule) = {
                    let s = self.state.borrow();
                    let ty = s.doc.attr(node, "type").unwrap_or("").to_ascii_lowercase();
                    let src = s.doc.attr(node, "src").map(|v| s.base.resolve(v));
                    (src, ty, s.doc.text_content(node), s.doc.attr(node, "nomodule").is_some())
                };
                if ty.contains("module") {
                    // Module scripts have their own registry and are handled by
                    // the module loader; evaluating them as classic scripts
                    // would give them the wrong `this` and no imports.
                    continue;
                }
                if nomodule || !is_classic_script_type(&ty) {
                    continue;
                }
                let source = match &src {
                    Some(url) => match self.fetch_script(url) {
                        Ok(source) => source,
                        Err(e) => {
                            self.errors.push(format!("script {url}: {e}"));
                            let _ = fire_event(&mut self.js, &self.state, node, "error", false);
                            continue;
                        }
                    },
                    None => inline,
                };
                if source.trim().is_empty() {
                    if src.is_some() {
                        let _ = fire_event(&mut self.js, &self.state, node, "load", false);
                    }
                    continue;
                }
                self.state.borrow_mut().current_script = Some(node);
                self.state.borrow_mut().script_base = src.as_ref().map(|u| u.to_string());
                // Name the script while its functions are created: without a
                // source every frame in a stack trace reads `[]`.
                let source_name = src
                    .as_ref()
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| format!("inline-script-{}", self.scripts_run));
                self.scripts_run += 1;
                self.js.note_source(&source_name, &source);
                let prev_source = self.js.current_source.replace(source_name);
                let eval_started = Instant::now();
                let result = self.js.eval_script(&source);
                self.timings.script_ms += eval_started.elapsed().as_millis() as u64;
                self.js.current_source = prev_source;
                self.state.borrow_mut().current_script = None;
                // A script that fetched fine fires `load` even when it threw:
                // the exception goes to `window.onerror`, and the element's
                // `error` event means a failed fetch (bundlers reject the
                // chunk on it).
                match result {
                    Ok(_) => {
                        let _ = self.js.run_microtasks();
                    }
                    Err(e) => {
                        let name = src.as_ref().map(|u| u.to_string()).unwrap_or_else(|| "inline".into());
                        self.errors.push(format!(
                            "script error [{}] {}: {} [stack: {}]{}",
                            name,
                            e.kind,
                            e.message,
                            e.stack.join("; "),
                            syntax_excerpt(&source, &e)
                        ));
                        let filename = src.as_ref().map(|u| u.to_string()).unwrap_or_else(|| self.url.to_string());
                        report_exception(&mut self.js, &self.state, &e, &filename);
                    }
                }
                if src.is_some() {
                    let _ = fire_event(&mut self.js, &self.state, node, "load", false);
                }
                any = true;
            }
        }
        any
    }

    /// Source of an external classic script: fetched over the network, or
    /// decoded in place for a `data:` URL (Facebook and Instagram inline
    /// their bootstrap code that way, and the network client rejected the
    /// scheme).
    /// Content of a `blob:` URL made with `URL.createObjectURL` on the page or
    /// in one of its workers.
    fn blob_url_bytes(&mut self, url: &Url) -> Option<Vec<u8>> {
        self.state
            .borrow()
            .blob_urls
            .get(&url.to_string())
            .map(|e| e.bytes)
    }

    fn sw_subresource(
        &self,
        url: &Url,
        method: &str,
        destination: &str,
    ) -> Option<Result<crate::service_worker::SwResponse, String>> {
        let s = self.state.borrow();
        let sw = s.service_workers.clone()?;
        let cid = s.sw_client_id;
        if cid == 0 {
            return None;
        }
        sw.dispatch_client_fetch(
            cid,
            &url.to_string(),
            method,
            &[],
            None,
            "follow",
            "no-cors",
            "same-origin",
            destination,
        )
    }

    fn fetch_script(&mut self, url: &Url) -> Result<String, String> {
        let bytes = if url.scheme == "blob" {
            self.blob_url_bytes(url).ok_or_else(|| "revoked or unknown blob: URL".to_string())?
        } else if url.scheme == "data" {
            veyra_common::util::parse_data_url(&url.to_string())
                .map(|d| d.bytes)
                .ok_or_else(|| "malformed data: URL".to_string())?
        } else if url.scheme == "file" || url.scheme == "chrome-extension" {
            self.local_bytes(url)
                .ok_or_else(|| format!("{} resource not found", url.scheme))?
        } else if let Some(res) = self.sw_subresource(url, "GET", "script") {
            match res {
                Ok(resp) => {
                    if resp.status >= 400 {
                        return Err(format!("HTTP {}", resp.status));
                    }
                    resp.body
                }
                Err(e) => return Err(e),
            }
        } else {
            let resp = self
                .client
                .fetch(Request::get(url.to_string()).kind(ResourceType::Script))
                .map_err(|e| e.to_string())?;
            if resp.status >= 400 {
                return Err(format!("HTTP {}", resp.status));
            }
            resp.body
        };
        if bytes.len() > self.max_script_bytes {
            return Err("script too large".into());
        }
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }

    /// Collects the classic `<script>` elements a load will run, in document
    /// order. Scripts injected by page code go through `run_pending_scripts`.
    fn script_jobs(&self) -> Vec<ScriptJob> {
        let s = self.state.borrow();
        s.doc
            .elements_in_document_order()
            .into_iter()
            .filter(|n| s.doc.tag_name(*n) == "script")
            // A browser runs every script; capping this at 60 silently
            // dropped the tail of large pages (often their hydration code).
            .take(5000)
            // Every module-capable browser skips `nomodule` scripts: they are
            // the legacy polyfill bundles (Next.js ships core-js this way),
            // and running them replaced the native Map/Set with core-js's,
            // which then rejected native instances ("Incompatible receiver").
            .filter(|n| s.doc.attr(*n, "nomodule").is_none())
            .map(|n| {
                let ty = s.doc.attr(n, "type").unwrap_or("").to_ascii_lowercase();
                let src = s.doc.attr(n, "src").map(|v| s.base.resolve(v));
                ScriptJob { node: n, src, ty, inline: s.doc.text_content(n) }
            })
            .collect()
    }

    /// Fetches and evaluates one `<script>` element.
    fn run_script_element(&mut self, job: ScriptJob) {
        let ScriptJob { node: script_node, src, ty, inline } = job;
        if self.extension_page {
            let allowed = src
                .as_ref()
                .map(|u| u.scheme == "chrome-extension" && u.host == self.url.host)
                .unwrap_or(false);
            if !allowed {
                let what = src
                    .as_ref()
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| "inline".into());
                self.extension_errors
                    .push(format!("extension CSP blocked script {what}"));
                return;
            }
        }
            // A parser script that page code already moved (and so ran) when
            // an earlier script re-inserted it must not run twice.
            if !self.state.borrow_mut().executed_scripts.insert(script_node) {
                return;
            }
            if ty.contains("module") {
                return;
            }
            if !is_classic_script_type(&ty) {
                return;
            }
            let source = match &src {
                Some(url) => match self.fetch_script(url) {
                    Ok(source) => source,
                    Err(e) => {
                        self.errors.push(format!("script {url}: {e}"));
                        return;
                    }
                },
                None => inline,
            };
            if source.trim().is_empty() {
                return;
            }
            // Only inline scripts feed the CSS-chunk harvest below. Third-party
            // bundles (Shop Pay's preloads.js) list their own checkout
            // stylesheets, and treating those as page styles leaked checkout
            // resets into the document.
            if src.is_none() && self.script_texts.len() < 80 {
                self.script_texts.push(source.clone());
            }
            self.state.borrow_mut().current_script = Some(script_node);
            self.state.borrow_mut().script_base = src.as_ref().map(|u| u.to_string());
            self.scripts_run += 1;
            let source_name = src
                .as_ref()
                .map(|u| u.to_string())
                .unwrap_or_else(|| format!("inline-script-{}", self.scripts_run));
            self.js.note_source(&source_name, &source);
            self.js.current_source = Some(source_name);
            let debug_scripts = std::env::var("VEYRA_DEBUG_SCRIPTS").is_ok();
            if debug_scripts {
                eprintln!(
                    "SCRIPT {} len={} start={:?}",
                    src.as_ref().map(|u| u.to_string()).unwrap_or_else(|| "inline".into()),
                    source.len(),
                    &source[..source.len().min(60)]
                );
            }
            let script_start = std::time::Instant::now();
            let steps_before = self.js.steps;
            let eval_result = self.js.eval_script(&source);
            self.js.current_source = None;
            crate::bindings::sync_shady_wrappers(&mut self.js, &self.state);
            let script_ms = script_start.elapsed().as_millis();
            self.timings.script_ms += script_ms as u64;
            let script_steps = self.js.steps.saturating_sub(steps_before);
            self.state.borrow_mut().current_script = None;
            if debug_scripts {
                let html_class = {
                    let s = self.state.borrow();
                    s.doc
                        .document_element()
                        .and_then(|n| s.doc.attr(n, "class"))
                        .unwrap_or("")
                        .chars()
                        .take(24)
                        .collect::<String>()
                };
                eprintln!("SCRIPT OK ms={script_ms} steps={script_steps} class={html_class}");
            }
            match eval_result {
                Ok(_) => {
                    let _ = self.js.run_microtasks();
                }
                Err(e) => {
                    let line = e
                        .stack
                        .iter()
                        .find_map(|s| s.strip_prefix("at line "))
                        .and_then(|n| n.parse::<usize>().ok());
                    let label = src.as_ref().map(|u| u.to_string()).unwrap_or_else(|| "inline".into());
                    let offset = e
                        .stack
                        .iter()
                        .find_map(|s| s.strip_prefix("at offset "))
                        .and_then(|n| n.parse::<usize>().ok());
                    let snippet = offset
                        .map(|off| source_excerpt(&source, off))
                        .unwrap_or_default();
                    self.errors.push(format!(
                        "script error [{}:{}] {}: {}{} [stack: {}] [source: {}]",
                        label,
                        line.map(|n| n.to_string()).unwrap_or_else(|| "?".into()),
                        e.kind,
                        e.message,
                        if snippet.is_empty() { String::new() } else { format!(" | {snippet}") },
                        e.stack.join("; "),
                        source.chars().take(70).collect::<String>().replace('\n', " ")
                    ));
                    let filename = src.as_ref().map(|u| u.to_string()).unwrap_or_else(|| self.url.to_string());
                    report_exception(&mut self.js, &self.state, &e, &filename);
                }
            }
            if self.js.output.len() > 0 {
                let mut logs = self.console.borrow_mut();
                for line in self.js.output.drain(..) {
                    if logs.len() < 2000 {
                        logs.push(line);
                    }
                }
            }
    }

    fn finish_load(&mut self) {
        let trace = std::env::var_os("VEYRA_DEBUG_LOAD").is_some();
        let mut stage = std::time::Instant::now();
        let dcl_started = Instant::now();
        {
            let mut s = self.state.borrow_mut();
            s.doc.ready_state = "interactive".into();
        }
        let root = self.state.borrow().doc.root;
        let _ = fire_event(&mut self.js, &self.state, root, "readystatechange", false);
        if let Err(e) = dispatch_event(&mut self.js, &self.state, root, "DOMContentLoaded") {
            self.errors.push(format!("DOMContentLoaded: {e}"));
        }
        // Content scripts run in their own interpreter but share the document.
        // Deliver the event through each world too: callbacks created there are
        // not reliably reached by the page interpreter's dispatch.
        for world in &mut self.extension_worlds {
            if let Err(e) = dispatch_event(&mut world.js, &self.state, root, "DOMContentLoaded") {
                self.errors.push(format!("content DOMContentLoaded: {e}"));
            }
        }
        // `run_at: document_end` scripts run once the document is parsed, just
        // after DOMContentLoaded and before the load event.
        self.run_deferred_content_scripts("document_end");
        self.timings.script_ms += dcl_started.elapsed().as_millis() as u64;
        self.timings.dcl_ms = self.started.elapsed().as_millis() as u64;
        if trace { eprintln!("FINISH dcl ms={} steps={} rss_mb={}", stage.elapsed().as_millis(), self.js.steps, rss_mb()); stage = std::time::Instant::now(); }
        match self.frame_budget {
            Some(budget) => self.pump_for(budget),
            None => self.pump(),
        }
        if trace { eprintln!("FINISH pump1 ms={} steps={} rss_mb={}", stage.elapsed().as_millis(), self.js.steps, rss_mb()); stage = std::time::Instant::now(); }
        {
            let mut s = self.state.borrow_mut();
            s.doc.ready_state = "complete".into();
        }
        let _ = fire_event(&mut self.js, &self.state, root, "readystatechange", false);
        if let Err(e) = fire_event(&mut self.js, &self.state, WINDOW, "load", false) {
            self.errors.push(format!("load: {e}"));
        }
        // `document_idle` scripts follow the load event, as in Chrome.
        self.run_deferred_content_scripts("document_idle");
        let _ = fire_event(&mut self.js, &self.state, WINDOW, "pageshow", false);
        if trace { eprintln!("FINISH load ms={} steps={} rss_mb={}", stage.elapsed().as_millis(), self.js.steps, rss_mb()); stage = std::time::Instant::now(); }
        self.collect_stylesheets();
        self.harvest_css();
        if trace { eprintln!("FINISH css ms={} styles={} rss_mb={}", stage.elapsed().as_millis(), self.state.borrow().net_css.len(), rss_mb()); stage = std::time::Instant::now(); }
        match self.frame_budget {
            Some(budget) => self.pump_for(budget.min(Duration::from_millis(finish_pump_budget_ms()))),
            None => self.pump(),
        }
        if trace { eprintln!("FINISH pump2 ms={} steps={} rss_mb={}", stage.elapsed().as_millis(), self.js.steps, rss_mb()); stage = std::time::Instant::now(); }
        self.rebuild();
        if trace { eprintln!("FINISH rebuild ms={} steps={} rss_mb={}", stage.elapsed().as_millis(), self.js.steps, rss_mb()); }
    }

    pub fn info(&self) -> String {
        let s = self.state.borrow();
        let boxes = self.layout.as_ref().map(|l| count_boxes(&l.root)).unwrap_or(0);
        format!(
            "url: {}\nstatus: {}\ntitle: {}\nviewport: {}x{}\nelements: {}\nlayout boxes: {}\nscripts: {} run, {} modules skipped\nstylesheets: {} network, {} inserted\nimages: {} cached\nerrors: {}\n",
            self.url,
            self.status,
            self.title(),
            self.viewport.w,
            self.viewport.h,
            s.doc.elements_in_document_order().len(),
            boxes,
            self.scripts_run,
            self.modules_skipped,
            s.net_css.len(),
            s.extra_css.len(),
            s.images.len(),
            self.errors.len(),
        )
    }

    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }

    /// Author-level CSS contributed by an extension's `content_scripts.css`.
    /// It is inserted after the page's own sheets, which is enough for the
    /// documented cascade subset; removing an extension does not unwind CSS
    /// already applied to an open document.
    pub fn add_extension_css(&mut self, css: &str) {
        {
            let mut s = self.state.borrow_mut();
            s.extra_css.push(css.to_string());
            // The incremental restyle only re-evaluates existing rules, so an
            // injected sheet needs the full cascade pass to take effect.
            s.mark_sheets_dirty();
        }
        self.rebuild();
    }

    pub fn run_timers_once(&mut self) {
        // One frame's worth of timer work: a page with a busy timer loop gets
        // the rest of its turns on later frames instead of stalling this one.
        let budget = self.frame_budget.unwrap_or(Duration::from_millis(timer_frame_budget_ms()));
        self.pump_for(budget);
    }

    /// Drives the event loop for a span of wall-clock time. Browsers keep
    /// running timers, animation frames, microtasks and observers while a page
    /// is open; sleeping would freeze every scheduled turn and stall any
    /// bootstrap that needs more than one of them.
    pub fn run_event_loop_for(&mut self, duration_ms: u64) {
        let _ = self.run_event_loop_for_timed(duration_ms);
    }

    /// Like `run_event_loop_for`, and also returns the wall and CPU time the
    /// wait spent on event-loop work versus sleeping. The benchmark uses this
    /// to keep fixed settling sleeps out of the active-work numbers.
    pub fn run_event_loop_for_timed(&mut self, duration_ms: u64) -> (f64, f64, f64) {
        let deadline = std::time::Instant::now() + Duration::from_millis(duration_ms);
        let dbg_loop = std::env::var_os("VEYRA_DEBUG_LOOP").is_some();
        let mut loop_work = Duration::ZERO;
        let mut loop_sleep = Duration::ZERO;
        let mut loop_work_cpu_ns = 0u64;
        let mut loop_pumps = 0u64;
        loop {
            let wt = std::time::Instant::now();
            let wc = thread_cpu_ns();
            self.run_timers_once();
            loop_work += wt.elapsed();
            loop_work_cpu_ns += thread_cpu_ns().saturating_sub(wc);
            loop_pumps += 1;
            let now = std::time::Instant::now();
            if now >= deadline {
                if std::env::var_os("VEYRA_DEBUG_LOOP").is_some() {
                    let now_ms = self.js.now_ms();
                    let due = self
                        .js
                        .timers
                        .iter()
                        .map(|t| (t.due - now_ms).round() as i64)
                        .min();
                    eprintln!(
                        "[veyra] loop end pending_timers={} next_due_ms={:?} microtasks={} suspends={} resumes={}",
                        self.js.timers.len(),
                        due,
                        self.js.microtasks.len(),
                        self.js.async_suspends,
                        self.js.async_resumes
                    );
                }
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            let st = std::time::Instant::now();
            std::thread::sleep(remaining.min(Duration::from_millis(2)));
            loop_sleep += st.elapsed();
        }
        if dbg_loop {
            eprintln!("[loop] pumps={loop_pumps} work_ms={} sleep_ms={}", loop_work.as_millis(), loop_sleep.as_millis());
        }
        let pt = std::time::Instant::now();
        let pc = thread_cpu_ns();
        self.pump();
        loop_work += pt.elapsed();
        loop_work_cpu_ns += thread_cpu_ns().saturating_sub(pc);
        (
            loop_work.as_secs_f64() * 1000.0,
            loop_sleep.as_secs_f64() * 1000.0,
            loop_work_cpu_ns as f64 / 1_000_000.0,
        )
    }

    pub fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

fn count_boxes(b: &Option<veyra_layout::LayoutBox>) -> usize {
    fn rec(b: &veyra_layout::LayoutBox) -> usize {
        1 + b.children.iter().map(|c| rec(c)).sum::<usize>()
    }
    b.as_ref().map(rec).unwrap_or(0)
}

/// The page a tab shows after its document panicked the engine:
/// `veyra://source?url=<page>`: fetch the target and show its bytes as
/// escaped plain text in a read-only `<pre>`. A failed fetch still gives a
/// document that says why, because the tab has to show something.
pub(crate) fn source_document(client: &Client, target: &Url) -> String {
    // A non-special scheme keeps `?url=…` in the opaque path, so the query can
    // arrive in `query` or in the tail of `path`.
    let query = target.query.clone().or_else(|| {
        target.path.split_once('?').map(|(_, q)| q.to_string())
    });
    let raw = query
        .as_deref()
        .and_then(|q| q.split('&').find_map(|pair| pair.strip_prefix("url=")))
        .map(veyra_common::util::percent_decode)
        .unwrap_or_else(|| "about:blank".into());
    let body = match veyra_common::Url::parse(&raw) {
        Some(url) if url.scheme == "veyra" || url.scheme == "about" => {
            format!("Source of {raw} is browser chrome, not a document.")
        }
        Some(url) => match client.fetch(Request::get(url.to_string()).kind(ResourceType::Document)) {
            Ok(r) => String::from_utf8_lossy(&r.body).to_string(),
            Err(e) => format!("Could not load {raw}: {e}"),
        },
        None => format!("Not a URL: {raw}"),
    };
    crate::downloads::source_html(&body, &raw)
}

/// `veyra://crashed?url=<page>&reason=<message>`.
fn crashed_html(target: &Url) -> String {
    let mut url = String::new();
    let mut reason = String::new();
    for pair in target.query.as_deref().unwrap_or("").split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = veyra_common::util::percent_decode(&v.replace('+', " "));
        match k {
            "url" => url = v,
            "reason" => reason = v,
            _ => {}
        }
    }
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    format!(
        r#"<!doctype html><html><head><title>Page crashed</title><style>
body {{ font-family: sans-serif; background: #f6f7f9; color: #222; margin: 0; }}
main {{ max-width: 620px; margin: 12vh auto; padding: 0 24px; }}
h1 {{ font-weight: 600; font-size: 28px; }}
code {{ display: block; white-space: pre-wrap; background: #fff; border: 1px solid #ddd; padding: 12px; font-size: 13px; color: #a33; }}
a {{ color: #1a5fd0; }}
</style></head><body><main>
<h1>This page crashed Veyra's engine</h1>
<p>The rest of the browser kept running. You can <a href="{u}">try loading it again</a>, or go back.</p>
<p><small>{u}</small></p>
<code>{r}</code>
</main></body></html>"#,
        u = esc(&url),
        r = esc(&reason)
    )
}

fn newtab_html() -> String {
    r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>New Tab</title>
<style>
*{box-sizing:border-box}
body{margin:0;font-family:Arial,'DejaVu Sans',sans-serif;background:#fff;color:#202124;min-height:100vh;}
.top{position:fixed;top:0;right:18px;width:190px;display:flex;align-items:center;justify-content:flex-end;gap:16px;padding:16px 0;font-size:13px;}
.top a{color:#202124;text-decoration:none;}
.top a:hover{text-decoration:underline;}
.avatar{width:32px;height:32px;border-radius:50%;background:#1a73e8;color:#fff;display:flex;align-items:center;justify-content:center;font-size:14px;font-weight:bold;}
.main{display:flex;flex-direction:column;align-items:center;padding-top:158px;}
.logo{font-size:68px;font-weight:bold;letter-spacing:-3px;line-height:1;margin:0 0 30px;}
.logo span{color:#1a73e8;}
.search{width:584px;max-width:calc(100vw - 48px);height:48px;border:1px solid #dfe1e5;border-radius:24px;background:#fff;box-shadow:0 1px 6px rgba(32,33,36,.18);display:flex;align-items:center;padding:0 16px;}
.search:hover{box-shadow:0 1px 8px rgba(32,33,36,.3);}
.mag{position:relative;width:12px;height:12px;border:2px solid #5f6368;border-radius:50%;margin-right:14px;}
.mag::after{content:'';position:absolute;left:10px;top:10px;width:7px;height:2px;background:#5f6368;transform:rotate(45deg);}
.search input{flex:1;border:0;outline:0;background:transparent;font-family:inherit;font-size:16px;color:#202124;height:100%;}
.search input::placeholder{color:#5f6368;}
.sc{display:flex;align-items:center;justify-content:flex-end;gap:16px;width:56px;}
.mic{position:relative;width:10px;height:14px;border:2px solid #5f6368;border-radius:7px;}
.mic::after{content:'';position:absolute;left:2px;top:15px;width:2px;height:4px;background:#5f6368;}
.lens{position:relative;width:15px;height:15px;border:2px solid #5f6368;border-radius:50%;}
.lens::after{content:'';position:absolute;left:13px;top:13px;width:6px;height:2px;background:#5f6368;transform:rotate(45deg);}
.shortcuts{display:grid;grid-template-columns:repeat(6,112px);gap:8px;margin-top:38px;width:712px;}
.tile{display:flex;flex-direction:column;align-items:center;gap:9px;text-decoration:none;color:#202124;padding:10px 4px 8px;border-radius:10px;}
.tile:hover{background:#f1f3f4;}
.ico{width:48px;height:48px;border-radius:50%;display:flex;align-items:center;justify-content:center;font-size:20px;font-weight:bold;color:#fff;background:#5f6368;}
.label{font-size:12px;line-height:1.25;text-align:center;max-width:104px;}
.yt{background:#ff0000;}
.wiki{background:#000;font-family:Georgia,serif;}
.tw{background:#0ea5e9;}
.rust{background:#b7410e;}
.hn{background:#ff6600;}
.example{background:#5f6368;}
.plus{background:#f1f3f4;color:#5f6368;font-size:28px;font-weight:normal;}
.customize{position:fixed;right:20px;bottom:18px;display:flex;align-items:center;gap:9px;background:#fff;border:1px solid #dadce0;border-radius:20px;padding:8px 14px;font-size:13px;color:#3c4043;box-shadow:0 1px 3px rgba(60,64,67,.22);text-decoration:none;}
.pencil{position:relative;width:14px;height:3px;background:#3c4043;border-radius:2px;transform:rotate(-45deg);}
.pencil::after{content:'';position:absolute;right:-5px;top:0;width:0;height:0;border-left:5px solid #3c4043;border-top:3px solid transparent;border-bottom:3px solid transparent;}
</style></head>
<body>
<div class="top"><a href="https://mail.google.com">Gmail</a><a href="https://images.google.com">Images</a><div class="avatar">V</div></div>
<div class="main">
<div class="logo">Veyra<span>.</span></div>
<form class="search" action="https://www.google.com/search" method="get">
<div class="mag"></div>
<input name="q" type="text" placeholder="Search Veyra or type a URL" autocomplete="off">
<div class="sc"><div class="mic"></div><div class="lens"></div></div>
</form>
<div class="shortcuts">
<a class="tile" href="https://www.youtube.com"><div class="ico yt">▶</div><span class="label">YouTube</span></a>
<a class="tile" href="https://en.wikipedia.org/wiki/Web_browser"><div class="ico wiki">W</div><span class="label">Wikipedia</span></a>
<a class="tile" href="https://tailwindcss.com"><div class="ico tw">T</div><span class="label">Tailwind CSS</span></a>
<a class="tile" href="https://www.rust-lang.org"><div class="ico rust">R</div><span class="label">Rust</span></a>
<a class="tile" href="https://news.ycombinator.com"><div class="ico hn">Y</div><span class="label">Hacker News</span></a>
<a class="tile" href="https://example.com"><div class="ico example">E</div><span class="label">Example.com</span></a>
</div>
</div>
<a class="customize" href="veyra://settings"><div class="pencil"></div>Customize Veyra</a>
<script>
(function(){
  var form=document.querySelector('.search');
  var input=form.querySelector('input');
  function go(){var q=input.value.trim(); if(!q) return; if(q.indexOf('://')>0 || q.indexOf('.')>0 && q.indexOf(' ')<0){location.assign(q.indexOf('://')>0?q:'https://'+q);}else{location.assign('https://www.google.com/search?q='+encodeURIComponent(q));}}
  form.addEventListener('submit',function(e){e.preventDefault();go();});
  input.addEventListener('keydown',function(e){if(e.key==='Enter'){e.preventDefault();go();}});
})();
</script>
</body></html>"#.to_string()
}

fn source_excerpt(source: &str, offset: usize) -> String {
    let offset = offset.min(source.len());
    let mut start = offset.saturating_sub(140);
    while !source.is_char_boundary(start) && start > 0 {
        start -= 1;
    }
    let mut end = (offset + 200).min(source.len());
    while !source.is_char_boundary(end) && end > start {
        end -= 1;
    }
    let before = source[start..offset].replace('\n', " ");
    let after = source[offset..end].replace('\n', " ");
    format!("{}«{}»{}", before.trim(), after.chars().take(1).collect::<String>(), after.chars().skip(1).take(330).collect::<String>())
}

fn file_path(url: &Url) -> PathBuf {
    let decoded = percent_decode(&url.path);
    #[cfg(windows)]
    {
        let trimmed = decoded.trim_start_matches('/');
        return PathBuf::from(trimmed);
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(decoded)
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn guess_mime(path: &std::path::Path, _body: &[u8]) -> String {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8".into(),
        "css" => "text/css; charset=utf-8".into(),
        "js" | "mjs" => "text/javascript; charset=utf-8".into(),
        "png" => "image/png".into(),
        "jpg" | "jpeg" => "image/jpeg".into(),
        "gif" => "image/gif".into(),
        "webp" => "image/webp".into(),
        "svg" => "image/svg+xml".into(),
        other => match veyra_net::guess_mime(&format!("x.{other}")) {
            Some(m) => format!("{m}; charset=utf-8"),
            None => "application/octet-stream".into(),
        },
    }
}

fn extract_css_urls(text: &str) -> Vec<String> {
    let normalized = text.replace("\\u002F", "/").replace("\\u002f", "/");
    let bytes = normalized.as_bytes();
    let mut out = Vec::new();
    let mut search = 0usize;
    while out.len() < 12 {
        let Some(rel) = normalized[search..].find(".css") else { break };
        let end = search + rel + 4;
        // Walk backwards to the nearest quote or whitespace.
        let mut start = search + rel;
        while start > 0 {
            let b = bytes[start - 1];
            if b == b'\'' || b == b'"' || b == b'`' || b == b' ' || b == b'(' || b == b',' {
                break;
            }
            start -= 1;
        }
        if start < end {
            let candidate = &normalized[start..end];
            // Only root-relative and relative chunk paths. A third-party
            // bundle may embed an absolute stylesheet URL for its own iframe
            // or shadow root (Shopify's checkout-web app does this); fetching
            // that as a document stylesheet leaked its global reset into the
            // page and zeroed every `<p>` margin.
            if (candidate.starts_with('/') || candidate.starts_with("./"))
                && !candidate.contains(' ')
                && !candidate.contains('\\')
            {
                out.push(candidate.to_string());
            }
        }
        search = end;
        if search >= normalized.len() {
            break;
        }
    }
    out
}

/// MIME types Chromium shows as escaped text in one `<pre>` instead of parsing
/// as markup. HTML, XHTML, SVG and XML keep a real parser (or none).
fn is_text_document(ctype: &str) -> bool {
    !ctype.is_empty()
        && !matches!(
            ctype,
            "text/html" | "application/xhtml+xml" | "image/svg+xml" | "application/xml" | "text/xml"
        )
        && !ctype.starts_with("image/")
        && !ctype.ends_with("+xml")
}

fn error_page(url: &Url, message: &str) -> String {
    format!(
        "<!doctype html><html><head><title>Cannot reach {}</title><style>body{{font-family:sans-serif;background:#14161a;color:#e6e8eb;padding:48px;}}h1{{font-size:28px;}}code{{background:#23262d;padding:4px 8px;border-radius:6px;}}pre{{background:#23262d;padding:20px;border-radius:10px;overflow:auto;}}</style></head><body><h1>This page could not be loaded</h1><p><code>{}</code></p><pre>{}</pre><p>Check the address, your network connection, or the server's TLS certificate.</p></body></html>",
        escape_html(&url.to_string()),
        escape_html(&url.to_string()),
        escape_html(message)
    )
}

/// Wall-clock budget for one image-loading pass.
fn image_budget_ms() -> u128 {
    std::env::var("VEYRA_IMAGE_BUDGET_MS")
        .ok()
        .and_then(|v| v.parse::<u128>().ok())
        .unwrap_or(1200)
}

/// How long one load-time pump may spend running timers and observers.
fn finish_pump_budget_ms() -> u64 {
    std::env::var("VEYRA_PUMP_BUDGET_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(300)
}

/// How long one animation frame may spend running page timers.
/// The preload scanner: starts the parser-blocking stylesheets and classic
/// scripts of a freshly parsed document on worker threads, so the loader's
/// own fetches of them (still in document order) find the bytes already in
/// flight. Only requests the loader makes as plain GETs are started.
fn prefetch_subresources(client: &Arc<Client>, s: &DomState, opts: &LoadOptions) {
    if std::env::var_os("VEYRA_NO_PREFETCH").is_some() {
        return;
    }
    let mut css = Vec::new();
    let mut js = Vec::new();
    for n in s.doc.elements_in_document_order() {
        let tag = s.doc.tag_name(n);
        let wanted = match tag {
            "link" => {
                let rel = s.doc.attr(n, "rel").unwrap_or("").to_ascii_lowercase();
                let media = s.doc.attr(n, "media").unwrap_or("");
                rel.split_whitespace().any(|r| r == "stylesheet")
                    && s.doc.attr(n, "crossorigin").is_none()
                    && (media.is_empty()
                        || crate::style_api::media_matches(media, opts.viewport, false)
                        || s.doc.attr(n, "onload").is_some())
            }
            "script" => {
                let ty = s.doc.attr(n, "type").unwrap_or("").trim().to_ascii_lowercase();
                // The loader fetches classic and module scripts alike as
                // plain GETs, so both can be started early.
                opts.scripts
                    && (is_classic_script_type(&ty) || ty == "module")
                    && s.doc.attr(n, "nomodule").is_none()
            }
            _ => false,
        };
        if !wanted {
            continue;
        }
        let Some(href) = s.doc.attr(n, if tag == "link" { "href" } else { "src" }) else {
            continue;
        };
        let url = s.base.resolve(href);
        if !matches!(url.scheme.as_str(), "http" | "https") {
            continue;
        }
        if tag == "link" { css.push(url.to_string()) } else { js.push(url.to_string()) }
    }
    if !css.is_empty() {
        client.prefetch(css, ResourceType::StyleSheet);
    }
    if !js.is_empty() {
        client.prefetch(js, ResourceType::Script);
    }
}

fn timer_frame_budget_ms() -> u64 {
    std::env::var("VEYRA_FRAME_BUDGET_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60)
}

/// Identity of one `@font-face` source. A file may back several families and
/// several weight ranges (Primer points its whole family set at one file), so a
/// URL is not a face: two rules are only the same face when family, weight and
/// style agree as well.
fn font_face_key(family: &str, weight: u16, italic: bool, src: &str) -> String {
    format!(
        "{}|{}|{}|{}",
        family.trim().trim_matches('"').trim_matches('\'').trim().to_ascii_lowercase(),
        weight,
        italic,
        src
    )
}

/// Budget for one image step of an interactive load. Frames stay short so the
/// window keeps painting while a page with hundreds of images fills in.
fn image_step_budget_ms() -> u128 {
    std::env::var("VEYRA_IMAGE_STEP_MS")
        .ok()
        .and_then(|v| v.parse::<u128>().ok())
        .unwrap_or(120)
}

/// Resolves `line-height: normal` to the font's own metrics, once styles are
/// final and the page's fonts are loaded. The cascade cannot do this: it has
/// no font data, so it stores a 1.2 placeholder. Chromium's normal line box is
/// the font's integer-rounded ascent and descent (DejaVu Sans 16px is 15 + 4 =
/// 19px, not 19.2), and that 0.2px per line is what accumulated into a
/// one-screen drift on Dan Luu, NPR and Bootstrap.
fn add_style_font_faces(
    style: &veyra_css::ComputedStyle,
    used: &mut HashSet<(String, bool, u16)>,
) {
    let italic = style.font_style != veyra_css::style::FontStyle::Normal;
    for family in style.font_family.split(',') {
        let name = family
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim()
            .to_ascii_lowercase();
        if !name.is_empty() {
            used.insert((name, italic, style.font_weight));
        }
    }
}

fn resolve_normal_line_heights_cached(
    styles: &mut veyra_css::StyleEngine,
    fonts: &dyn TextMeasure,
    resolved: &mut HashMap<NodeId, Rc<veyra_css::ComputedStyle>>,
    resolved_pseudos: &mut HashMap<(NodeId, veyra_css::cascade::PseudoElement), Rc<veyra_css::ComputedStyle>>,
    fonts_changed: bool,
    scans: &mut u64,
) {
    let mut intern_map: HashMap<u64, Vec<Rc<veyra_css::ComputedStyle>>> = HashMap::new();
    let intern = |map: &mut HashMap<u64, Vec<Rc<veyra_css::ComputedStyle>>>, st: Rc<veyra_css::ComputedStyle>| -> Rc<veyra_css::ComputedStyle> {
        let h = st.fingerprint();
        let bucket = map.entry(h).or_default();
        for e in bucket.iter() { if **e == *st { return e.clone(); } }
        bucket.push(st.clone());
        st
    };
    let resolve = |style: &mut Rc<veyra_css::ComputedStyle>| {
        if !style.line_height_normal {
            return;
        }
        let used = fonts.metrics(&FontSpec::from_style(style)).normal_line_height();
        if (used - style.line_height).abs() > 0.01 {
            Rc::make_mut(style).line_height = used;
        }
    };
    let (all_changed, changed_nodes, changed_pseudos) = styles.take_style_changes();
    if fonts_changed {
        resolved.clear();
        resolved_pseudos.clear();
    }
    if fonts_changed || all_changed {
        for (node, style) in styles.styles.iter_mut() {
            *scans += 1;
            if resolved.get(node).is_some_and(|old| Rc::ptr_eq(old, style)) {
                continue;
            }
            resolve(style);
            *style = intern(&mut intern_map, style.clone());
            resolved.insert(*node, style.clone());
        }
        for ((node, pe), style) in styles.pseudo.iter_mut() {
            *scans += 1;
            if resolved_pseudos
                .get(&(*node, *pe))
                .is_some_and(|old| Rc::ptr_eq(old, style))
            {
                continue;
            }
            resolve(style);
            *style = intern(&mut intern_map, style.clone());
            resolved_pseudos.insert((*node, *pe), style.clone());
        }
    } else {
        for &node in &changed_nodes {
            *scans += 1;
            let Some(style) = styles.styles.get_mut(&node) else { continue };
            if resolved.get(&node).is_some_and(|old| Rc::ptr_eq(old, style)) {
                continue;
            }
            resolve(style);
            *style = intern(&mut intern_map, style.clone());
            resolved.insert(node, style.clone());
        }
        for &key in &changed_pseudos {
            *scans += 1;
            let Some(style) = styles.pseudo.get_mut(&key) else { continue };
            if resolved_pseudos
                .get(&key)
                .is_some_and(|old| Rc::ptr_eq(old, style))
            {
                continue;
            }
            resolve(style);
            *style = intern(&mut intern_map, style.clone());
            resolved_pseudos.insert(key, style.clone());
        }
    }
    styles.recycle_style_changes(changed_nodes, changed_pseudos);
}

/// Collects the `background-image` URL of every box in the tree. These are
/// painted from computed style, so nothing else ever requests them.
fn collect_background_urls(b: &veyra_layout::LayoutBox, out: &mut Vec<Url>) {
    for layer in &b.style.background_layers {
        if let Some(url) = &layer.image {
            out.push(url.clone());
        }
    }
    if let Some(url) = &b.style.mask_image {
        out.push(url.clone());
    }
    for child in &b.children {
        collect_background_urls(child, out);
    }
}

#[cfg(test)]
mod font_face_tests {
    use super::{extract_css_urls, font_face_key};

    #[test]
    fn one_file_may_back_several_faces() {
        let src = "https://example.test/font.woff2";
        // Four `@font-face` rules pointing at one file, as Primer does.
        assert_ne!(font_face_key("B1", 200, false, src), font_face_key("B2", 200, false, src));
        // One family, several weight ranges.
        assert_ne!(font_face_key("Mona Sans", 400, false, src), font_face_key("Mona Sans", 700, false, src));
        // Same family and weight, italic and upright.
        assert_ne!(font_face_key("Mona Sans", 400, false, src), font_face_key("Mona Sans", 400, true, src));
    }

    #[test]
    fn css_harvest_keeps_page_chunks_and_drops_embedded_app_sheets() {
        let script = r#"
            const a = "/_next/static/css/app.css";
            const b = "./assets/site.css";
            const checkout = "https://cdn.example/assets/checkout-web/app.css";
        "#;
        let urls = extract_css_urls(script);
        assert!(urls.iter().any(|u| u == "/_next/static/css/app.css"), "{urls:?}");
        assert!(urls.iter().any(|u| u == "./assets/site.css"), "{urls:?}");
        assert!(!urls.iter().any(|u| u.starts_with("https://")), "{urls:?}");
    }

    #[test]
    fn the_same_face_collapses() {
        let src = "https://example.test/font.woff2";
        assert_eq!(
            font_face_key("Mona Sans", 400, false, src),
            font_face_key("  \"mona sans\" ", 400, false, src),
            "case, quoting and padding do not make a new face"
        );
        // Different sources are different faces even for the same descriptor.
        assert_ne!(
            font_face_key("Mona Sans", 400, false, src),
            font_face_key("Mona Sans", 400, false, "https://example.test/other.woff2")
        );
    }
}

/// A key press as the window reports it, in DOM `KeyboardEvent` terms.
#[derive(Debug, Clone, Default)]
pub struct KeyInput {
    /// `KeyboardEvent.key`: "Enter", "ArrowLeft", "a", ...
    pub key: String,
    /// `KeyboardEvent.code`: "Enter", "ArrowLeft", "KeyA", ...
    pub code: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Auto-repeat from a held key.
    pub repeat: bool,
}

/// `KeyboardEvent.code` for a typed character on a US layout, which is what
/// the physical-key code means.
/// Word boundaries around a caret in a field's text (double-click).
fn field_word_bounds(text: &str, caret: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n == 0 {
        return (0, 0);
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '\'';
    let mut i = caret.min(n.saturating_sub(1));
    if i + 1 < n && !is_word(chars[i]) && is_word(chars[i + 1]) {
        i += 1;
    }
    let word = is_word(chars[i]);
    let mut a = i;
    while a > 0 {
        let c = chars[a - 1];
        if (is_word(c) && word) || (!is_word(c) && !word && c.is_whitespace() == chars[i].is_whitespace() && !c.is_whitespace()) {
            a -= 1;
        } else {
            break;
        }
    }
    let mut b = i + 1;
    while b < n {
        let c = chars[b];
        if (is_word(c) && word) || (!is_word(c) && !word && c.is_whitespace() == chars[i].is_whitespace() && !c.is_whitespace()) {
            b += 1;
        } else {
            break;
        }
    }
    (a, b)
}

/// The logical line around a caret in a field's text (triple-click).
fn field_line_bounds(text: &str, caret: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let c = caret.min(n);
    let mut a = c;
    while a > 0 && chars[a - 1] != '\n' {
        a -= 1;
    }
    let mut b = c;
    while b < n && chars[b] != '\n' {
        b += 1;
    }
    (a, b)
}

pub fn key_code_for(ch: char) -> String {
    match ch {
        'a'..='z' | 'A'..='Z' => format!("Key{}", ch.to_ascii_uppercase()),
        '0'..='9' => format!("Digit{ch}"),
        ' ' => "Space".into(),
        '-' | '_' => "Minus".into(),
        '=' | '+' => "Equal".into(),
        '[' | '{' => "BracketLeft".into(),
        ']' | '}' => "BracketRight".into(),
        '\\' | '|' => "Backslash".into(),
        ';' | ':' => "Semicolon".into(),
        '\'' | '"' => "Quote".into(),
        ',' | '<' => "Comma".into(),
        '.' | '>' => "Period".into(),
        '/' | '?' => "Slash".into(),
        '`' | '~' => "Backquote".into(),
        _ => String::new(),
    }
}

/// Updates the value a form control's layout box paints, in place.
fn set_form_value(b: &mut LayoutBox, node: veyra_dom::NodeId, value: &str) -> bool {
    if b.node == Some(node) {
        if let Some(form) = b.form.as_mut() {
            form.value = value.to_string();
            return true;
        }
    }
    b.children.iter_mut().any(|c| set_form_value(c, node, value))
}

/// Whether a `<script type>` names classic JavaScript (HTML §4.12.1.1's
/// JavaScript MIME type essence match; parameters such as `charset` are
/// ignored, and an empty type means JavaScript).
pub(crate) fn is_classic_script_type(ty: &str) -> bool {
    let essence = ty.split(';').next().unwrap_or("").trim();
    matches!(
        essence,
        "" | "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// For a SyntaxError, the source around the reported offset, so a parser gap
/// can be read straight off the page's error list.
fn syntax_excerpt(source: &str, e: &veyra_js::JsError) -> String {
    if e.kind != "SyntaxError" {
        return String::new();
    }
    let text = format!("{} {}", e.message, e.stack.join(" "));
    let Some(at) = text.find("offset ") else { return String::new() };
    let digits: String = text[at + 7..].chars().take_while(|c| c.is_ascii_digit()).collect();
    let Ok(off) = digits.parse::<usize>() else { return String::new() };
    let start = off.saturating_sub(80);
    let excerpt: String = source.chars().skip(start).take(160).collect();
    format!(" [near: {excerpt:?}]")
}

/// Resident memory in MB, for the VEYRA_DEBUG_LOAD trace (Linux only).
pub(crate) fn rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
        })
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}
