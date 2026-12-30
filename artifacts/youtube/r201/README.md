# r201 layout: one tick's relayout profiled; html candidate rebuilds 3941 boxes

Tree unchanged (`e462ab01`). No code landed (turn budget ended before a safe
narrowing could be built and measured). Evidence: `debug.err`.

Run: `VEYRA_DEBUG_FLUSH=1 VEYRA_DEBUG_INCREMENTAL=1 perf_page watch_like_bench`.
15 ticks/flushes, alternating cost:
- Odd ticks (title text, chip text/class, avatar alt attr): 1.3-1.9 ms,
  candidates title h1 (1 box), chip span (1 box), avatar (1 box).
- Even ticks (comment `.line` text + inline height): 166-231 ms. Candidates
  title (1 box), chip (1 box), avatar (1 box), then **`pick <html>` with
  `candidate <html> boxes=3941 accepted nodes=3`**: the whole document box
  tree is re-laid for a change that moves 3 nodes. These 7-8 flushes account
  for nearly all of flush_layout_ms (~1.0-1.1 s in a normal window).

Why: the `.line` dirty root walks up through `geometry_differs` / flex
handling to the `<html>` candidate instead of stopping at `.line`/`.body` or
the `.comment` flex row; HTML candidate has delta 0.0 and height 768->768 but
still rebuilds all 3941 boxes.

Next candidate: in `relayout_subtree` group candidate walk (layout.rs ~3655),
when the dirty node's own computed height/width differs, stop at that node
(`.line`) or its block parent (`.body`) and only promote to the nearest flex
ancestor (`.comment`); do not climb to `<html>`. Expected effect: even ticks
drop from ~200 ms to a few ms => flush_layout ~1.0 s to ~0.1 s. Measure with
5 offline watch_like_bench runs vs same-window parent.
