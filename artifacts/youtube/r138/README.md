# r138: flex auto-height ancestors and combined dirty-root reflow

Branch `fix/layout-declines-r137`, started from `10e3458` (r137). Do not merge yet.
No limits changed, no new native crates, no DRM/Widevine. r135/r136/r137 evidence left untouched.

## Changes (`crates/veyra-layout/src/layout.rs`)

Group 1, flex auto-height ancestors:
- When a candidate's ancestor chain contains a flex container (`LayoutKind::Flex`,
  display `flex`/`inline-flex`) with auto height, the nearest flex ancestor is promoted
  to the reflow candidate only if the inner candidate would pass every existing guard
  (in-flow static/relative, no float, no transform, opaque, auto height, unchanged width
  inputs, unchanged clip inputs) and the flex ancestor is itself a safe auto-height
  candidate with unchanged width/height/clip inputs and unchanged flex inputs.
- The whole flex ancestor subtree is laid out once. It is accepted only when its used box
  is exactly equal (`==` on x/y/w/h, not a tolerance guess), its `content` and
  `scroll_size` are exactly equal, every box in the subtree keeps equal flex inputs,
  no child count changes, and no box gains or loses a scrollbar. Any ancestor above it
  whose overflow property changed also declines.
- Existing guards for fixed height, width inputs, transform, translucent, root-meet and
  absolute right/bottom are unchanged.

Group 2, dirty roots meet at root:
- When two or more dirty roots only meet at the root box, they are reflowed together once
  through the root subtree. The shared ancestor's box (x/y/w/h) must be exactly unchanged
  and its scrollbar state must match; otherwise it declines. More than 4 roots decline.
  A flex/grid shared ancestor also declines.
- A combined root reflow always runs the full post-order `finish_tree` map refresh in the
  caller; only the layout pass is shared.

## Decline histogram (1-frame `VEYRA_DEBUG_INCREMENTAL=1` diagnostic runs)

| Reason | r137 end (10e3458) baseline | G1 flex (`g1-diag`) | G1+G2 combined (`g2-diag`) |
|---|---:|---:|---:|
| clips overflow | 0 | 0 | 0 |
| fixed height | 11 | 12 | 11 |
| non-block ancestor | 12 | 0 | 0 |
| flex inputs/child count/scrollbars changed | - | 9 | 9 |
| flex ancestor box changed | - | 8 | 9 |
| dirty roots meet only at the root | 8 | 8 | 0 |
| shared ancestor box changed | - | - | 0 |
| transform | 4 | 9 | 5 |
| width inputs | 3 | 3 | 3 |
| translucent | 1 | 1 | 1 |
| absolute right/bottom | 2 | 1 | 1 |
| total | 41 | 51 | 39 |

The page is dynamic, so one-frame diagnostics differ by which updates fire (for example
transform and fixed-height counts move by a few between runs). The direct effects:
- non-block ancestor: 12 -> 0. The old flex declines are replaced by exact-box declines
  (8-9 flex ancestor box changed, 9 flex inputs/child/scrollbar changed) and by accepted
  flex reflows; 49 flex promotions were accepted in the G1 diagnostic.
- dirty roots meet at root: 8 -> 0 in the combined diagnostic; 8 combined root reflows
  were accepted, 0 shared ancestor box changes.
- clips overflow stayed 0.
- Unchanged guards still decline: fixed height, transform, width inputs, translucent,
  absolute right/bottom.

## Perf: 5 settle-gated runs per variant

Command: `perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024
--height=768 --wait=6000 --frames=20 --paintcheck=1`.
Every run logged `nproc` (4) and `/proc/loadavg` immediately before and after. Both
batches ran serially with no other job started by this round. All 10 runs settled,
exit 0, `paint_check_diff=0`, `errors=0`.

Host load average: baseline 1-minute values 0.65 to 1.58 on 4 cores; combined 0.92 to
1.55 on 4 cores. Load is low to moderate (below 2 on 4 cores), not heavy contention,
but the page/settle/scroll work varied strongly (baseline runs 2 and 3 took 143-146 s
wall with 101-107 s time_to_settled). No rerun batch was made because loadavg did not
show heavy host contention; the spread is reported as measured.

### Baseline: main `4fcaa6a` (`perf-base.log`)

| Run | loadavg before | loadavg after | load ms | wall ms | tts ms | layout ms | full | subtree | paint | err |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.65 1.67 1.63 | 1.15 1.55 1.59 | 12203 | 73493.1 | 69546.3 | 31849 | 24 | 15 | 0 | 0 |
| 2 | 1.15 1.55 1.59 | 1.58 1.42 1.52 | 18869 | 145634.6 | 101590.7 | 35864 | 23 | 20 | 0 | 0 |
| 3 | 1.58 1.42 1.52 | 0.76 1.14 1.39 | 20995 | 143099.9 | 107161.9 | 51040 | 24 | 18 | 0 | 0 |
| 4 | 0.76 1.14 1.39 | 1.14 1.14 1.36 | 12988 | 87339.1 | 70618.5 | 34903 | 25 | 12 | 0 | 0 |
| 5 | 1.14 1.14 1.36 | 1.02 1.10 1.32 | 13172 | 87529.3 | 55825.6 | 20973 | 21 | 16 | 0 | 0 |

Summary [min / median / spread] ms: load 12203 / 13172 / 8792; wall 73493.1 / 87529.3 /
72141.5; time_to_settled 55825.6 / 70618.5 / 51336.3; layout 20973 / 34903 / 30067.

### Combined G1+G2 (`perf-combined.log`)

| Run | loadavg before | loadavg after | load ms | wall ms | tts ms | layout ms | full | subtree | paint | err |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 1.02 1.10 1.32 | 0.92 1.04 1.27 | 9934 | 87231.1 | 39002.8 | 41323 | 25 | 11 | 0 | 0 |
| 2 | 0.92 1.04 1.27 | 1.00 1.03 1.24 | 9607 | 82380.2 | 44425.6 | 42432 | 25 | 13 | 0 | 0 |
| 3 | 1.00 1.03 1.24 | 0.95 1.02 1.22 | 9456 | 80826.6 | 41964.6 | 30526 | 25 | 10 | 0 | 0 |
| 4 | 0.95 1.02 1.22 | 1.55 1.17 1.25 | 9967 | 71327.4 | 40122.1 | 22877 | 24 | 13 | 0 | 0 |
| 5 | 1.55 1.17 1.25 | 1.50 1.27 1.28 | 9021 | 83336.9 | 37661.9 | 32371 | 22 | 15 | 0 | 0 |

Summary [min / median / spread] ms: load 9021 / 9607 / 946; wall 71327.4 / 82380.2 /
15903.7; time_to_settled 37661.9 / 40122.1 / 6763.7; layout 22877 / 32371 / 19555.
Full/subtree layouts: 22-25 / 10-15.

### Interpretation

- `load_ms`: median 13172 vs 9607, difference 3565 < larger spread 8792: no separation.
- `wall_ms`: median 87529.3 vs 82380.2, difference 5149.1 < larger spread 72141.5: no
  separation.
- `time_to_settled`: median 70618.5 vs 40122.1, difference 30496.4 < larger spread
  51336.3: no separation.
- `layout`: median 34903 vs 32371, difference 2532 < larger spread 30067: no separation.
- No win is claimed. The batch is unreadable for a wall/layout claim because the spread
  is larger than every median difference; the r138 numbers are not proof of improvement
  or regression.

## Gates

Combined final variant (`gates-combined.log`):
- `cargo test --workspace`: exit 0, 93 suites, 918 passed, 0 failed, 1 ignored.
- `node scripts/layout_conformance.mjs`: 155/155 (`gates-combined-layout-conformance.log`;
  generated JSON reverted).
- `node scripts/testsite_check.mjs --bin=<combined> --port=7088`: veyra 164/164, chromium
  164/164 (`gates-combined-testsite-check.log`).
- testsite perf (`gates-combined-testsite-perf.log`): exit 0, `paint_check_diff=0`,
  `scroll_check_maxdiff=0`, box/row/bottom diffs 0, only intentional `boom-test` error.
- 3 full watch evaluations (`eval-combined.log`): 3 attempts, 3 clean; each `meta=true`,
  `metaText=1247`, `recs=4`, title present, exit 0, zero
  `uncaught timer|step limit|in promise|Uncaught`.
- 5 perf runs paint diff 0 / errors 0 (the first 3 consecutive satisfy the 3-run check).

Group 1 flex-only variant:
- Same source as combined minus the root-meet branch; the combined full gates above cover
  the shared flex and existing-guard code.
- `eval-flex.log`: attempts 1-6 were recorded before stopping (YouTube stopped returning
  recommendation shelf items during this period; one combined-binary check at the same
  time also returned `recs=0`). All 6 attempts had exit 0, `meta=true`,
  `metaText=1247`, the correct watch title, and zero `uncaught timer|step limit|in
  promise|Uncaught` errors. The first 3 attempts are the 3 metadata-clean full watch
  evaluations for the flex-only variant. The earlier `eval-combined.log` run had
  `recs=4` on all 3 clean attempts.

## What is still full layout and why

- Fixed height (11-12): `.ytp-chrome-bottom` cases still reflow to a different box
  (56 -> 59 px) and must stay full; not chased this round as instructed.
- Flex ancestor box changed (8-9): the reflowed flex ancestor's used box differs from its
  old box exactly; full layout required.
- Flex inputs/child count/scrollbars changed (9): flex-basis/grow/shrink/align/justify
  inputs, child count under the flex ancestor, or scrollbar state changed; full fallback.
- Transform (4-9): transformed candidate/ancestor geometry; unchanged guard.
- Width inputs (3): width/min/max-width/padding/border/box-sizing changed; unchanged.
- Translucent (1): opacity < 0.999; unchanged guard.
- Absolute right/bottom (1-2): absolute candidate anchored by right/bottom; unchanged.
- Combined dirty roots: declines when more than 4 roots, a flex/grid shared ancestor, or
  the shared box/scrollbar state changes; no such declines in the final diagnostic.
- Clips overflow: 0; non-block ancestor: 0; dirty roots meet at root: 0.
