# YouTube watch page — r145 clientWidth flush finish

Base: `main` `b92a264` (r144 merged at `928b1b4`). Branch:
`r145-clientwidth-flush`. Diagnostic command:
`perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`
with `VEYRA_PROFILE_JS=1 VEYRA_DEBUG_FLUSH=1 VEYRA_DEBUG_INCREMENTAL=1 VEYRA_DEBUG_GEOMETRY=1`.
Raw logs: `profile-main.out/.err` (before) and `profile-after.out/.err` (after).

## 1. Why full flushes still ran, and the fix

Before on current `main`: 151 geometry flushes, 26 full flushes, all
`clientWidth`; 6 full flushes had `dirty=0`. The 20 full `clientWidth` flushes
on `div#movie_player` split as follows:

| Reason in relayout path | movie_player count | All full flushes |
|---|---:|---:|
| All dirty roots detached (silent `false`, no decline log) | 10 | 11 |
| Empty dirty set after full restyle happened before the read | 6 | 6 |
| `the candidate width inputs changed` | 2 | 3 |
| `the candidate block has a transform` | 1 | 1 |
| `flex-reject` + `an ancestor is not a plain block` | 1 | 1 |
| `flex-reject <ytd-page-manager>` + `the candidate block has a transform` | 0 | 3 |
| other | 0 | 1 |

Causes found:

1. **Detached dirty roots.** The multi-root `relayout_subtree` loop skipped
   detached nodes and then returned `false` when no group was produced. The
   geometry read treated that as an incremental decline and ran a full layout
   although no connected node needed layout.
2. **Empty dirty set after a full restyle outside the read.** Full restyles
   triggered in `try_paint_patch`/pump cleared `layout_dirty`/`flush_dirty` and
   bumped `geom_epoch`/`layout_full` in `state.rs`. The r144 diff lived only
   inside `flush_layout`, so a later geometry read saw `dirty=0` with
   `geom_epoch != boxes_epoch` and ran a full layout. `mark_dirty` and
   `mark_sheets_dirty` also pre-bumped the geometry epoch; `mark_node_dirty`
   bumped it without adding a dirty root.

Changes:

- `state.rs`: the full-restyle branch now clones the old style map, diffs old
  vs new computed styles, and adds only layout-affecting/new/removed nodes (plus
  pending text/DOM roots) to `layout_dirty`/`flush_dirty`. `geom_epoch` and
  `layout_full` move only when a layout root exists; paint-only full restyles
  set `paint_full` and keep boxes current. `mark_dirty`/`mark_sheets_dirty` no
  longer pre-bump the geometry epoch. `mark_node_dirty` adds its target as a
  layout root. Overflow-queued text mutations keep their parent as a layout
  root.
- `page.rs`: removed the duplicate r144 diff from `flush_layout`. If the dirty
  set has no connected node and `flush_tree` is valid for the viewport, layout
  is not full and anchor positioning is not used, the read sets
  `layout_key`/`boxes_epoch` and returns the cached boxes without layout.
- `veyra-layout/src/layout.rs`: if every dirty root is detached, the incremental
  wrapper returns `true` with no box work instead of `false`.

Test: `geometry_flush_full_restyle` keeps the mixed-resize and paint-only full
restyle checks, and adds two zero-layout-work checks (a detached dirty root and
`mark_dirty()` full restyle with no layout change) asserting flush counters do
not move. `fixed_height_and_transform_ticks_match_full_layout_exactly` still
passes.

### After diagnostic (same one-run setup)

| Metric | Before | After |
|---|---:|---:|
| Geometry flushes / full | 151 / 26 | 146 / 7 |
| Flush layout ms | 23,467.8 | 16,340.4 |
| Full flush layout ms | 6,366.8 (26) | 2,324.1 (7) |
| `clientWidth` flushes / full / ms | 107 / 26 / 17,631.5 | 101 / 7 / 10,499.9 |
| Full flushes with `dirty=0` | 6 | **0** |
| Detached-only reads returned cached | 0 | **11** |
| `movie_player` full flushes | 20 | **4** |

Remaining 7 full flushes: 3 `the candidate width inputs changed`,
3 `the candidate block has a transform` (two reached through the promoted
`ytd-page-manager` flex ancestor), and 1 other. On `movie_player`, the remaining
4 are 2 width-input declines, 1 candidate-transform decline and 1
flex-ancestor/transform decline. Transform and width-input declines were left
unchanged as requested.

## 2. Offline — `scripts/offline_bench.mjs`, 5 runs each

`RUNS=5 WAIT=8000 FRAMES=20`, fixtures `watch_like_bench.html` and
`flex_ancestor_bench.html`. min / median / spread.

| Fixture | Side | wall ms | layout ms | flush layout ms | full | flush full | boxes laid | paint diff / errors |
|---|---|---|---:|---:|---:|---:|---:|---:|---|
| watch-like | base | 2215.2 / 2539.0 / 852.2 | 990 / 1084 / 448 | 903.2 / 1028.4 / 329.8 | 1 | 0 | 27,611 | 0 / 0 |
| watch-like | branch | 2213.5 / 2966.4 / 1209.4 | 992 / 1358 / 582 | 869.7 / 1164.4 / 568.0 | 1 | 0 | 27,611 | 0 / 0 |
| flex | base | 1898.1 / 2218.6 / 456.9 | 736 / 841 / 120 | 640.7 / 777.1 / 201.7 | 1 | 0 | 45,060 | 0 / 0 |
| flex | branch | 1833.1 / 2010.9 / 625.1 | 686 / 734 / 235 | 649.0 / 700.6 / 232.2 | 1 | 0 | 45,060 | 0 / 0 |

Both fixtures already had 15 flush calls and 0 full flushes; the r145 paths are
not exercised there. Structural counts and boxes laid are identical and paint
diff/errors are 0. The watch-like branch median is higher but inside the larger
spread (1209.4 vs difference 427.4 ms); flex branch median is lower (difference
207.7 ms inside larger spread 625.1 ms). Offline is neutral, with noisy runs;
no regression beyond spread.

## 3. Live interleaved A/B — 8 base + 8 branch, strict alternating

Command: `perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ'
--width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`. Loadavg and
`nproc` (4) are logged before/after every attempt in `ab-progress.log`; loadavg
was about 0.3–1.4 through the sequence. Valid runs are pos 1..16 in strict
alternation `B A B A B A B A B A B A B A B A`. Branch pos 2 attempt 1 settled
with recs=3 (wall 123.3 s) and was rejected; attempt 2 was valid. All 16 valid
runs had settled true, meta true, metaText 1226, recs 4, paint diff 0, errors 0.

| Pos | Run | wall s | layout s | flush s / full | full | subtree | load s | worst stall s | flush calls | recs | paint / errors |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 1 | base-1 | 98.7 | 31.2 | 31.6 / 24 | 6 | 31 | 10.9 | 9.6 | 148 | 4 | 0 / 0 |
| 2 | branch-1 | 61.6 | 21.7 | 21.7 / 8 | 9 | 30 | 12.3 | 6.2 | 148 | 4 | 0 / 0 |
| 3 | base-2 | 58.6 | 17.8 | 19.9 / 26 | 6 | 28 | 13.4 | 4.1 | 149 | 4 | 0 / 0 |
| 4 | branch-2 | 61.8 | 22.2 | 26.2 / 7 | 9 | 30 | 9.1 | 5.0 | 158 | 4 | 0 / 0 |
| 5 | base-3 | 68.9 | 20.5 | 23.7 / 24 | 7 | 29 | 12.3 | 4.4 | 157 | 4 | 0 / 0 |
| 6 | branch-3 | 61.7 | 24.6 | 22.5 / 7 | 8 | 28 | 10.3 | 7.0 | 154 | 4 | 0 / 0 |
| 7 | base-4 | 67.3 | 22.4 | 22.5 / 25 | 7 | 28 | 10.9 | 8.2 | 149 | 4 | 0 / 0 |
| 8 | branch-4 | 85.7 | 21.5 | 20.2 / 9 | 7 | 31 | 9.5 | 8.5 | 147 | 4 | 0 / 0 |
| 9 | base-5 | 59.8 | 19.1 | 17.1 / 24 | 7 | 29 | 11.4 | 3.8 | 127 | 4 | 0 / 0 |
| 10 | branch-5 | 73.4 | 23.0 | 20.9 / 7 | 7 | 29 | 9.2 | 5.5 | 146 | 4 | 0 / 0 |
| 11 | base-6 | 89.8 | 25.9 | 23.3 / 25 | 8 | 29 | 9.8 | 8.2 | 152 | 4 | 0 / 0 |
| 12 | branch-6 | 69.8 | 26.3 | 18.2 / 9 | 8 | 29 | 8.1 | 6.0 | 146 | 4 | 0 / 0 |
| 13 | base-7 | 67.0 | 22.5 | 26.4 / 24 | 5 | 31 | 11.0 | 4.5 | 148 | 4 | 0 / 0 |
| 14 | branch-7 | 72.3 | 27.3 | 18.6 / 9 | 8 | 29 | 9.7 | 4.9 | 165 | 4 | 0 / 0 |
| 15 | base-8 | 80.2 | 28.8 | 31.2 / 23 | 6 | 30 | 14.5 | 6.7 | 153 | 4 | 0 / 0 |
| 16 | branch-8 | 63.2 | 26.1 | 21.2 / 8 | 8 | 31 | 10.8 | 5.5 | 144 | 4 | 0 / 0 |

Summary valid runs (min / median / spread):

| Metric | Base | Branch | Median difference | Larger spread | Separated? |
|---|---|---|---:|---:|---|
| wall s | 58.56 / 68.09 / 40.14 | 61.60 / 66.53 / 24.08 | 1.56 | 40.14 | no |
| layout s | 17.77 / 22.43 / 13.44 | 21.48 / 23.77 / 5.79 | 1.34 | 13.44 | no |
| flush s | 17.12 / 23.53 / 14.47 | 18.19 / 21.09 / 7.99 | 2.44 | 14.47 | no |
| flush full passes | 23.0 / 24.0 / 3.0 | 7.0 / 8.0 / 2.0 | 16.0 | 3.0 | **yes** |
| full passes | 5.0 / 6.5 / 3.0 | 7.0 / 8.0 / 2.0 | 1.5 | 3.0 | no |
| subtree passes | 28.0 / 29.0 / 3.0 | 28.0 / 29.5 / 3.0 | 0.5 | 3.0 | no |
| load s | 9.81 / 11.17 / 4.73 | 8.14 / 9.59 / 4.20 | 1.58 | 4.73 | no |
| worst frame stall s | 3.81 / 5.62 / 5.78 | 4.91 / 5.72 / 3.61 | 0.10 | 5.78 | no |
| flush calls | 127 / 149 / 30 | 144 / 147.5 / 21 | 1.5 | 30 | no |

**Flush-full separate strongly** (median 24 → 8, difference 16 > larger spread
3; all 8 pairs lower by 15–19). Wall, layout, flush, full-pass, load and stall
medians do not separate. Wall and layout medians are slightly higher but inside
the spread, so the branch is not slower beyond spread. Full passes are higher
in every pair (sum +12, median +1.5, inside spread) — report this plainly: the
change reduces full geometry flushes but does not lower full page rebuilds.

### Per-pair deltas (branch − base), secondary check

| Pair | wall s | layout s | flush s | flush full | full passes | flush calls |
|---|---:|---:|---:|---:|---:|---:|
| base-1 vs branch-1 | -37.10 | -9.52 | -9.87 | -16 | +3 | 0 |
| base-2 vs branch-2 | +3.24 | +4.43 | +6.31 | -19 | +3 | +9 |
| base-3 vs branch-3 | -7.18 | +4.05 | -1.22 | -17 | +1 | -3 |
| base-4 vs branch-4 | +18.36 | -0.89 | -2.39 | -16 | 0 | -2 |
| base-5 vs branch-5 | +13.59 | +3.88 | +3.83 | -17 | 0 | +19 |
| base-6 vs branch-6 | -19.95 | +0.47 | -5.16 | -16 | 0 | -6 |
| base-7 vs branch-7 | +5.31 | +4.78 | -7.74 | -15 | +3 | +17 |
| base-8 vs branch-8 | -16.93 | -2.75 | -9.99 | -15 | +2 | -9 |
| **Sum** | **-40.66** | **+4.45** | **-26.23** | **-131** | **+12** | **+25** |
| **Mean** | **-5.08** | **+0.56** | **-3.28** | **-16.38** | **+1.50** | **+3.13** |
| **Median** | **+3.24** | **+3.88** | **-2.39** | **-16** | **+1.5** | **+1.5** |
| **Branch lower count** | **4/8** | **3/8** | **6/8** | **8/8** | **0/8** | **4/8** |

Per pairs, wall is a wash (sum −40.7 s, mean −5.1 s, median +3.2 s, 4/8
wins); flush is lower in 6/8 (median −2.4 s) and flush-full is lower in 8/8
(median −16); layout is slightly higher (median +3.9 s, 3/8 wins) and full
passes are higher in all 8. No wall or layout speed claim is made.

## 4. Merge, release, gates

**Merge: yes** — offline is neutral (structural counts identical, differences
inside spread) and live is not slower beyond spread; merge commit is on `main`.
The live win is the strong flush-full reduction (24 → 8 median, 8/8 pairs lower);
wall and layout medians do not separate and full passes are higher.

**Release `0.2.0-alpha.5`: no.** Neither wall nor layout median separates by
more than the larger spread (wall 1.56 < 40.14; layout 1.34 < 13.44), so no
version bump or release was cut. `0.2.0-alpha.4` remains latest.

### Gates on `main` after merge

_PENDING gates._
