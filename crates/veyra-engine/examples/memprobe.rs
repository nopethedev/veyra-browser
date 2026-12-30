//! Where does a page's memory go? Loads a URL and prints resident memory
//! after each step, plus DOM, image, style and custom-property counts.
//!
//!   cargo run --release --example memprobe -- <url> [nojs]
//!
//! Resident memory is read from /proc, so it reports 0 outside Linux.
use veyra_engine::{LoadOptions, Page};

fn rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
        })
        .unwrap_or(0)
        / 1024
}

fn main() {
    let Some(url) = std::env::args().nth(1) else {
        eprintln!("usage: memprobe <url> [nojs]");
        std::process::exit(2);
    };
    let scripts = std::env::args().nth(2).map(|a| a != "nojs").unwrap_or(true);
    println!("start rss={} MB", rss_mb());
    let mut page = Page::load(&url, LoadOptions { scripts, ..LoadOptions::default() });
    println!("loaded rss={} MB", rss_mb());
    page.pump();
    println!("pumped rss={} MB", rss_mb());
    {
        let s = page.state.borrow();
        let entries: usize = s.styles.styles.values().map(|st| st.custom_properties.len()).sum();
        println!(
            "dom nodes={} images={} image_bytes={} MB styles={} pseudo={} custom_property_entries={}",
            s.doc.len(),
            s.images.len(),
            s.images.total_bytes() / 1_048_576,
            s.styles.styles.len(),
            s.styles.pseudo.len(),
            entries
        );
    }
    {
        let s = page.state.borrow();
        let mut ptrs: std::collections::HashSet<*const veyra_css::style::ComputedStyle> = std::collections::HashSet::new();
        for st in s.styles.styles.values() { ptrs.insert(std::rc::Rc::as_ptr(st)); }
        let mut ppts: std::collections::HashSet<*const veyra_css::style::ComputedStyle> = std::collections::HashSet::new();
        for st in s.styles.pseudo.values() { ppts.insert(std::rc::Rc::as_ptr(st)); }
        println!("styles={} unique_styles={} pseudo={} unique_pseudo={}", s.styles.styles.len(), ptrs.len(), s.styles.pseudo.len(), ppts.len());
    }
    println!("ComputedStyle size = {} bytes", std::mem::size_of::<veyra_css::style::ComputedStyle>());
    let _ = page.paint();
    println!("painted rss={} MB", rss_mb());
}
