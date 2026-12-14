//! Loads one page several times in a single process and prints the cost of
//! each load.
//!
//!   cargo run --release -p veyra-engine --example prelude_replay -- <url> --loads=4
//!
//! Every navigation in the window builds a fresh page and its fresh JavaScript
//! global scope, but the prelude source never changes, so the work that has to
//! repeat is running it, not parsing it. `VEYRA_NO_PRELUDE_CACHE=1` turns the
//! replay off, so the same binary measures both paths.

use std::time::Instant;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn arg(name: &str, fallback: usize) -> usize {
    let prefix = format!("--{name}=");
    std::env::args()
        .find_map(|a| a.strip_prefix(&prefix).and_then(|v| v.parse().ok()))
        .unwrap_or(fallback)
}

fn main() {
    let url = std::env::args()
        .nth(1)
        .filter(|a| !a.starts_with("--"))
        .unwrap_or_else(|| "about:blank".to_string());
    let loads = arg("loads", 4).max(1);
    for n in 1..=loads {
        let opts = LoadOptions {
            viewport: Size::new(1024.0, 768.0),
            scripts: true,
            max_script_bytes: 64_000_000,
            dpr: 1.0,
            storage_dir: None,
            extensions: Vec::new(),
            ..LoadOptions::default()
        };
        let started = Instant::now();
        let page = Page::load(&url, opts);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        println!("load {n} ms={ms:.1} errors={}", page.errors.len());
    }
}
