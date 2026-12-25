//! Deterministic geometry-read flush benchmark.
//!
//! Run with:
//!   geometry_bench <file-url>
//!
//! Loads the fixture five times, runs its synchronous read/mutation loop, and
//! prints one `GEOM {...}` JSON line for the faster sample (lowest thread CPU
//! time in the geometry flush path) with the read checksum and engine counters.

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn run_once(url: &str) -> (String, String) {
    veyra_layout::layout::reset_mirror_copy_counters();
    let mut page = Page::load(
        url,
        LoadOptions {
            viewport: Size::new(1024.0, 768.0),
            scripts: true,
            ..LoadOptions::default()
        },
    );
    let result = page.run_js("JSON.stringify(window.__geom_result || null)").unwrap_or_else(|e| format!("error: {e}"));
    let errors = page.take_errors().len();
    let full_layouts = page.timings.full_layouts;
    let subtree_layouts = page.timings.subtree_layouts;
    let s = page.state.borrow();
    let boxes_laid = s.flush_boxes_laid;
    let full_flush_calls = s.flush_layout_full;
    let flush_ms = s.flush_layout_ns as f64 / 1_000_000.0;
    let flush_cpu_ms = s.flush_layout_cpu_ns as f64 / 1_000_000.0;
    let layout_only_ms = s.flush_layout_only_ns as f64 / 1_000_000.0;
    let mirror_copies = veyra_layout::layout::mirror_box_copy_count();
    let mirror_text_copies = veyra_layout::layout::mirror_text_copy_count();
    let (finish_full, finish_inc, finish_skipped, finish_overflow, finish_ns) = s
        .flush_tree
        .as_ref()
        .map(|(_, t)| {
            (
                t.finish_tree_calls,
                t.finish_tree_incremental_calls,
                t.finish_tree_skipped,
                t.finish_tree_incremental_overflow_passes,
                t.finish_tree_ns,
            )
        })
        .unwrap_or((0, 0, 0, 0, 0));
    let line = format!(
        "GEOM {{\"result\":{},\"flush_calls\":{},\"full_flush_calls\":{},\"boxes_laid\":{},\"flush_ms\":{:.3},\"flush_cpu_ms\":{:.3},\"flush_layout_only_ms\":{:.3},\"full_layouts\":{},\"subtree_layouts\":{},\"flush_style_ms\":{:.3},\"mirror_copies\":{},\"mirror_text_copies\":{},\"style_snapshots\":{},\"style_comparisons\":{},\"restyle_snapshots\":{},\"patch_group_fragments\":{},\"patch_group_calls\":{},\"patch_group_vecs\":{},\"patch_group_skips\":{},\"fallback_relayouts\":{},\"patch_path_removes\":{},\"patch_path_inserts\":{},\"patch_text_scanned\":{},\"patch_text_spliced\":{},\"patch_full_finishes\":{},\"patch_incremental_finishes\":{},\"finish_tree_calls\":{},\"finish_tree_incremental_calls\":{},\"finish_tree_skipped\":{},\"finish_tree_overflow_passes\":{},\"finish_tree_ns\":{},\"flush_copy_box_entries\":{},\"flush_copy_metric_entries\":{},\"flush_copy_skipped\":{},\"patch_text_shift_scans\":{},\"patch_text_shift_skipped\":{},\"patch_text_shift_fragments\":{},\"finish_tree_lookups_saved\":{},\"finish_tree_text_lookups_saved\":{},\"finish_tree_own_map_entries_removed\":{},\"finish_tree_remove_dup_skipped\":{},\"finish_tree_inc_precheck_nodes_removed\":{},\"finish_tree_changed_mark_passes_removed\":{},\"finish_tree_inc_text_ink_scans_removed\":{},\"finish_tree_inc_text_ink_fragments_avoided\":{},\"finish_tree_remove_reused_nodes\":{},\"errors\":{}}}",
        result,
        s.flush_layout_calls,
        full_flush_calls,
        boxes_laid,
        flush_ms,
        flush_cpu_ms,
        layout_only_ms,
        full_layouts,
        subtree_layouts,
        s.flush_style_ns as f64 / 1_000_000.0,
        mirror_copies,
        mirror_text_copies,
        veyra_layout::layout::style_snapshot_count(),
        veyra_layout::layout::style_comparison_count(),
        s.restyle_snapshots,
        veyra_layout::layout::patch_group_fragment_count(),
        veyra_layout::layout::patch_group_call_count(),
        veyra_layout::layout::patch_group_vec_count(),
        veyra_layout::layout::patch_group_skip_count(),
        veyra_layout::layout::patch_fallback_relayout_count(),
        veyra_layout::layout::patch_path_remove_count(),
        veyra_layout::layout::patch_path_insert_count(),
        veyra_layout::layout::patch_text_scanned_count(),
        veyra_layout::layout::patch_text_spliced_count(),
        veyra_layout::layout::patch_full_finish_count(),
        veyra_layout::layout::patch_incremental_finish_count(),
        finish_full,
        finish_inc,
        finish_skipped,
        finish_overflow,
        finish_ns,
        s.flush_copy_box_entries,
        s.flush_copy_metric_entries,
        s.flush_copy_skipped,
        veyra_layout::layout::patch_text_shift_scan_count(),
        veyra_layout::layout::patch_text_shift_skip_count(),
        veyra_layout::layout::patch_text_shift_fragment_count(),
        veyra_layout::layout::finish_tree_lookup_save_count(),
        veyra_layout::layout::finish_tree_text_lookup_save_count(),
        veyra_layout::layout::finish_tree_own_map_insert_removed_count(),
        veyra_layout::layout::finish_tree_remove_dup_skipped_count(),
        veyra_layout::layout::finish_tree_inc_precheck_nodes_removed_count(),
        veyra_layout::layout::finish_tree_changed_mark_passes_removed_count(),
        veyra_layout::layout::finish_tree_inc_text_ink_scans_removed_count(),
        veyra_layout::layout::finish_tree_inc_text_ink_fragments_avoided_count(),
        veyra_layout::layout::finish_tree_remove_reused_nodes_count(),
        errors
    );
    (line, s.flush_layout_cpu_ns.to_string())
}

fn json_field(line: &str, key: &str) -> f64 {
    let pat = format!("\"{}\":", key);
    line.find(&pat)
        .and_then(|i| line[i + pat.len()..].split([',', '}']).next())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(f64::MAX)
}

fn main() {
    let url = std::env::args().nth(1).expect("usage: geometry_bench <url>");
    let mut best: Option<String> = None;
    for _ in 0..5 {
        let (line, _) = run_once(&url);
        let take = match &best {
            None => true,
            Some(prev) => {
                let a = json_field(&line, "flush_cpu_ms");
                let b = json_field(prev, "flush_cpu_ms");
                if a < b { true } else { false }
            }
        };
        if take {
            best = Some(line);
        }
    }
    println!("{}", best.unwrap());
}
