#![recursion_limit = "512"]
//! One page's load and scroll cost, printed as a single JSON line.
//!
//!   cargo run --release -p veyra-engine --example perf_page -- \
//!     <url> [--width=1024 --height=768 --wait=6000 --frames=48]
//!
//! The load phases come from `Page::timings`, so they are the engine's own
//! fetch/parse/style/layout/paint measurements rather than wall clock around
//! the whole process. The scroll loop does exactly what the window does for
//! one frame: run due timers, move one wheel notch (120 px), repaint. The
//! reported percentiles are over those frame times.
//!
//! Settings are deliberately fixed so runs are comparable: one fresh process
//! per page (cold caches), the same `--wait` as the compatibility sweep, whole
//! pixel scroll offsets, and a bounce between the top and the bottom of the
//! document rather than a jump back to the top.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use veyra_common::{Point, Size};
use veyra_engine::{LoadOptions, Page};

/// Counting allocator for `--alloc`: allocation churn is otherwise invisible
/// without a profiler, and this machine has none. It only counts while the
/// flag is on, and the two atomics per allocation slow the run down, so read
/// the counts from an `--alloc` run and the timings from a normal one.
struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static COUNTING: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc(layout);
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc_zeroed(layout);
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = System.realloc(ptr, layout, new_size);
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            if new_size > layout.size() {
                ALLOC_BYTES.fetch_add((new_size - layout.size()) as u64, Ordering::Relaxed);
            }
        }
        p
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn alloc_counts() -> (u64, u64) {
    (ALLOCS.load(Ordering::Relaxed), ALLOC_BYTES.load(Ordering::Relaxed))
}

fn arg(name: &str, fallback: f64) -> f64 {
    let prefix = format!("--{name}=");
    std::env::args()
        .find_map(|a| a.strip_prefix(&prefix).and_then(|v| v.parse().ok()))
        .unwrap_or(fallback)
}

/// User and system CPU ticks for this process from `/proc/self/stat` (fields
/// 14 and 15). This is the user+system time the harness reports beside wall
/// time; Linux counts it in 100 Hz ticks (10 ms).
fn proc_cpu_ticks() -> (u64, u64) {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return (0, 0);
    };
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let user = fields.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let sys = fields.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    (user, sys)
}

/// CPU nanoseconds used by the current engine thread, excluding sleep. This
/// is the clock the phase counters use; CLOCK_THREAD_CPUTIME_ID is 3 on Linux.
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

fn ns_ms(ns: u64) -> f64 {
    (ns as f64 / 1_000_000.0 * 10.0).round() / 10.0
}

fn rss_kb(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            if let Some(kb) = rest.split_whitespace().next() {
                return kb.parse().unwrap_or(0);
            }
        }
    }
    0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() as f64 - 1.0) * p / 100.0).round() as usize;
    sorted[index]
}

/// Reports whether a YouTube watch page has finished hydrating: the metadata
/// element exists with real text and the recommendation list has items. A
/// skeleton page has the element shell but zero metadata text and no
/// recommendations, so it must not be measured as a settled load.
const SETTLE_PROBE_JS: &str = "(()=>{const watch=location.href.indexOf('youtube.com/watch')>=0;if(!watch)return JSON.stringify({settled:true,watch:false});const m=document.querySelector('ytd-watch-metadata');const mt=m?((m.innerText||m.textContent||'').trim().length):0;const recs=document.querySelectorAll('ytd-compact-video-renderer').length+document.querySelectorAll('yt-lockup-view-model').length;return JSON.stringify({settled:!!m&&mt>100,watch:true,meta:!!m,metaText:mt,recs:recs,elements:document.querySelectorAll('*').length});})()";

fn probe(url: &str, viewport: Size, wait_ms: u64, frames: usize) -> String {
    COUNTING.store(std::env::args().any(|a| a == "--alloc"), Ordering::Relaxed);
    let (proc_user_start, proc_sys_start) = proc_cpu_ticks();
    let thread_load_start = thread_cpu_ns();
    let load_started = Instant::now();
    let mut page = Page::load(
        url,
        LoadOptions {
            viewport,
            scripts: true,
            max_script_bytes: 64_000_000,
            ..LoadOptions::default()
        },
    );
    // Load finished. Paint before the settle window so "navigation to first
    // paint" is the page's own boot cost, not the fixed wait.
    let load_only_ms = load_started.elapsed().as_secs_f64() * 1000.0;
    let load_cpu_ms = ns_ms(thread_cpu_ns().saturating_sub(thread_load_start));
    let (allocs_load, bytes_load) = alloc_counts();
    let (proc_user_before_wait, proc_sys_before_wait) = proc_cpu_ticks();
    // `Page::load` has already pumped the document to completion; the wait is
    // the same settling window the screenshot sweep uses, so timers, modules
    // and late layout see the same amount of page time. Keep its sleep and
    // CPU out of the active work figures and report them on their own.
    let wait_started = Instant::now();
    let wait_thread_cpu_start = thread_cpu_ns();
    let mut settle_work_wall_ms = 0.0;
    let mut wait_sleep_wall_ms = 0.0;
    let mut settle_work_cpu_ms = 0.0;
    let settle_timeout_ms = arg("settle-timeout", 90_000.0) as u64;
    let mut settled = true;
    let mut settle_ms = 0.0;
    let mut settle_probe = String::new();
    if url.contains("youtube.com/watch") {
        // Wait for hydration to finish before taking any measurement. The
        // old fixed window could end on the skeleton; a settled run must have
        // metadata text and recommendations in the DOM.
        loop {
            settle_probe = page.run_js(SETTLE_PROBE_JS).unwrap_or_else(|e| format!("probe error: {e}"));
            if settle_probe.contains("\"settled\":true") {
                break;
            }
            let elapsed = wait_started.elapsed().as_millis() as u64;
            if elapsed >= settle_timeout_ms {
                settled = false;
                break;
            }
            let slice = 500u64.min(settle_timeout_ms - elapsed);
            let (work_wall, sleep_wall, work_cpu) = page.run_event_loop_for_timed(slice);
            settle_work_wall_ms += work_wall;
            wait_sleep_wall_ms += sleep_wall;
            settle_work_cpu_ms += work_cpu;
        }
        settle_ms = wait_started.elapsed().as_secs_f64() * 1000.0;
    } else if wait_ms > 0 {
        let (work_wall, sleep_wall, work_cpu) = page.run_event_loop_for_timed(wait_ms);
        settle_work_wall_ms = work_wall;
        wait_sleep_wall_ms = sleep_wall;
        settle_work_cpu_ms = work_cpu;
    }
    let wait_wall_ms = wait_started.elapsed().as_secs_f64() * 1000.0;
    if settle_ms == 0.0 && wait_ms > 0 && !url.contains("youtube.com/watch") {
        settle_ms = wait_wall_ms;
    }
    let wait_cpu_ms = ns_ms(thread_cpu_ns().saturating_sub(wait_thread_cpu_start));
    let (proc_user_after_wait, proc_sys_after_wait) = proc_cpu_ticks();
    let (allocs_settle, _) = alloc_counts();
    // Scroll the way the browser window does: with its frame budget set,
    // images that scroll into view are fetched on worker threads and decoded
    // when they arrive. Without it every lazy image was downloaded inside the
    // frame, and GridByExample/Dawn product measured 2.6 s scroll frames the
    // window never shows. `--sync-images` keeps the old batch behaviour.
    if !std::env::args().any(|a| a == "--sync-images") {
        page.set_frame_budget(Some(std::time::Duration::from_millis(300)));
    }

    let t = Instant::now();
    let first_thread_start = thread_cpu_ns();
    let paint_cpu_before_first = page.timings.paint_cpu_ns;
    page.paint();
    let first_paint_ms = t.elapsed().as_secs_f64() * 1000.0;
    let first_paint_cpu_ms = ns_ms(page.timings.paint_cpu_ns.saturating_sub(paint_cpu_before_first));
    let first_paint_thread_cpu_ms = ns_ms(thread_cpu_ns().saturating_sub(first_thread_start));
    let nav_to_first_paint_ms = load_only_ms + first_paint_ms;

    // Optional row-cache geometry check: compare the whole held layout tree
    // against a fresh full layout of the same document (empty row cache).
    // `--rowmut=1` also inserts a row in the middle of testsite's table and
    // removes a later row, checking the boxes after each change.
    if arg("rowmut", 0.0) > 0.0 {
        let js_insert = "(()=>{const tb=document.querySelector('#results tbody');if(!tb)return 'no tbody';const rows=tb.children;const mid=Math.max(2,Math.floor(rows.length/2));const src=rows[mid];const c=src.cloneNode(true);const th=c.querySelector('th');if(th)th.textContent='Inserted middle';tb.insertBefore(c,src);return rows.length})()";
        let t0 = (page.timings.subtree_layouts, page.timings.full_layouts);
        if let Err(e) = page.run_js(js_insert) {
            eprintln!("ROWCHECK insert js error {e}");
        }
        page.paint();
        eprintln!(
            "ROWCHECK stage=insert subtree_added={} full_added={} {}",
            page.timings.subtree_layouts - t0.0,
            page.timings.full_layouts - t0.1,
            page.box_check()
        );
        let js_remove = "(()=>{const tb=document.querySelector('#results tbody');if(!tb)return 'no tbody';const rows=tb.children;const i=Math.min(rows.length-1,Math.floor(rows.length/2)+7);rows[i].remove();return rows.length})()";
        let t1 = (page.timings.subtree_layouts, page.timings.full_layouts);
        if let Err(e) = page.run_js(js_remove) {
            eprintln!("ROWCHECK remove js error {e}");
        }
        page.paint();
        eprintln!(
            "ROWCHECK stage=remove subtree_added={} full_added={} {}",
            page.timings.subtree_layouts - t1.0,
            page.timings.full_layouts - t1.1,
            page.box_check()
        );
    }
    if arg("boxcheck", 0.0) > 0.0 {
        eprintln!("ROWCHECK stage=settle {}", page.box_check());
    }
    // Optional bottom check: scroll to the end, compare the held frame with a
    // full repaint, and read the document scroll height and last row position.
    if arg("bottomcheck", 0.0) > 0.0 {
        let max = page.max_scroll();
        page.set_scroll(Point::new(0.0, max.y));
        page.paint();
        let cached = page.paint().pixels.clone();
        page.invalidate_paint();
        let full = page.paint().pixels.clone();
        let diff = cached.iter().zip(&full).filter(|(a, b)| a != b).count();
        let js = "(()=>{const r=document.querySelector('footer')||document.body.lastElementChild;const b=r?r.getBoundingClientRect():null;return JSON.stringify({scrollH:document.documentElement.scrollHeight,innerH:window.innerHeight,scrollY:window.scrollY,lastTag:r?r.tagName:null,lastBottom:b?Math.round(b.bottom):null,lastTop:b?Math.round(b.top):null,rootH:Math.round(document.documentElement.getBoundingClientRect().height)})})()";
        let info = page.run_js(js).unwrap_or_else(|e| format!("js error {e}"));
        eprintln!(
            "BOTTOMCHECK max_scroll_y={:.2} differing_bytes={} info={}",
            max.y, diff, info
        );
    }
    let scroll_max = page.max_scroll();
    let frames = frames.max(1);
    let mut frame_times = Vec::with_capacity(frames);
    let mut timer_times = Vec::with_capacity(frames);
    let mut paint_times = Vec::with_capacity(frames);
    let mut y = 0.0f32;
    let mut down = true;
    let scroll_started = Instant::now();
    let scroll_thread_start = thread_cpu_ns();
    let scroll_paint_cpu_start = page.timings.paint_cpu_ns;
    for _ in 0..frames {
        let t = Instant::now();
        page.run_timers_once();
        timer_times.push(t.elapsed().as_secs_f64() * 1000.0);
        if scroll_max.y > 0.0 {
            if down {
                y = (y + 120.0).min(scroll_max.y.floor());
                if y >= scroll_max.y.floor() {
                    down = false;
                }
            } else {
                y = (y - 120.0).max(0.0);
                if y <= 0.0 {
                    down = true;
                }
            }
            page.set_scroll(Point::new(0.0, y));
        }
        let p = Instant::now();
        page.paint();
        paint_times.push(p.elapsed().as_secs_f64() * 1000.0);
        frame_times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let scroll_wall_ms = scroll_started.elapsed().as_secs_f64() * 1000.0;
    let scroll_cpu_ms = ns_ms(thread_cpu_ns().saturating_sub(scroll_thread_start));
    let scroll_paint_cpu_ms = ns_ms(page.timings.paint_cpu_ns.saturating_sub(scroll_paint_cpu_start));
    let measured_timings = page.timings;
    // Optional scroll-damage check: after each incremental scroll frame the
    // frame must be byte-identical to a full repaint at the same offset.
    // `--scrollcheck=N` reports the worst differing-pixel count over N steps.
    let check_steps = arg("scrollcheck", 0.0) as usize;
    let mut scroll_check_maxdiff = 0usize;
    if check_steps > 0 {
        page.set_scroll(Point::new(0.0, 0.0));
        page.paint();
        let mut y = 0.0f32;
        let mut down = true;
        let mut checked = 0usize;
        for _ in 0..check_steps {
            if scroll_max.y <= 0.0 {
                break;
            }
            // Move one wheel notch the way a window frame does, so scroll
            // handlers (testsite's log line) run between the two frames, then
            // compare the incremental frame at this position with a full
            // repaint.
            if down {
                y = (y + 120.0).min(scroll_max.y.floor());
                if y >= scroll_max.y.floor() {
                    down = false;
                }
            } else {
                y = (y - 120.0).max(0.0);
                if y <= 0.0 {
                    down = true;
                }
            }
            page.set_scroll(Point::new(0.0, y));
            page.run_timers_once();
            let incremental = page.paint().pixels.clone();
            page.invalidate_paint();
            let full = page.paint().pixels.clone();
            let differing = incremental.iter().zip(full.iter()).filter(|(a, b)| a != b).count();
            checked += 1;
            if std::env::var_os("VEYRA_DEBUG_SCROLLCHECK").is_some() {
                eprintln!("SCROLLCHECK step={checked} y={y} differing_bytes={differing}");
            }
            if differing > 0 && std::env::var_os("VEYRA_DEBUG_SCROLLCHECK").is_some() {
                let coords: Vec<String> = incremental
                    .chunks_exact(4)
                    .zip(full.chunks_exact(4))
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .take(6)
                    .map(|(i, _)| format!("({},{})", i % viewport.w as usize, i / viewport.w as usize))
                    .collect();
                eprintln!("SCROLLCHECK y={y} differing_bytes={differing} first={coords:?}");
            }
            scroll_check_maxdiff = scroll_check_maxdiff.max(differing);
        }
        if std::env::var_os("VEYRA_DEBUG_SCROLLCHECK").is_some() {
            eprintln!("SCROLLCHECK done positions={checked} maxdiff={scroll_check_maxdiff}");
        }
    }
    if let Some(at) = std::env::args().find_map(|a| a.strip_prefix("--at=").map(|s| s.to_string())) {
        let (x, y) = at.split_once(',').unwrap_or(("0", "0"));
        let js = format!(
            "(()=>{{const es=document.elementsFromPoint({x},{y});return es.slice(0,4).map(e=>e.tagName+'#'+e.id+'.'+(e.className||'')).join(' | ')}})()"
        );
        match page.run_js(&js) {
            Ok(v) => eprintln!("AT {at}: {v}"),
            Err(e) => eprintln!("AT {at}: error {e}"),
        }
    }
    // Optional paint check: the frame the engine is holding (possibly repaired
    // from rebuild damage) must be byte-identical to an invalidated full paint.
    let mut paint_check_diff = 0usize;
    if arg("paintcheck", 0.0) > 0.0 {
        if std::env::var_os("VEYRA_DEBUG_SCROLLCHECK").is_some() {
            eprintln!(
                "PAINTCHECK start scroll={:?} damage_paints={} paints={}",
                page.scroll(),
                page.timings.damage_paints,
                page.timings.paints
            );
        }
        let cached = page.paint().pixels.clone();
        page.invalidate_paint();
        let full = page.paint().pixels.clone();
        paint_check_diff = cached.iter().zip(&full).filter(|(a, b)| a != b).count();
        // A second invalidated paint distinguishes damage under-repair (the
        // two full frames match) from page state that changed between the
        // paints (they differ again).
        page.invalidate_paint();
        let full2 = page.paint().pixels.clone();
        let repeat = full.iter().zip(&full2).filter(|(a, b)| a != b).count();
        if repeat > 0 {
            eprintln!("PAINTCHECK second full paint differs by {repeat} bytes");
        }
        if paint_check_diff > 0 && std::env::var_os("VEYRA_DEBUG_SCROLLCHECK").is_some() {
            let coords: Vec<String> = cached
                .chunks_exact(4)
                .zip(full.chunks_exact(4))
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .take(6)
                .map(|(i, _)| format!("({},{})", i % viewport.w as usize, i / viewport.w as usize))
                .collect();
            let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
            for (i, (a, b)) in cached.chunks_exact(4).zip(full.chunks_exact(4)).enumerate() {
                if a != b {
                    let (x, y) = (i % viewport.w as usize, i / viewport.w as usize);
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
            eprintln!(
                "PAINTCHECK differing_bytes={paint_check_diff} bbox=({x0},{y0})-({x1},{y1}) first={coords:?}"
            );
        }
    }
    // One-band-at-a-time cost: no timers, no bounce, just successive 120 px
    // scrolls, so the number describes the incremental band paint a user sees
    // while reading down a long table rather than a mix with scroll-up.
    let band_steps = arg("bandtimes", 0.0) as usize;
    let mut band_times = Vec::new();
    if band_steps > 0 && scroll_max.y > 0.0 {
        page.set_scroll(Point::new(0.0, 0.0));
        page.paint();
        let mut by = 0.0f32;
        for _ in 0..band_steps {
            by = (by + 120.0).min(scroll_max.y.floor());
            page.set_scroll(Point::new(0.0, by));
            let p = Instant::now();
            page.paint();
            band_times.push(p.elapsed().as_secs_f64() * 1000.0);
            if by >= scroll_max.y.floor() {
                break;
            }
        }
        band_times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    }
    // Style/layout/paint counters keep accumulating during the scroll loop,
    // so read the final values, not the snapshot taken when the load ended.
    let (allocs_end, bytes_end) = alloc_counts();
    let (proc_user_end, proc_sys_end) = proc_cpu_ticks();
    // Process CPU of active work only: the wait window is measured and
    // reported on its own, so its ticks are subtracted from the active total.
    let active_user_ticks = proc_user_before_wait.saturating_sub(proc_user_start)
        + proc_user_end.saturating_sub(proc_user_after_wait);
    let active_sys_ticks = proc_sys_before_wait.saturating_sub(proc_sys_start)
        + proc_sys_end.saturating_sub(proc_sys_after_wait);
    let wait_user_ticks = proc_user_after_wait.saturating_sub(proc_user_before_wait);
    let wait_sys_ticks = proc_sys_after_wait.saturating_sub(proc_sys_before_wait);
    let proc_user_ms = active_user_ticks as f64 * 10.0;
    let proc_sys_ms = active_sys_ticks as f64 * 10.0;
    let wait_proc_cpu_ms = (wait_user_ticks + wait_sys_ticks) as f64 * 10.0;
    let timings = measured_timings;
    let work_wall_ms = load_only_ms + settle_work_wall_ms + first_paint_ms + scroll_wall_ms;
    let work_cpu_ms = load_cpu_ms + settle_work_cpu_ms + first_paint_thread_cpu_ms + scroll_cpu_ms;
    frame_times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    timer_times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    paint_times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let elements = {
        let s = page.state.borrow();
        s.doc.elements_in_document_order().len()
    };
    let (
        full_restyles,
        subtree_restyles,
        full_restyle_ms,
        subtree_restyle_ms,
        restyled_elements,
        restyled_elements_max,
        restyled_elements_incremental_max,
        restyle_frames,
        style_frame_allocs,
        style_frame_allocs_max,
        style_map_scans,
        style_map_scans_max,
        style_restyle_roots,
        style_restyle_roots_max,
    ) = {
        let s = page.state.borrow();
        (
            s.full_restyles,
            s.subtree_restyles,
            s.full_restyle_ns / 1_000_000,
            s.subtree_restyle_ns / 1_000_000,
            s.restyled_elements,
            s.restyled_elements_max,
            s.restyled_elements_incremental_max,
            s.restyle_frames,
            s.style_frame_allocs,
            s.style_frame_allocs_max,
            s.style_map_scans,
            s.style_map_scans_max,
            s.style_restyle_roots,
            s.style_restyle_roots_max,
        )
    };
    let (
        boxes_laid,
        boxes_laid_max,
        layout_frames,
        table_column_reflows,
        table_append_fallbacks,
        finish_tree_calls,
        finish_tree_boxes,
        finish_tree_texts,
        finish_tree_box_passes,
        finish_tree_text_passes,
        finish_tree_skipped,
        finish_tree_incremental_calls,
        finish_tree_incremental_overflow_passes,
        finish_tree_ns,
        dirty_roots_collected,
        dirty_roots_max,
    ) = page
        .layout
        .as_ref()
        .map(|l| {
            (
                l.boxes_laid,
                l.boxes_laid_max,
                l.layout_frames,
                l.table_column_reflows,
                l.table_append_fallbacks,
                l.finish_tree_calls,
                l.finish_tree_boxes,
                l.finish_tree_texts,
                l.finish_tree_box_passes,
                l.finish_tree_text_passes,
                l.finish_tree_skipped,
                l.finish_tree_incremental_calls,
                l.finish_tree_incremental_overflow_passes,
                l.finish_tree_ns,
                l.dirty_roots_collected,
                l.dirty_roots_max,
            )
        })
        .unwrap_or((0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0));
    let (
        microtask_batches,
        microtask_batch_ns,
        microtask_jobs,
        microtask_job_ns,
        timer_batches,
        timer_batch_ns,
        timer_callbacks,
        timer_callback_ns,
        timer_micro_ns,
    ) = (
        page.js.microtask_batches,
        page.js.microtask_batch_ns,
        page.js.microtask_jobs,
        page.js.microtask_job_ns,
        page.js.timer_batches,
        page.js.timer_batch_ns,
        page.js.timer_callbacks,
        page.js.timer_callback_ns,
        page.js.timer_micro_ns,
    );
    let js_profile = veyra_js::profile_report();
    let (net_fetch_calls, net_fetch_ns) = *page.net_fetch.borrow();
    let (flush_layout_calls, flush_layout_full, flush_layout_ns, flush_style_ns, flush_layout_only_ns) = {
        let s = page.state.borrow();
        (
            s.flush_layout_calls,
            s.flush_layout_full,
            s.flush_layout_ns,
            s.flush_style_ns,
            s.flush_layout_only_ns,
        )
    };
    let document_height = (scroll_max.y + viewport.h).round();
    let style_cache_hits = {
        let s = page.state.borrow();
        s.styles.stats.style_cache_hits
    };
    let (band_rasterised, band_reused, band_fallbacks, band_invalidated, band_cleared) =
        page.band_stats();
    if std::env::var_os("VEYRA_DEBUG_BANDS").is_some() {
        eprintln!(
            "BANDS raster={band_rasterised} reused={band_reused} fallback={band_fallbacks} invalidated={band_invalidated} cleared={band_cleared}"
        );
    }

    serde_json::json!({
        "url": url,
        "viewport": format!("{}x{}", viewport.w as u32, viewport.h as u32),
        "wait_ms": wait_ms,
        "settled": settled,
        "settle_ms": (settle_ms * 10.0).round() / 10.0,
        "time_to_settled_ms": ((load_only_ms + settle_ms) * 10.0).round() / 10.0,
        "settle_timeout_ms": settle_timeout_ms,
        "settle_probe": settle_probe,
        "frames": frames,
        "fetch_ms": timings.fetch_ms,
        "dcl_ms": timings.dcl_ms,
        "dcl_total_ms": timings.fetch_ms + timings.dcl_ms,
        "nav_to_first_paint_ms": if settled { serde_json::json!((nav_to_first_paint_ms * 10.0).round() / 10.0) } else { serde_json::Value::Null },
        // Active work wall: load + active settle work + first paint + timed
        // scroll/paint sequence. Fixed sleeps are excluded. Load/wall are only
        // reported for a settled page; an unsettled skeleton gets null.
        "wall_ms": if settled { serde_json::json!((work_wall_ms * 10.0).round() / 10.0) } else { serde_json::Value::Null },
        "work_wall_ms": (work_wall_ms * 10.0).round() / 10.0,
        "load_wall_ms": if settled { serde_json::json!((load_only_ms * 10.0).round() / 10.0) } else { serde_json::Value::Null },
        "settle_work_wall_ms": (settle_work_wall_ms * 10.0).round() / 10.0,
        "scroll_wall_ms": (scroll_wall_ms * 10.0).round() / 10.0,
        "wait_wall_ms": (wait_wall_ms * 10.0).round() / 10.0,
        "wait_sleep_ms": (wait_sleep_wall_ms * 10.0).round() / 10.0,
        // Thread CPU for active work and each phase, plus the process CPU of
        // active work. Wait CPU is reported separately and never added.
        "work_cpu_ms": (work_cpu_ms * 10.0).round() / 10.0,
        "load_cpu_ms": (load_cpu_ms * 10.0).round() / 10.0,
        "settle_work_cpu_ms": (settle_work_cpu_ms * 10.0).round() / 10.0,
        "scroll_cpu_ms": (scroll_cpu_ms * 10.0).round() / 10.0,
        "waited_cpu_ms": (wait_cpu_ms * 10.0).round() / 10.0,
        "waited_proc_cpu_ms": (wait_proc_cpu_ms * 10.0).round() / 10.0,
        "style_cpu_ms": ns_ms(timings.style_cpu_ns),
        "layout_cpu_ms": ns_ms(timings.layout_cpu_ns),
        "paint_cpu_ms": ns_ms(timings.paint_cpu_ns),
        "first_paint_cpu_ms": first_paint_cpu_ms,
        "scroll_paint_cpu_ms": scroll_paint_cpu_ms,
        "cpu_load_ms": load_cpu_ms,
        "cpu_scroll_ms": scroll_cpu_ms,
        "cpu_total_ms": (work_cpu_ms * 10.0).round() / 10.0,
        "proc_user_ms": (proc_user_ms * 10.0).round() / 10.0,
        "proc_sys_ms": (proc_sys_ms * 10.0).round() / 10.0,
        "proc_cpu_ms": ((proc_user_ms + proc_sys_ms) * 10.0).round() / 10.0,
        "cpu_settle_ms": (wait_cpu_ms * 10.0).round() / 10.0,
        "parse_ms": timings.parse_ms,
        "script_ms": timings.script_ms,
        "evloop_ms": timings.evloop_ms,
        "net_fetch_calls": net_fetch_calls,
        "net_fetch_ms": ns_ms(net_fetch_ns),
        "forced_layouts": timings.forced_layouts,
        "forced_layout_ms": timings.forced_layout_ms,
        "flush_layout_calls": flush_layout_calls,
        "flush_layout_full": flush_layout_full,
        "flush_layout_ms": ns_ms(flush_layout_ns),
        "flush_style_ms": ns_ms(flush_style_ns),
        "flush_layout_only_ms": ns_ms(flush_layout_only_ns),
        "microtask_batches": microtask_batches,
        "microtask_ms": ns_ms(microtask_batch_ns),
        "microtask_jobs": microtask_jobs,
        "microtask_job_ms": ns_ms(microtask_job_ns),
        "timer_batches": timer_batches,
        "timer_ms": ns_ms(timer_batch_ns),
        "timer_callbacks": timer_callbacks,
        "timer_callback_ms": ns_ms(timer_callback_ns),
        "timer_micro_ms": ns_ms(timer_micro_ns),
        "js_profile": js_profile,
        "allocs_load": allocs_load,
        "alloc_kb_load": bytes_load / 1024,
        "allocs_settle": allocs_settle.saturating_sub(allocs_load),
        "allocs_scroll": allocs_end.saturating_sub(allocs_settle),
        "alloc_kb_scroll": (bytes_end / 1024).saturating_sub(bytes_load / 1024),
        "load_ms": if settled { serde_json::json!(timings.load_ms) } else { serde_json::Value::Null },
        "style_ms": timings.style_ms,
        // Elements served from the per-pass style memo instead of the cascade.
        "style_cache_hits": style_cache_hits,
        "band_rasterised": band_rasterised,
        "band_reused": band_reused,
        "band_fallbacks": band_fallbacks,
        "band_invalidated": band_invalidated,
        "band_cleared": band_cleared,
        "layout_ms": timings.layout_ms,
        "rebuilds": timings.rebuilds,
        "full_layouts": timings.full_layouts,
        "subtree_layouts": timings.subtree_layouts,
        "subtree_layout_ms": timings.subtree_layout_ms,
        "full_restyles": full_restyles,
        "subtree_restyles": subtree_restyles,
        "restyled_elements": restyled_elements,
        "restyled_elements_max": restyled_elements_max,
        "restyled_elements_incremental_max": restyled_elements_incremental_max,
        "restyle_frames": restyle_frames,
        "style_frame_allocs": style_frame_allocs,
        "style_frame_allocs_max": style_frame_allocs_max,
        "style_map_scans": style_map_scans,
        "style_map_scans_max": style_map_scans_max,
        "style_restyle_roots": style_restyle_roots,
        "style_restyle_roots_max": style_restyle_roots_max,
        "boxes_laid": boxes_laid,
        "boxes_laid_max": boxes_laid_max,
        "layout_frames": layout_frames,
        "table_column_reflows": table_column_reflows,
        "table_append_fallbacks": table_append_fallbacks,
        "finish_tree_calls": finish_tree_calls,
        "finish_tree_boxes": finish_tree_boxes,
        "finish_tree_texts": finish_tree_texts,
        "finish_tree_box_passes": finish_tree_box_passes,
        "finish_tree_text_passes": finish_tree_text_passes,
        "finish_tree_skipped": finish_tree_skipped,
        "finish_tree_incremental_calls": finish_tree_incremental_calls,
        "finish_tree_incremental_overflow_passes": finish_tree_incremental_overflow_passes,
        "finish_tree_cpu_ms": ns_ms(finish_tree_ns),
        "dirty_roots_collected": dirty_roots_collected,
        "dirty_roots_max": dirty_roots_max,
        "fixed_borrows": timings.fixed_borrows,
        "fixed_borrows_max": timings.fixed_borrows_max,
        "fixed_damage_boxes": timings.fixed_damage_boxes,
        "fixed_damage_boxes_max": timings.fixed_damage_boxes_max,
        "fixed_damage_text_runs": timings.fixed_damage_text_runs,
        "fixed_damage_text_bytes": timings.fixed_damage_text_bytes,
        "fixed_damage_patches": timings.fixed_damage_patches,
        "fixed_damage_rects": timings.fixed_damage_rects,
        "fixed_damage_full": timings.fixed_damage_full,
        "fixed_boxes_cloned": timings.fixed_boxes_cloned,
        "fixed_boxes_cloned_max": timings.fixed_boxes_cloned_max,
        "fixed_dirty_roots": timings.fixed_dirty_roots,
        "fixed_dirty_roots_max": timings.fixed_dirty_roots_max,
        "fixed_box_path_calls": timings.fixed_box_path_calls,
        "fixed_box_path_visits": timings.fixed_box_path_visits,
        "fixed_epoch_ops": timings.fixed_epoch_ops,
        "full_restyle_ms": full_restyle_ms,
        "subtree_restyle_ms": subtree_restyle_ms,
        "damage_paints": timings.damage_paints,
        "full_frame_paints": timings.full_frame_paints,
        "damage_only_paints": timings.damage_only_paints,
        "paint_rects": timings.paint_rects,
        "paint_rects_max": timings.paint_rects_max,
        "paint_area_px": timings.paint_area_px,
        "paint_area_px_max": timings.paint_area_px_max,
        "paint_overdraw_px": timings.paint_overdraw_px,
        "paint_overdraw_px_max": timings.paint_overdraw_px_max,
        "paint_overdraw_extra_px": timings.paint_overdraw_extra_px,
        "first_paint_ms": (first_paint_ms * 10.0).round() / 10.0,
        "paint_ms": timings.paint_ms,
        "paints": timings.paints,
        "frame_p50_ms": (percentile(&frame_times, 50.0) * 10.0).round() / 10.0,
        "frame_p95_ms": (percentile(&frame_times, 95.0) * 10.0).round() / 10.0,
        "frame_max_ms": (frame_times.last().copied().unwrap_or(0.0) * 10.0).round() / 10.0,
        "timer_p95_ms": (percentile(&timer_times, 95.0) * 10.0).round() / 10.0,
        "paint_frame_p95_ms": (percentile(&paint_times, 95.0) * 10.0).round() / 10.0,
        "band_p95_ms": (percentile(&band_times, 95.0) * 10.0).round() / 10.0,
        "band_p50_ms": (percentile(&band_times, 50.0) * 10.0).round() / 10.0,
        "band_n": band_times.len(),
        "scroll_height": scroll_max.y.round(),
        "scroll_check_steps": check_steps,
        "paint_check_diff": paint_check_diff,
        "scroll_check_maxdiff": scroll_check_maxdiff,
        "document_height": document_height,
        "elements": elements,
        "rss_mb": (rss_kb("VmRSS:") as f64 / 1024.0 * 10.0).round() / 10.0,
        "peak_rss_mb": (rss_kb("VmHWM:") as f64 / 1024.0 * 10.0).round() / 10.0,
        "errors": page.errors.len(),
        "scripts_run": page.scripts_run,
        "modules_skipped": page.modules_skipped,
        "error_sample": page.errors.iter().take(3).map(|e| e.chars().take(220).collect::<String>()).collect::<Vec<_>>(),
    })
    .to_string()
}

fn main() {
    let mut positional = std::env::args().skip(1).filter(|a| !a.starts_with("--"));
    let Some(url) = positional.next() else {
        eprintln!(
            "usage: perf_page <url> [--width=1024 --height=768 --wait=6000 --frames=48]"
        );
        std::process::exit(2);
    };
    let viewport = Size::new(
        arg("width", 1024.0) as f32,
        arg("height", 768.0) as f32,
    );
    let wait_ms = arg("wait", 6000.0) as u64;
    let frames = arg("frames", 48.0) as usize;

    // Real pages nest deeply, exactly like the CLI's engine thread.
    let engine = std::thread::Builder::new()
        .name("perf_page".into())
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            // `VEYRA_JS_MAX_DEPTH` lets a run test a different limit without
            // a rebuild: the browser's own limit is a trade between deep page
            // recursion and the native stack this thread reserved.
            let depth = std::env::var("VEYRA_JS_MAX_DEPTH")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(10_000);
            veyra_js::runtime::MAX_CALL_DEPTH.store(depth, std::sync::atomic::Ordering::Relaxed);
            probe(&url, viewport, wait_ms, frames)
        })
        .expect("spawn engine thread");
    match engine.join() {
        Ok(line) => println!("PERF {line}"),
        Err(_) => std::process::exit(1),
    }
}
