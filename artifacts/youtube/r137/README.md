# r137: incremental reflow for layout decline reasons

Branch `fix/layout-declines-r137`, started at `4fcaa6a`. Do not merge unless all green.
No limits were weakened, no native crates were added, no rendering shortcuts were taken.
r135/r136 evidence was left untouched.

## Changes

`crates/veyra-layout/src/layout.rs`, `relayout_subtree_single`:

Group 1 (clips overflow + fixed height):
- Auto-height candidates that clip their overflow are allowed when the height (`height`,
  `min-height`, `max-height`) and overflow inputs did not change from the old style. The
  clip boundary is derived from the box the reflow computes, so it does not feed the
  subtree's own geometry. Any changed clip/height input still declines.
- Fixed-height boxes whose height inputs did not change are allowed only if the reflowed
  box is exactly the same box (`same_box`). If the box changes, it still declines.

Group 2 (non-block ancestor):
- A non-block ancestor can absorb a height change only when its own box size does not
  depend on the dirty subtree: definite `px` height, a single real child (the candidate,
  no pseudo, no following sibling/trailing child), `float: none`, and either an inline
  formatting context ancestor (`LayoutKind::Inline`, display `inline`/`inline-block`) or
  a table cell (`LayoutKind::TableCell`). The reflowed child box must fit inside the
  ancestor's content box; an inline ancestor may instead clip (`overflow` clips). A table
  cell must fit because it grows to fit taller content even when it clips.
- Everything else, including flex/grid/auto-height ancestors, falls back to full layout.

`VEYRA_DEBUG_INCREMENTAL=1` diagnostics were added for candidate/ancestor selection.

## Decline histogram (1-frame diagnostic runs)

| Reason | r135 recorded | r137 baseline (`baseline-diag`) | G1 (`g1-diag`) | G2 (`g2-diag`) |
|---|---:|---:|---:|---:|
| clips overflow | 14 | 14 | 0 | 0 |
| fixed height | 13 | 14 | 11 | 12 |
| non-block ancestor | 12 | 10 | 11 | 12 |
| dirty roots meet at root | 8 | 8 | 8 | 8 |
| transform | 5 | 4 | 5 | 4 |
| width inputs | 3 | 3 | 3 | 3 |
| translucent | - | 0 | 1 | 1 |
| absolute right/bottom | 1 | 1 | 1 | 1 |
| total | 56 | 54 | 40 | 41 |

Small counts vary by one between diagnostic runs. The clips-overflow group went 14 -> 0.
Fixed height went 14 -> 11/12: 3 same-box `.ytp-chrome-bottom` swaps are allowed, while
the rest decline because the in-place reflow gives a different box (56 px -> 59 px), so a
full layout is required. G2 did not change the YouTube histogram: all 12 non-block
ancestors are Flex containers with auto height (`ytd-video-owner-renderer`,
`ytd-menu-renderer`, `#columns`, `#bottom-row`, `ytp-overlay-inline-container`), whose
own size depends on their flex items. Group 2 keeps the conservative fallback for them.

## Settle-gated perf (3 runs, `--wait=6000 --frames=20 --paintcheck=1`)

All runs settled, exit 0, `paint_check_diff=0`, `errors=0`.
Each row is [min, median, max], spread = max - min. Times in ms.

### G1 (`g1-perf.log`)

| Metric | runs | min | median | spread |
|---|---|---:|---:|---:|
| load | 12694, 13221, 17225 | 12694 | 13221 | 4531 |
| time_to_settled | 46687.5, 53855.9, 59802.8 | 46687.5 | 53855.9 | 13115.3 |
| layout | 18157, 19883, 22161 | 18157 | 19883 | 4004 |
| subtree_layout | 559, 1287, 1632 | 559 | 1287 | 1073 |
| wall | 89156.5, 90537.4, 102674.5 | 89156.5 | 90537.4 | 13518.0 |

full/subtree layouts: 22/15, 26/9, 21/19.

### G2 (`g2-perf.log`)

| Metric | runs | min | median | spread |
|---|---|---:|---:|---:|
| load | 12252, 13614, 16719 | 12252 | 13614 | 4467 |
| time_to_settled | 39544.6, 47202.7, 61377.7 | 39544.6 | 47202.7 | 21833.1 |
| layout | 14501, 16877, 22776 | 14501 | 16877 | 8275 |
| subtree_layout | 581, 883, 1769 | 581 | 883 | 1188 |
| wall | 74347.2, 81260.6, 98127.4 | 74347.2 | 81260.6 | 23780.2 |

full/subtree layouts: 25/14, 26/10, 23/13.

### Comparison and wall vs main

Main baseline (r136): wall median 70069.6, spread 16346.9; layout median 17915,
spread 5630; load median 9773, spread 1300; time_to_settled median 41601.3, spread
6755.9; full/subtree 23-25/11-14.

- G1 vs main: wall median 90537.4 vs 70069.6, difference 20467.8 > larger spread
  16346.9. The medians separate, but in the slower direction; the host was heavily
  contended during G1 (load median +3448, time_to_settled +12255). Layout median
  19883 vs 17915, difference 1968 < spread 5630: no layout separation.
- G2 vs G1: wall difference 9276.8 < larger spread 23780.2; layout difference 3006 <
  larger spread 8275: no separation.
- G2 vs main: wall difference 11191.0 < larger spread 23780.2; layout difference
  1038 < larger spread 8275: no separation.
- No win is claimed for either group. Against the main wall baseline (70069.6), the
  measured G2 wall median is +11191.0 ms and G1 is +20467.8 ms; host contention makes the
  wall comparison noisy, and neither run shows a layout separation, so the remaining
  ~40 s is not shown to be reduced in this round.

## Correctness gates

G1:
- `cargo test --workspace`: exit 0, 93 suites, 918 passed, 0 failed, 1 ignored
  (`gates-g1-cargo-test.log`).
- `node scripts/layout_conformance.mjs`: 155/155 (`gates-g1-layout-conformance.log`;
  generated JSON reverted).
- `node scripts/testsite_check.mjs --bin=<g1> --port=7088`: veyra 164/164, chromium
  164/164 (`gates-g1-testsite-check.log`).
- testsite perf (`gates-g1-testsite-perf.log`): exit 0, `paint_check_diff=0`,
  `scroll_check_maxdiff=0`, rowcheck/boxcheck/bottom diffs 0, only the intentional
  `boom-test` timer error.
- 6 clean full watch evals in 7 attempts (one host `recs=3` retry), all clean runs
  `metaText=1247`, `recs=4`, exit 0, zero `uncaught timer|step limit|in promise|Uncaught`
  (`eval-g1.log`).
- 3 consecutive perf runs `paint_check_diff=0`, `errors=0`.

G2 (final variant, all gates rerun):
- `cargo test --workspace`: exit 0, 93 suites, 918 passed, 0 failed, 1 ignored
  (`gates-g2-cargo-test.log`).
- `node scripts/layout_conformance.mjs`: 155/155 (`gates-g2-layout-conformance.log`;
  generated JSON reverted).
- `node scripts/testsite_check.mjs --bin=<g2> --port=7088`: veyra 164/164, chromium
  164/164 (`gates-g2-testsite-check.log`).
- testsite perf (`gates-g2-testsite-perf.log`): exit 0, `paint_check_diff=0`,
  `scroll_check_maxdiff=0`, rowcheck/boxcheck/bottom diffs 0, only the intentional
  `boom-test` timer error.
- 6 clean full watch evals in 8 attempts (two host `step limit` retries discarded,
  not a paint/watch error), all clean runs `metaText=1247`, `recs=4`, exit 0, zero
  `uncaught timer|step limit|in promise|Uncaught` (`eval-g2.log`).
- 3 consecutive perf runs `paint_check_diff=0`, `errors=0`.

No group introduced a paint flip or a watch error, so neither group was reverted.

## What is still a full layout and why

- fixed height (11-12): `.ytp-chrome-bottom` fixed-height boxes where in-place reflow
  changes the box (56 -> 59 px); fixed height still feeds geometry.
- non-block ancestor (11-12): Flex containers with auto height; their own size depends
  on the flex items, so the conservative fallback stays.
- dirty roots meet at root (8): multiple dirty roots only meet at the document root,
  requiring a root relayout.
- transform (4-5): transformed candidate/ancestor; transform geometry is not proven safe
  for incremental box shifts.
- width inputs (3): `width`/`min-width`/`max-width` changed; horizontal inputs feed line
  wrapping and sibling positions.
- translucent (1): exposed after the clips guard allowed the candidate; translucent paint
  bounds still require the full pass.
- absolute right/bottom (1): absolute candidate anchored by `right`/`bottom` changes box
  geometry against its containing block.
