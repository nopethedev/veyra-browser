//! Memory and paint-timing probe for the engine.
//!
//! Run with:
//!   cargo run --release -p veyra-engine --example perf_probe -- <url>
//!
//! It reports resident memory after navigation churn (does dropping a Page
//! give its memory back?) and after DOM churn on one page, then times a
//! sequence of scroll paints so scrolling cost is measurable without a window.

use std::time::{Duration, Instant};

use veyra_common::{Point, Size};
use veyra_engine::{LoadOptions, Page};

fn rss_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(kb) = rest.split_whitespace().next() {
                return kb.parse().unwrap_or(0);
            }
        }
    }
    0
}

#[cfg(target_env = "gnu")]
extern "C" {
    fn malloc_trim(pad: usize) -> i32;
}

/// Returns freed-but-retained allocator pages to the OS, so RSS reflects live
/// objects instead of glibc's free lists.
fn trim() {
    #[cfg(target_env = "gnu")]
    unsafe {
        malloc_trim(0);
    }
}

fn load(url: &str, viewport: Size) -> Page {
    let mut page = Page::load(
        url,
        LoadOptions { viewport, scripts: true, max_script_bytes: 64_000_000, ..LoadOptions::default() },
    );
    page.pump();
    page
}

fn main() {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "file:///tmp/perf-fixture.html".into());
    let rounds: usize = std::env::args()
        .nth(2)
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    let viewport = Size::new(1280.0, 800.0);

    println!("url={url}");
    let base = rss_kb();
    println!("rss start: {:.1} MB", base as f64 / 1024.0);

    // ---- navigation churn: each Page is dropped before the next one ------
    let mut samples = Vec::new();
    for i in 0..rounds {
        let page = load(&url, viewport);
        let nodes = page.state.borrow().doc.len();
        drop(page);
        trim();
        let now = rss_kb();
        samples.push(now);
        println!(
            "  nav #{:<2} nodes={:<6} rss={:.1} MB (delta {:.1} MB)",
            i + 1,
            nodes,
            now as f64 / 1024.0,
            (now as i64 - base as i64) as f64 / 1024.0
        );
    }
    let settled = *samples.last().unwrap();
    // The first page pays for the shared embedded fonts once, so only the
    // growth from page 2 onwards is per-navigation retention.
    let one_time = samples.first().copied().unwrap_or(base) as i64 - base as i64;
    let per_nav = if rounds > 1 {
        (settled as i64 - base as i64 - one_time) as f64 / 1024.0 / (rounds as f64 - 1.0)
    } else {
        0.0
    };
    println!(
        "nav churn: {per_nav:.1} MB retained per navigation after the first; \
         live pages: {}\n",
        veyra_engine::live_pages()
    );

    // ---- what one FontSystem costs --------------------------------------
    let fonts_before = rss_kb();
    let mut systems = Vec::new();
    for _ in 0..4 {
        systems.push(veyra_paint::FontSystem::new());
    }
    let fonts_live = rss_kb();
    drop(systems);
    trim();
    println!(
        "font system: {:.1} MB each ({:.1} MB for 4, {:.1} MB retained after drop)\n",
        (fonts_live - fonts_before) as f64 / 1024.0 / 4.0,
        (fonts_live - fonts_before) as f64 / 1024.0,
        (rss_kb() as i64 - fonts_before as i64) as f64 / 1024.0
    );

    // ---- what one network client costs -----------------------------------
    let client_before = rss_kb();
    let mut clients = Vec::new();
    for _ in 0..4 {
        clients.push(veyra_net::Client::new().ok());
    }
    let clients_live = rss_kb();
    drop(clients);
    trim();
    println!(
        "http client: {:.1} MB each, {:.1} MB retained after drop\n",
        (clients_live - client_before) as f64 / 1024.0 / 4.0,
        (rss_kb() as i64 - client_before as i64) as f64 / 1024.0
    );

    // ---- DOM churn: replace a subtree many times on one live page -------
    let mut page = load(&url, viewport);
    page.run_js(
        "var host = document.createElement('div'); document.body.appendChild(host);\
         host.id = 'churn-host';",
    )
    .ok();
    let before = rss_kb();
    let before_nodes = page.state.borrow().doc.len();
    // One JS turn per render pass, the way an app re-renders: the browser gets
    // to pump (and sweep) between turns instead of after the whole burst.
    let t = Instant::now();
    for _ in 0..50 {
        page.run_js(
            "for (var i = 0; i < 4; i++) {\
               var frag = document.createDocumentFragment();\
               for (var j = 0; j < 100; j++) {\
                 var d = document.createElement('div');\
                 d.className = 'row' + (j % 7);\
                 d.setAttribute('data-i', String(i) + '-' + String(j));\
                 d.innerHTML = '<span class=\"a\">item ' + j + '</span><b>v</b>';\
                 frag.appendChild(d);\
               }\
               host.innerHTML = '';\
               host.appendChild(frag);\
             }",
        )
        .expect("churn script");
    }
    let churn_ms = t.elapsed().as_millis();
    trim();
    let after = rss_kb();
    let after_nodes = page.state.borrow().doc.len();
    println!(
        "dom churn (50 turns): 20000 rows in {churn_ms} ms, arena nodes {before_nodes} -> {after_nodes}, \
         rss {:.1} -> {:.1} MB (+{:.1} MB), live pages {}",
        before as f64 / 1024.0,
        after as f64 / 1024.0,
        (after - before) as f64 / 1024.0,
        veyra_engine::live_pages()
    );

    // ---- DOM churn in one burst, the shape measured before the sweep ----
    let burst_before = rss_kb();
    let burst = Instant::now();
    page.run_js(
        "for (var i = 0; i < 200; i++) {\
           var frag = document.createDocumentFragment();\
           for (var j = 0; j < 100; j++) {\
             var d = document.createElement('div');\
             d.innerHTML = '<span>item ' + j + '</span>';\
             frag.appendChild(d);\
           }\
           host.innerHTML = '';\
           host.appendChild(frag);\
         }",
    )
    .expect("burst script");
    trim();
    println!(
        "dom churn (one burst): 20000 rows in {} ms, rss +{:.1} MB",
        burst.elapsed().as_millis(),
        (rss_kb() as i64 - burst_before as i64) as f64 / 1024.0
    );

    // ---- paint timing across a scroll ------------------------------------
    page.run_js("document.body.style.minHeight = '9000px';").ok();
    page.rebuild();
    let max = page.max_scroll();
    let steps = 40;
    let mut times = Vec::new();
    // One wheel notch is 120px in the shell; measure that, not viewport jumps.
    let dy = 120.0f32.min(max.y.max(1.0));
    for i in 0..steps {
        page.set_scroll(Point::new(0.0, dy * i as f32));
        let t = Instant::now();
        let _ = page.paint();
        times.push(t.elapsed());
    }
    // A jump larger than the viewport cannot reuse pixels and must fall back to
    // a full rasterisation; report it separately so the two paths stay visible.
    page.set_scroll(Point::new(0.0, 0.0));
    let t = Instant::now();
    page.invalidate_paint();
    let _ = page.paint();
    let full_paint = t.elapsed();
    println!(
        "paint (full viewport): {:.2} ms",
        full_paint.as_secs_f64() * 1000.0
    );
    times.sort();
    let p50 = times[times.len() / 2];
    let p95 = times[(times.len() * 95) / 100];
    let mean = times.iter().sum::<Duration>() / times.len() as u32;
    println!(
        "\npaint (scroll): mean={:.2} ms p50={:.2} ms p95={:.2} ms max={:.2} ms",
        mean.as_secs_f64() * 1000.0,
        p50.as_secs_f64() * 1000.0,
        p95.as_secs_f64() * 1000.0,
        times[times.len() - 1].as_secs_f64() * 1000.0
    );

    // ---- shell frame cost: what the window does on top of paint ----------
    let frame_times: Vec<Duration> = (0..20)
        .map(|_| {
            let t = Instant::now();
            let mut canvas = veyra_paint::Canvas::new(viewport.w as usize, viewport.h as usize);
            canvas.fill(veyra_common::Color::rgb(22, 24, 29));
            let mut buffer = Vec::with_capacity(canvas.width * canvas.height);
            for px in canvas.to_rgba_bytes().chunks_exact(4) {
                buffer.push(((px[0] as u32) << 16) | ((px[1] as u32) << 8) | px[2] as u32);
            }
            std::hint::black_box(&buffer);
            t.elapsed()
        })
        .collect();
    let frame_mean = frame_times.iter().sum::<Duration>() / frame_times.len() as u32;
    println!(
        "shell buffer conversion: mean={:.2} ms",
        frame_mean.as_secs_f64() * 1000.0
    );

    // ---- render: paint + conversion, the cost of one scrolling frame -----
    let mut frame = Vec::with_capacity(viewport.w as usize * viewport.h as usize);
    page.set_scroll(Point::new(0.0, 0.0));
    let t = Instant::now();
    let _ = page.paint();
    let painted = t.elapsed();
    frame.clear();
    for px in page.paint().to_rgba_bytes().chunks_exact(4) {
        frame.push(((px[0] as u32) << 16) | ((px[1] as u32) << 8) | px[2] as u32);
    }
    let total = t.elapsed();
    println!(
        "frame: paint={:.2} ms convert={:.2} ms total={:.2} ms\n",
        painted.as_secs_f64() * 1000.0,
        (total - painted).as_secs_f64() * 1000.0,
        total.as_secs_f64() * 1000.0
    );

    trim();
    println!("rss end: {:.1} MB", rss_kb() as f64 / 1024.0);
    println!(
        "arena nodes at end: {}",
        page.state.borrow().doc.len()
    );
}
