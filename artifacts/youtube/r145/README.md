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

| Metric | Before | After (final code) |
|---|---:|---:|
| Geometry flushes / full | 151 / 26 | 166 / 16 |
| Flush layout ms | 23,467.8 | 36,392.5 |
| Full flush layout ms | 6,366.8 (26) | 9,098.8 (16) |
| `clientWidth` flushes / full / ms | 107 / 26 / 17,631.5 | 101 / 9 / 13,615.1 |
| Full flushes with `dirty=0` | 6 | **0** |
| Detached-only reads returned cached | 0 | **9** |
| `movie_player` full flushes | 20 | **5** |

The before run settled with recs=4/metaText=1226; the after diagnostic settled
on a different watch variant (recs=3/metaText=1247, more elements), so single-
run time and flush totals are not like-for-like. The category counts are: zero
empty-dirty full flushes, zero detached-only full flushes, 9 detached-only reads
returned from cache, and fewer `movie_player` full flushes (20 → 5).

Remaining 16 full flushes on final code: 3 `the candidate width inputs
changed`, 11 transform declines (10 reached through the promoted
`ytd-page-manager` flex ancestor, 1 `the candidate block has a transform`),
1 `a following sibling cannot be shifted rigidly`, 1 other. On `movie_player`,
the remaining 5 are 2 width-input declines, 1 candidate-transform decline,
1 flex-ancestor/transform decline and 1 following-sibling decline. Transform
and width-input declines were left unchanged as requested.

## 2. Offline — `scripts/offline_bench.mjs`, 5 runs each

`RUNS=5 WAIT=8000 FRAMES=20`, fixtures `watch_like_bench.html` and
`flex_ancestor_bench.html`. min / median / spread.

| Fixture | Side | wall ms | layout ms | flush layout ms | full | flush full | boxes laid | paint diff / errors |
|---|---|---|---:|---:|---:|---:|---:|---:|---|
| watch-like | base | 2164.2 / 2237.2 / 115.4 | 971 / 1010 / 78 | 877.8 / 905.9 / 34.0 | 1 | 0 | 27,611 | 0 / 0 |
| watch-like | branch | 2274.9 / 2395.3 / 401.9 | 1016 / 1073 / 174 | 931.6 / 973.7 / 165.2 | 1 | 0 | 27,611 | 0 / 0 |
| flex | base | 1741.3 / 1813.1 / 154.7 | 649 / 696 / 96 | 596.9 / 646.1 / 97.3 | 1 | 0 | 45,060 | 0 / 0 |
| flex | branch | 1758.5 / 1815.3 / 135.5 | 653 / 693 / 87 | 621.3 / 660.4 / 81.6 | 1 | 0 | 45,060 | 0 / 0 |

Both fixtures already had 15 flush calls and 0 full flushes; the r145 paths are
not exercised there. Structural counts and boxes laid are identical and paint
diff/errors are 0. Watch-like branch wall median is higher by 158.1 ms but
inside the larger spread (401.9 ms); flex wall differs by 2.2 ms inside spread
(154.7 ms). Offline is neutral, with noisy runs; no regression beyond spread.

## 3. Live interleaved A/B — 8 base + 8 branch, strict alternating

Command: `perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ'
--width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`. Loadavg and
`nproc` (4) are logged before/after every attempt in `ab-progress.log`; loadavg
was about 0.35–1.0 through the sequence. Valid runs are pos 1..16 in strict
alternation `B A B A B A B A B A B A B A B A`. Branch pos 2 attempt 1 was
rejected (invalid attempt log kept); attempt 2 was valid. All 16 valid runs had
settled true, meta true, metaText 1247, recs 4, paint diff 0, errors 0.

| Pos | Run | wall s | layout s | flush s / full | full | subtree | load s | worst stall s | flush calls | recs | paint / errors |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 1 | base-1 | 60.9 | 20.1 | 21.1 / 24 | 7 | 31 | 8.4 | 3.7 | 147 | 4 | 0 / 0 |
| 2 | branch-1 | 63.6 | 15.9 | 19.3 / 9 | 8 | 29 | 11.5 | 4.1 | 156 | 4 | 0 / 0 |
| 3 | base-2 | 63.6 | 21.2 | 21.1 / 24 | 7 | 29 | 8.4 | 3.2 | 150 | 4 | 0 / 0 |
| 4 | branch-2 | 70.4 | 21.2 | 23.3 / 9 | 6 | 30 | 9.3 | 5.7 | 153 | 4 | 0 / 0 |
| 5 | base-3 | 55.8 | 16.6 | 18.3 / 25 | 8 | 27 | 9.8 | 2.4 | 153 | 4 | 0 / 0 |
| 6 | branch-3 | 48.0 | 18.5 | 17.8 / 9 | 8 | 29 | 7.4 | 3.7 | 148 | 4 | 0 / 0 |
| 7 | base-4 | 65.9 | 23.8 | 19.8 / 26 | 8 | 29 | 10.2 | 5.3 | 150 | 4 | 0 / 0 |
| 8 | branch-4 | 65.0 | 18.2 | 23.1 / 11 | 7 | 31 | 9.4 | 3.0 | 156 | 4 | 0 / 0 |
| 9 | base-5 | 62.7 | 17.9 | 19.7 / 23 | 7 | 29 | 8.3 | 4.6 | 149 | 4 | 0 / 0 |
| 10 | branch-5 | 48.7 | 13.2 | 17.7 / 5 | 7 | 27 | 5.7 | 3.2 | 117 | 4 | 0 / 0 |
| 11 | base-6 | 74.7 | 23.5 | 24.0 / 24 | 7 | 30 | 9.8 | 6.9 | 155 | 4 | 0 / 0 |
| 12 | branch-6 | 67.3 | 22.1 | 22.7 / 9 | 6 | 30 | 7.7 | 3.9 | 155 | 4 | 0 / 0 |
| 13 | base-7 | 75.2 | 18.9 | 23.3 / 26 | 8 | 28 | 8.7 | 5.4 | 155 | 4 | 0 / 0 |
| 14 | branch-7 | 62.5 | 22.3 | 19.5 / 9 | 8 | 29 | 8.3 | 4.6 | 150 | 4 | 0 / 0 |
| 15 | base-8 | 63.8 | 19.7 | 23.1 / 24 | 7 | 31 | 9.9 | 3.7 | 149 | 4 | 0 / 0 |
| 16 | branch-8 | 109.5 | 24.9 | 21.6 / 8 | 8 | 28 | 8.1 | 42.4 | 153 | 4 | 0 / 0 |

Summary valid runs (min / median / spread):

| Metric | Base | Branch | Median difference | Larger spread | Separated? |
|---|---|---|---:|---:|---|
| wall s | 55.84 / 63.70 / 19.33 | 48.00 / 64.31 / 61.49 | 0.60 | 61.49 | no |
| layout s | 16.56 / 19.90 / 7.29 | 13.16 / 19.87 / 11.76 | 0.03 | 11.76 | no |
| flush s | 18.33 / 21.11 / 5.69 | 17.67 / 20.55 / 5.63 | 0.56 | 5.69 | no |
| flush full passes | 23.0 / 24.0 / 3.0 | 5.0 / 9.0 / 6.0 | 15.0 | 6.0 | **yes** |
| full passes | 6.0 / 7.0 / 1.0 | 6.0 / 7.5 / 2.0 | 0.5 | 2.0 | no |
| subtree passes | 27.0 / 29.0 / 4.0 | 27.0 / 29.0 / 4.0 | 0.0 | 4.0 | no |
| load (1 min) | 0.35 / 0.96 / 0.67 | 0.81 / 0.99 / 0.20 | 0.03 | 0.67 | no |
| worst stall s | 2.42 / 4.15 / 4.50 | 2.98 / 3.97 / 39.44 | 0.18 | 39.44 | no |
| flush calls | 147 / 150 / 8 | 117 / 153 / 39 | 3.0 | 39.0 | no |

**Flush-full separate strongly** (median 24 → 9, difference 15 > larger spread
6; all 8 pairs lower by 15–18). Wall, layout, flush, full-pass, load, stall and
flush-call medians do not separate. Wall, layout, flush and full-pass medians
are within spread, so the branch is not slower beyond spread. Full passes are
slightly higher in median (7 → 7.5, inside spread) — the change reduces full
geometry flushes, not full page rebuilds.

### Per-pair deltas (branch − base), secondary check

| Pair | wall s | layout s | flush s | flush full | full passes | flush calls |
|---|---:|---:|---:|---:|---:|---:|
| base-1 vs branch-1 | +2.70 | -4.21 | -1.86 | -15 | +1 | +9 |
| base-2 vs branch-2 | +6.80 | +0.04 | +2.22 | -15 | -1 | +3 |
| base-3 vs branch-3 | -7.84 | +1.99 | -0.50 | -16 | 0 | -5 |
| base-4 vs branch-4 | -0.83 | -5.68 | +3.35 | -15 | -1 | +6 |
| base-5 vs branch-5 | -13.99 | -4.70 | -2.03 | -18 | 0 | -32 |
| base-6 vs branch-6 | -7.34 | -1.34 | -1.35 | -15 | -1 | 0 |
| base-7 vs branch-7 | -12.67 | +3.48 | -3.87 | -17 | 0 | -5 |
| base-8 vs branch-8 | +45.66 | +5.21 | -1.47 | -16 | +1 | +4 |
| **Sum** | **+12.50** | **-5.22** | **-5.52** | **-127** | **-1** | **-20** |
| **Mean** | **+1.56** | **-0.65** | **-0.69** | **-15.88** | **-0.13** | **-2.5** |
| **Median** | **-4.09** | **-0.65** | **-1.41** | **-15.5** | **0.0** | **+1.5** |
| **Branch lower count** | **5/8** | **4/8** | **6/8** | **8/8** | **3/8** | **3/8** |

Per pairs, wall is a wash (sum +12.5 s driven by one branch outlier at pos 16,
median −4.1 s, 5/8 wins); flush is lower in 6/8 (median −1.4 s, sum −5.5 s);
flush-full is lower in 8/8 (median −15.5); layout is a wash (sum −5.2 s, 4/8
wins). No wall or layout speed claim is made.

## 4. Merge, release, gates

**Merge: yes** — offline is neutral (structural counts identical, differences
inside spread) and live is not slower beyond spread; the first merge commit is
`cc037ef`. A test gate then caught a child-removal regression from the new
detached-root fast path (`layout_flush::removing_a_box_reflows_before_the_next_read`
expected 30, got 0): removing an element made only the now-detached removed
node a layout root. The follow-up fix in `state.rs` adds the surviving parent as
a layout root on `childList` removals in both queue paths; the test passes, and
the offline and live A/B numbers above were re-run with the fixed binary. The
follow-up fix is merged into `main` in a second real merge commit (hash in the
gates section).

**Release `0.2.0-alpha.5`: no.** Neither wall nor layout median separates by
more than the larger spread (wall 0.60 < 61.49; layout 0.03 < 11.76), so no
version bump or release was cut. `0.2.0-alpha.4` remains latest.

### Gates on `main` after merge

Main after both merges: `67d2a9f` (follow-up merge); first merge `cc037ef`;
branch fix commit `c7760a8`. All logs are in this folder.

| Gate | Result | Log |
|---|---|---|
| `cargo test --workspace` run 1 | rc=0, 920 passed, 0 failed | `gates-cargo-test-run1.log` |
| `cargo test --workspace` run 2 | rc=0, 920 passed, 0 failed | `gates-cargo-test-run2.log` |
| Layout conformance | 155/155 cases match Chromium | `gates-layout-conformance.log` |
| Testsite check | veyra 164/164 pass, chromium 164/164 pass; `RESULT: OK` | `gates-testsite-check.log` |
| Testsite perf | ROWCHECK insert/remove/settle boxes/table/metrics/text/image/content/exact diff 0; BOTTOMCHECK differing_bytes 0; `paint_check_diff=0`; `scroll_check_maxdiff=0`; `errors=1` (expected `boom-test`) | `gates-testsite-perf.log` |
| Clean watch eval 1 | rc=0, WATCH_PROBE meta true, metaText 1250, recs 4; no timer/step/promise/Uncaught error line | `eval-clean-1.log` |
| Clean watch eval 2 | rc=0, meta true, metaText 1247, recs 4; no error line | `eval-clean-2.log` |
| Clean watch eval 3 | rc=0, meta true, metaText 1247, recs 4; no error line | `eval-clean-3.log` |
| Paint run 1 | rc=0, paint diff 0, errors 0, settled true, meta true, recs 4 | `paint-run-1.log` |
| Paint run 2 | rc=0, paint diff 0, errors 0, settled true, meta true, recs 4 | `paint-run-2.log` |
| Paint run 3 | rc=0, paint diff 0, errors 0, settled true, meta true, recs 4 | `paint-run-3.log` |

The first attempt of clean eval 1 hit the transient YouTube
`Uncaught (in promise) Error: Bj` (the same flake class as r144). That failed
log is kept as `eval-clean-1.log.failed-attempt1`; the eval was rerun with a
fresh HOME and is the clean `eval-clean-1.log` above. The 3 paint runs are
consecutive and all have `paint_check_diff=0`.

Disk: before gates/cleanup `/workspace` had 42G used, 57G free (42%). Cleanup
removed `$HOME/target-r145` (33G), `$HOME/target-r145-base` (1.1G), repo
`target` (28M) and temp eval HOMEs. After cleanup: **7.3G used, 91G free (8%)**.
Git tree is clean except the pre-existing untracked
`veyra-android-v0.2.0-alpha.4.apk`.
