//! Load N pages in one process and print RSS plus per-tab counters.
use veyra_engine::{LoadOptions, Page};
fn rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find(|l| l.starts_with("VmRSS")).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok())).unwrap_or(0)/1024
}
fn main() {
    let url = std::env::args().nth(1).expect("url");
    let n: usize = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(10);
    let mut pages = Vec::new();
    for _ in 0..n {
        let mut p = Page::load(&url, LoadOptions { scripts: true, ..LoadOptions::default() });
        p.pump();
        let _ = p.paint();
        pages.push(p);
    }
    let _keep = &pages;
    println!("tabs={} rss={} MB", n, rss_mb());
    if let Some(p)=pages.first() {
        let s = p.state.borrow();
        println!("dom={} styles={} boxes={}", s.doc.len(), s.styles.styles.len(), s.flush_tree.as_ref().map(|t| t.1.boxes.len()).unwrap_or(0));
    }
}
