# r154: cut geometry flush calls and widen incremental block shapes

Branch: `r154-flush-counts` (from r153 merge `c64db3d`). Pull check: fetched
`origin/main`; no new remote commits (remote stays at `f688639`, local `main`
contains r151-r153 commits; push hold kept).

## What changed

1. **Read-scoped quick path for childList edits in fixed-size clipping block
   containers.** When pending geometry changes are only element childList edits
   inside a fixed-height, fixed-width block container with `overflow-y` clipping
   and simple fixed-height block children (zero margins, static, no transforms),
   a geometry read of that container's box/scroll metrics (`offset*`,
   `client*`, `scroll*`) is answered from the cached layout tree plus the
   current DOM direct child heights. A cached `getBoundingClientRect` for a node
   outside those containers stays cached. Any style/attribute layout change,
   auto-height container, transform pending that a real flush would collapse,
   text edit, or other shape falls back to the normal flush; a descendant
   rect read still flushes. Pending transforms are settled once per geometry
   epoch exactly as a real flush does, so the checksum stays identical.
2. **Horizontal padding-only fast path.** A fixed border-box block whose only
   change is horizontal padding reflows in place (outer box fixed; children
   get the new content width/x). Content-box horizontal padding and combined
   horizontal+vertical changes still take the full pass.
3. **Auto-height small width fast path.** A small block whose only change is
   width can now use the in-place reflow when it has auto height; the result is
   accepted only when the measured height stays equal. If the width change wraps
   text and changes height, it declines and takes the full layout pass.
4. **Transform cache test added before any reuse change.** A new test pins
   cached transformed child boxes across padding and childList changes against
   `box_check` and exact `getBoundingClientRect` values. The existing block
   patch still declines candidates with transformed children, so no in-place
   mirror-buffer reuse was enabled: the earlier attempt changed cached
   transformed boxes, and a shared-prefix / copy-on-write child representation
   was not implemented this round. No neutral reuse code is kept.

## Deterministic geometry fixture (9+9)

`node scripts/geometry_reads_bench.mjs` with r153 base (`c64db3d`) vs r154
branch, log in `geometry-bench.log`: checksums `-1171028155` both (equal).

| metric | base median (spread) | branch median (spread) | delta | separated |
|---|---|---|---|---|
| flush calls | 202 (0) | 136 (0) | -66 | yes |
| full flushes | 1 (0) | 1 (0) | 0 | no (equal) |
| boxes laid | 754 (0) | 655 (0) | -99 | yes |
| flush ms | 112.515 (4.198) | 60.044 (2.525) | -52.471 | yes |
| flush cpu ms | 112.559 (4.188) | 60.034 (2.523) | -52.525 | yes |
| read ms | 117.780 (4.452) | 87.217 (3.895) | -30.563 | yes |
| layout-only ms | 90.541 (2.763) | 55.464 (2.197) | -35.077 | yes |

Gate: checksum identical; flush calls strictly lower (202 -> 136); boxes,
flush ms and read ms better by more than the larger spread. The 66 removed
flushes are the reinsert/remove-wrap childList reads that no longer need a
layout; the 33 real row-height changes, padding/style updates and pending
transform epochs still flush. Full flushes stay at 1 (initial layout).

## Profile of the 202 base flushes

With a trace copy of the fixture (450 ticks): base has 201 incremental + 1
initial full flush. By mode: 33 real row-height changes (mode 4; 23 no-op
height writes were already skipped), 56 row removals (mode 5), 56 wrap detaches
(mode 6), 56 wrap reinsert/padding/stage ticks (mode 7). All 201 were real
geometry changes, so they could not be dropped by epoch pruning alone; the cut
comes from answering the fixed-container childList reads without a layout and
letting the next real layout consume the pending edits. (The `div#stage` width
change alone never accounted for a flush because a wrap reinsert was pending.)

## Gates (all rc=0)

- `cargo test --workspace` twice: 934 passed, 0 failed each run
  (`gates-cargo-test-run1.log`, `gates-cargo-test-run2.log`; includes the new
  r154 quick-read, auto-height, horizontal-padding and transform-cache tests).
- Conformance: **155/155**.
- Testsite: **164/164 Veyra, 164/164 Chromium**.
- Testsite perf: all `ROWCHECK` `boxes_diff=0`, `table_diff=0`,
  `exact_diff=0`; `BOTTOMCHECK differing_bytes=0`; `paint_check_diff=0`;
  `errors=1` (boom fixture only).
- Paint x3: each `paint_check_diff=0`, `errors=0`, settled/meta true.
- `scroll_repaint`: **9/9**.
- Offline 9 runs per fixture: base and branch boxes identical
  (`watch_like_bench` 27,611, `flex_ancestor_bench` 24,039), diff 0,
  `paint_check_diff=0`, `errors=0`.
- Live 6+6 (12/12 valid, `live-summary.txt`): wall median 59,620 ms (spread
  25,710) base vs 60,020 ms (spread 16,480) branch, delta +393 ms, larger spread
  25,710: not separated. Layout 13,220 vs 15,320 ms (spread 2,629/5,105), flush
  19,210 vs 16,590 ms (spread 13,130/10,760), full flushes 5 vs 5, boxes 19,710
  vs 19,270: none separated by the larger spread. No live claim; **no
  v0.2.0-alpha.5**.
