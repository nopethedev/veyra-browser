//! One-tab memory breakdown from real capacities in a loaded process.
use veyra_engine::{LoadOptions, Page};
fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find(|l| l.starts_with("VmRSS")).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok())).unwrap_or(0)
}
fn main() {
    let url = std::env::args().nth(1).expect("url");
    let blank = Page::load("about:blank", LoadOptions::default());
    let rss0 = rss_kb();
    let mut page = Page::load(&url, LoadOptions { scripts: true, ..LoadOptions::default() });
    page.pump();
    let _ = page.paint();
    println!("rss_blank={} kB rss_loaded={} kB delta={} kB", rss0, rss_kb(), rss_kb().saturating_sub(rss0));
    let s = page.state.borrow();
    let (dom_store, dom_maps) = s.doc.memory_bytes();
    let (style_bytes, style_unique) = s.styles.memory_bytes();
    println!("dom nodes={} node_store_bytes={} doc_id_maps_bytes={}", s.doc.len(), dom_store, dom_maps);
    println!("styles entries={} unique_values={} styles_and_maps_bytes={}", s.styles.styles.len(), style_unique, style_bytes);
    println!("unique_style_value_bytes={}", style_unique * std::mem::size_of::<veyra_css::style::ComputedStyle>());
    if let Some((_, t)) = s.flush_tree.as_ref() {
        println!("layout boxes_map={} box_paths={} metrics={} grid_tracks={} cell_widths={} row_layouts={} table_geometry={} texts={} images={}",
            t.boxes.len(), t.box_paths.len(), t.metrics.len(), t.grid_tracks.len(), t.cell_widths.len(), t.row_layouts.len(), t.table_geometry.len(), t.texts.len(), t.images.len());
        let mut nodes = 0usize; let mut stack: Vec<&veyra_layout::LayoutBox> = t.root.iter().collect();
        while let Some(b) = stack.pop() { nodes += 1; for c in &b.children { stack.push(c); } }
        println!("layout box_tree_nodes={}", nodes);
    }
    println!("layout_slot_present={} flush_slot_present={} js_heap_objects_unknown", page.layout.is_some(), s.flush_tree.is_some());
    drop(blank);
}
