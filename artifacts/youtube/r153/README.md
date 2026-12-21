# r153: cut full flushes and body rebuilds in the geometry flush path

Branch: `r153-flush-cuts` (from r152 merge `e5e7345`).

## What changed

1. **Vertical padding-only incremental patch.** On a fixed-height border-box
   block whose computed style differs only by vertical padding, the block is
   patched in place (content box, padding, child shift) instead of falling back
   to full layout. The fixture's 14 `#sc` padding changes now stay incremental;
   the only remaining full flush is the initial layout.
2. **Small fixed-height width-only patch.** A block with at most 32 layout
   boxes, no auto margins, fixed height, unchanged min/max/border/box-sizing and
   only `width` changed is relaid out directly at its old x/y with the parent
   content width. The fixture's 3-box `#stage` width 640<->660 no longer pops
   to `<body>` and rebuilds ~407 boxes (27 times per run).
3. **Lighter block child patch.** Reused candidate metadata uses a shallow
   clone (the old children are no longer cloned and then dropped), and text/image
   fragment ownership climbs DOM parents instead of allocating a subtree
   HashSet for each of ~400 children per flush.

Hard cases still take full layout: horizontal padding, content-box vertical
padding (outer height changes), width change on a large (>32 box) subtree,
combined width+padding, and changed children still rebuild the changed child
(proved by box_check). An in-place mirror-buffer reuse attempt was dropped
because it changed cached transform boxes and failed the fixture checksum; the
per-flush child mirror clone for child-set changes/padding is still left.

## Deterministic geometry fixture (9+9)

`node scripts/geometry_reads_bench.mjs` with r152 base vs r153 branch, log in
`geometry-bench.log`: checksums `-1171028155` vs `-1171028155` (equal).

| metric | base median (spread) | branch median (spread) | delta | separated |
|---|---|---|---|---|
| flush calls | 202 (0) | 202 (0) | 0 | no (equal) |
| full flushes | 15 (0) | 1 (0) | -14 | yes |
| boxes laid | 17,292 (0) | 754 (0) | -16,538 | yes |
| flush ms | 165.792 (8.929) | 115.276 (8.853) | -50.516 | yes |
| read ms | 171.654 (9.558) | 120.746 (9.504) | -50.908 | yes |

Gate: checksum identical, full flushes strictly lower, and boxes/flush ms/read
ms better by more than the larger spread. Flush calls are equal (202/202).

## Gates (all rc=0)

- `cargo test --workspace` twice: 930 passed, 0 failed each run
  (`gates-cargo-test-run1.log`, `gates-cargo-test-run2.log`; includes new
  `geometry_flush_cache` r153 tests).
- `node scripts/layout_conformance.mjs`: **155/155**.
- `node scripts/testsite_check.mjs`: **164/164 in Veyra and 164/164 in Chromium**.
- testsite perf (`gates-testsite-perf.log`): all `ROWCHECK` `boxes_diff=0`,
  `exact_diff=0`, `table_diff=0`; `BOTTOMCHECK differing_bytes=0`;
  `paint_check_diff=0`, `errors=1` (boom fixture only).
- paint x3: each `paint_check_diff=0`, `errors=0`, settled.
- `scroll_repaint`: **9/9**.
- Offline 9 runs each (`offline-watch_like_bench-*.log`,
  `offline-flex_ancestor_bench-*.log`): branch boxes `27611` on 9/9 watch and
  `24039` on 9/9 flex, `paint_check_diff=0`, `errors=0`. Base flex had one
  high-load run with `21035` boxes (14 dirty roots instead of 15); branch was
  stable 9/9.
- Live 6+6 (12/12 valid, `live-summary.txt`): no metric separated by more
  than the larger spread. Wall median 53,190 ms (spread 24,400) base vs
  64,210 ms (spread 24,130) branch, delta +11,020 ms, larger spread 24,400:
  not separated. Layout 14,480 vs 17,800 ms (spread 10,400 vs 6,920): not
  separated. Flush 12,980 vs 14,890 ms (spread 11,140 vs 18,110): not
  separated. `flush_layout_full` 5.5 vs 5 (spread 3 vs 0): not separated.
  No live claim is made and v0.2.0-alpha.5 is not cut.
