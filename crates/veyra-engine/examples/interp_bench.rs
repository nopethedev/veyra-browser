#![recursion_limit = "512"]
//! Deterministic interpreter microbenchmark harness.
//!
//!   interp_bench <fixture-url>
//!
//! Loads a fixture page, runs its microtasks/timers until the page publishes
//! `window.__interp_result`, then prints one `INTERP {...}` JSON line. The
//! fixture itself times only its JavaScript workload (no load or layout).

use std::time::{Duration, Instant};

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn main() {
    let Some(url) = std::env::args().skip(1).find(|a| !a.starts_with("--")) else {
        eprintln!("usage: interp_bench <url>");
        std::process::exit(2);
    };
    let engine = std::thread::Builder::new()
        .name("interp_bench".into())
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            let mut page = Page::load(
                &url,
                LoadOptions {
                    viewport: Size::new(1024.0, 768.0),
                    scripts: true,
                    max_script_bytes: 64_000_000,
                    ..LoadOptions::default()
                },
            );
            let deadline = Instant::now() + Duration::from_secs(60);
            let mut result = String::new();
            while Instant::now() < deadline {
                match page.run_js(
                    "window.__interp_result ? JSON.stringify(window.__interp_result) : ''",
                ) {
                    Ok(v) => {
                        if !v.is_empty() && v != "\"\"" {
                            result = v;
                            break;
                        }
                    }
                    Err(e) => {
                        eprintln!("probe error: {e}");
                        break;
                    }
                }
                page.run_event_loop_for_timed(20);
            }
            let errors = page.errors.len();
            let sample: Vec<String> = page
                .errors
                .iter()
                .take(3)
                .map(|e| e.chars().take(200).collect())
                .collect();
            if result.is_empty() {
                result = "null".into();
            }
            format!(
                "{{\"result\":{result},\"errors\":{errors},\"error_sample\":{}}}",
                serde_json::to_string(&sample).unwrap_or_else(|_| "[]".into())
            )
        })
        .expect("spawn engine thread");
    match engine.join() {
        Ok(line) => println!("INTERP {line}"),
        Err(_) => std::process::exit(1),
    }
}
