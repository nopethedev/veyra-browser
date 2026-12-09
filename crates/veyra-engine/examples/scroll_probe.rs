//! Frame-loop probe: what the window does per frame (timers, a wheel notch,
//! paint), timed, so scrolling cost can be measured without a display.
//!
//!   cargo run --release -p veyra-engine --example scroll_probe -- <url> [frames]

use std::time::Instant;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn main() {
    let url = std::env::args().nth(1).unwrap_or_else(|| "https://example.com/".into());
    let frames: usize = std::env::args().nth(2).and_then(|v| v.parse().ok()).unwrap_or(40);
    let viewport = Size::new(1280.0, 700.0);
    let t = Instant::now();
    let mut page = Page::load(&url, LoadOptions { viewport, scripts: true, max_script_bytes: 64_000_000, dpr: 1.0, storage_dir: None, extensions: Vec::new(), ..LoadOptions::default() });
    page.pump();
    println!("load {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    let t = Instant::now();
    page.paint();
    println!("first paint {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    let mut times = Vec::new();
    let mut timer_ms = 0.0;
    let mut paint_ms = 0.0;
    for i in 0..frames {
        let t = Instant::now();
        page.run_timers_once();
        let after_timers = t.elapsed().as_secs_f64() * 1000.0;
        // Ten notches down, then back up.
        let dy = if i < frames / 2 { 120.0 } else { -120.0 };
        page.scroll_by(0.0, dy);
        page.paint();
        let total = t.elapsed().as_secs_f64() * 1000.0;
        timer_ms += after_timers;
        paint_ms += total - after_timers;
        times.push(total);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = times.len();
    println!(
        "frames={n} median={:.1}ms p90={:.1}ms max={:.1}ms  (timers {:.1}ms, scroll+paint {:.1}ms avg)",
        times[n / 2],
        times[n * 9 / 10],
        times[n - 1],
        timer_ms / n as f64,
        paint_ms / n as f64
    );
}
