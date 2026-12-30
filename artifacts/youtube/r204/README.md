# r204 layout: direction-aware flex ancestor walk

Landed in the next commit on `r177-cut`. Two changes in `crates/veyra-layout/src/layout.rs`:
1. Candidate walk (`relayout_subtree` and `relayout_subtree_single`) stops at
   block-level flex/grid containers, so a dirty `.line` keeps candidate `.line`
   instead of climbing to `<html>`.
2. Ancestor walk in `relayout_subtree_single` is direction-aware:
   - flex column (auto height): following siblings shift by delta, parent
     height grows by delta;
   - flex row (auto height): no sibling shift in y; height propagates only
     when the child drives the row content height, else stops;
   - a flex item with grow/shrink and `min-height: 0` inside a flex column
     absorbs the delta, so propagation stops at `#comments` and never reaches
     `<html>`;
   - other non-block ancestors still decline and fall back.

Results:
- Geometry checksum 345824525, 400 rows, 5400 reads.
- Debug (`debug.err`): even ticks pick `.line` (candidate h 16->12 or 16->10,
  delta -4/-6, boxes=1), accepted nodes=1, zero `pick <html>`. Even-tick flush
  5.3-7.5 ms (was 166-380 ms); odd ticks 1.5-2.6 ms.
- One offline run with paintcheck: paint_check_diff 0, errors 0, boxes_laid 43,
  flush_layout_ms 320.2 (15 calls), layout_ms 658, wall_ms 1864.2.
- Conformance and testsite: NOT RUN. The sandbox has no Playwright Chromium
  (`chrome-headless-shell` missing under `$HOME/.cache/ms-playwright`), so the
  scripts fail at browser launch. These must run before the gate/land decision.
- 5-run bench, paired gate, full cargo test: not run this round (plan: next).
