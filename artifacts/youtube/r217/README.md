# r217 memory: one-tab breakdown and settled buffer trims

Breakdown (one light tab, real capacities; breakdown.txt): RSS blank->loaded
37868->49204 kB (delta 11340 kB); DOM 26 nodes, node store 3300 B, id maps 0 B;
styles 11 entries, 6 unique values, style maps+values 7168 B; layout boxes map 7,
box_paths 7, metrics 7, texts 2, box tree 7 nodes; both page.layout and
state.flush_tree hold a LayoutTree. The ~11 MB/tab delta is dominated by JS
runtime/interpreter state, not DOM/style/layout maps. Shrink-to-fit was added
after load for Document nodes and id maps, StyleEngine maps/intern buckets, layout
trees and per-tab dirty sets. Background-tab release was NOT attempted.

Checks in this round: cargo test workspace run was interrupted at 522 passed,
0 failed (timeout); geometry checksum 345824525 / 400 rows / 5400 reads passes.
Offline, conformance, testsite and full test completion were not reached before
round timeout. RAM table in ram.txt.
