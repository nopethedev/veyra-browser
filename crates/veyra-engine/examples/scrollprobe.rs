//! What does one wheel tick cost? Loads a URL, then scrolls 120px at a time,
//! running timers and the `scroll` event and painting after each step, and
//! prints the average and worst step time.
//!
//!   cargo run --release --example scrollprobe -- <url> [ticks]
use std::time::Instant;
use veyra_engine::{LoadOptions, Page};

fn main() {
    let Some(url) = std::env::args().nth(1) else {
        eprintln!("usage: scrollprobe <url> [ticks]");
        std::process::exit(2);
    };
    let ticks: usize = std::env::args().nth(2).and_then(|t| t.parse().ok()).unwrap_or(40);
    let mut page = Page::load(&url, LoadOptions::default());
    page.pump();
    let _ = page.paint();
    let mut total = 0.0;
    let mut worst: f64 = 0.0;
    for _ in 0..ticks {
        let t = Instant::now();
        page.scroll_by(0.0, 120.0);
        page.run_timers_once();
        let _ = page.paint();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        total += ms;
        worst = worst.max(ms);
    }
    println!("per tick: avg {:.1} ms, worst {:.1} ms", total / ticks.max(1) as f64, worst);
}
