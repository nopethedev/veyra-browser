# YouTube watch page — r144 geometry-read flushes

Base: `main` `23a9fa2e007b5a7df551d598b2d7f1310966a33a` (r143 merged, no alpha.5).
Branch: `r144-geometry-reads`. Diagnostic command:
`perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`
with `VEYRA_PROFILE_JS=1 VEYRA_DEBUG_GEOMETRY=1 VEYRA_DEBUG_FLUSH=1`
(`profile-before.out`, `profile-before.err`, `js-profile-before.txt`).

## 1. Remaining geometry-read profile (before)

One live watch run: wall 65,547.7 ms, layout 20,262 ms, **147 geometry flushes**
taking **19,343.7 ms**, **26 full** and 121 incremental. The layout component
inside those flushes is 5,511.9 ms for full flushes and 11,818.8 ms for
incremental flushes; full flushes total 6,075.2 ms including style.

All 26 full flushes were triggered by `clientWidth`. Full-flush dirty-set
histogram: dirty=0: 10, dirty=1: 11, dirty=2: 3, dirty=3: 1, dirty=7: 1.

### Ranked by getter

| Getter | Flushes | Full | Total ms | Max ms | Avg ms |
|---|---:|---:|---:|---:|---:|
| `clientWidth` | 102 | 26 | 12,037.6 | 1,176.5 | 118.0 |
| `offsetWidth` | 25 | 0 | 3,247.7 | 730.0 | 129.9 |
| `scrollHeight` | 7 | 0 | 2,424.7 | 1,298.0 | 346.4 |
| `getBoundingClientRect` | 11 | 0 | 1,154.6 | 396.3 | 105.0 |
| `scrollWidth` | 1 | 0 | 478.6 | 478.6 | 478.6 |
| `offsetTop` | 1 | 0 | 0.4 | 0.4 | 0.4 |
| `clientHeight`, `offsetHeight` | 0 | 0 | 0 | — | — |

`clientHeight` and `offsetHeight` did not trigger a flush in this run. The
inner viewport getters `innerWidth`/`innerHeight` read the stored viewport in
`bindings.rs` and never flush. `scrollTop`/`scrollLeft` were already changed in
r143 to skip `flush_layout`. The remaining size/position getters trigger
`Page::flush_layout` synchronously; their flush cost is the time shown above.

### Top nodes

| Getter | Node | Flushes | Full | Total ms | Max ms |
|---|---|---:|---:|---:|---:|
| `clientWidth` | `div#movie_player` | 75 | 20 | 6,550.5 | 622.5 |
| `clientWidth` | `ytd-menu-renderer` | 9 | 1 | 2,798.5 | 1,176.5 |
| `scrollHeight` | `ytd-item-section-renderer` | 3 | 0 | 2,392.0 | 1,298.0 |
| `offsetWidth` | `ytd-button-renderer` | 4 | 0 | 1,535.4 | 431.8 |
| `clientWidth` | `html` | 7 | 3 | 1,347.6 | 697.5 |
| `offsetWidth` | `ytd-text-inline-expander#description-inline-expander` | 12 | 0 | 862.9 | 730.0 |
| `clientWidth` | `body` | 2 | 2 | 544.3 | 461.9 |
| `offsetWidth` | `ytd-text-inline-expander#inline-expander` | 6 | 0 | 312.8 | 165.2 |
| `scrollWidth` | `div` (ytChipBar scroll container) | 1 | 0 | 478.6 | 478.6 |

`div#movie_player` is the largest single-node consumer: 75/147 flushes and
33.9% of geometry-flush time. Ten of its flushes, plus the `html`/`body` full
flushes, occur with an empty dirty set after `restyle_dirty` takes its full
cascade branch (more than 256 dirty roots or a changed document sheet), which
clears `layout_dirty`/`flush_dirty` and forces a whole-document layout.

## 2. Fix

Changed `Page::flush_layout` in `crates/veyra-engine/src/page.rs`:

- Before a pending restyle, keep the old computed-style map (`Rc` clone, cheap)
  and the pending dirty roots.
- If the restyle actually took the full-cascade branch (`full_restyles`
  increased), diff old vs new computed styles. Only nodes whose style changed
  in a layout-affecting way (or that are new/removed, or were pending dirty
  roots before the restyle) become dirty roots. Pure paint changes
  (`ComputedStyle::same_layout`) do not dirty layout.
- If the diff leaves no dirty roots, sync `layout_key`/`boxes_epoch` and return
  without layout, because the existing boxes are still exact.
- Otherwise pass those roots to the existing `relayout_subtree` incremental
  path. If it declines (transform/width-input/etc.), the existing full-layout
  fallback runs, so correctness is preserved. `layout_full` remains set for the
  later paint/rebuild pass.

No change was made to transform or width-input declines. `dom_api.rs` has no
instrumentation left in the branch.

Tests:
- Existing exact-equality test `fixed_height_and_transform_ticks_match_full_layout_exactly`
  still passes.
- New `crates/veyra-engine/tests/geometry_flush_full_restyle.rs` (fixture
  `tests/fixtures/geometry_flush_full_restyle.html`) forces a >256-root full
  restyle inside `clientHeight` reads with a fixed-height change: it asserts the
  new size is returned, `box_check` `exact_diff=0`, and the read used the
  incremental path (full-layout count unchanged). A second full restyle that
  changes only color asserts the read does not call layout at all.

## 3. Offline — `scripts/offline_bench.mjs`, 5 runs each

`RUNS=5 WAIT=8000 FRAMES=20`, fixtures `watch_like_bench.html` and
`flex_ancestor_bench.html` (the r143 "flex" fixture). min / median / spread.

| Fixture | Side | wall ms | layout ms | flush layout ms | full | flush full | boxes laid | paint diff / errors |
|---|---|---|---:|---:|---:|---:|---:|---:|---|
| watch-like | base | 2299.6 / 2372.7 / 202.8 | 1034 / 1077 / 144 | 948.6 / 972.3 / 86.6 | 1 | 0 | 27,611 | 0 / 0 |
| watch-like | branch | 2327.8 / 2377.6 / 121.1 | 1042 / 1049 / 62 | 918.1 / 948.6 / 81.9 | 1 | 0 | 27,611 | 0 / 0 |
| flex | base | 1714.5 / 1741.0 / 161.0 | 637 / 666 / 76 | 601.6 / 607.2 / 85.7 | 1 | 0 | 45,060 | 0 / 0 |
| flex | branch | 1744.1 / 1825.6 / 287.6 | 642 / 675 / 109 | 601.5 / 637.3 / 136.1 | 1 | 0 | 45,060 | 0 / 0 |

Both fixtures already had 15 flush calls and 0 full flushes before this change;
the new full-restyle path is not exercised by these fixtures. Wall median
differences (+4.9 ms watch-like, +84.6 ms flex) are inside the larger spread
(watch-like 202.8, flex 287.6), with identical full passes, flush calls, boxes
laid, paint diff 0 and errors 0: offline is neutral, not a regression beyond
spread.

## 4. Live interleaved A/B — 8 base + 8 branch, strict alternating

Command: `perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ'
--width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`. Loadavg
and `nproc` (4) are logged before/after every run in `ab-progress.log`; raw
logs are `ab-{side}-{idx}-pos{pos}.log/.err`.

Pos 1 (base-1) settled with only 3 recommendations (`metaText` 1226, paint
diff 0, errors 0) and was rejected as invalid. It was replaced by an appended
base run at pos 17; the 16 valid runs are pos 2..17, which strictly alternate
`B A B A B A B A B A B A B A B A` (starting with branch) with 8 base and 8
branch runs. Every valid run had settled true, full watch metadata, recs 4,
metaText 1226, paint diff 0, errors 0.

| Pos | Run | wall s | layout s | flush s / full | full | subtree | paint / errors | settled | probe meta / recs | load s | worst stall s | flush calls |
|---:|---|---:|---:|---:|---:|---:|---|---|---|---:|---:|---:|
| 2 | branch-1 | 71.2 | 20.7 | 21.2 / 24 | 7 | 29 | 0 / 0 | true | true / 4 | 10.4 | 5.5 | 153 |
| 3 | base-2 | 53.2 | 18.9 | 26.9 / 26 | 8 | 29 | 0 / 0 | true | true / 4 | 8.6 | 9.2 | 163 |
| 4 | branch-2 | 40.5 | 15.8 | 15.5 / 26 | 7 | 29 | 0 / 0 | true | true / 4 | 7.8 | 2.7 | 147 |
| 5 | base-3 | 66.2 | 20.3 | 24.9 / 28 | 8 | 28 | 0 / 0 | true | true / 4 | 9.2 | 2.8 | 155 |
| 6 | branch-3 | 61.9 | 21.3 | 21.6 / 26 | 8 | 29 | 0 / 0 | true | true / 4 | 8.9 | 3.7 | 156 |
| 7 | base-4 | 68.8 | 18.0 | 23.4 / 27 | 8 | 29 | 0 / 0 | true | true / 4 | 8.8 | 4.6 | 158 |
| 8 | branch-4 | 57.4 | 23.0 | 21.9 / 23 | 8 | 30 | 0 / 0 | true | true / 4 | 9.7 | 3.6 | 150 |
| 9 | base-5 | 73.2 | 23.4 | 25.0 / 27 | 7 | 30 | 0 / 0 | true | true / 4 | 10.8 | 5.0 | 157 |
| 10 | branch-5 | 71.3 | 19.9 | 22.6 / 25 | 7 | 28 | 0 / 0 | true | true / 4 | 8.6 | 6.9 | 150 |
| 11 | base-6 | 67.3 | 17.9 | 19.6 / 28 | 8 | 29 | 0 / 0 | true | true / 4 | 9.0 | 4.9 | 151 |
| 12 | branch-6 | 77.2 | 23.6 | 28.0 / 26 | 8 | 28 | 0 / 0 | true | true / 4 | 11.3 | 3.2 | 156 |
| 13 | base-7 | 53.1 | 21.3 | 20.5 / 26 | 7 | 31 | 0 / 0 | true | true / 4 | 8.3 | 4.2 | 148 |
| 14 | branch-7 | 65.1 | 18.2 | 23.1 / 24 | 8 | 28 | 0 / 0 | true | true / 4 | 8.7 | 3.4 | 157 |
| 15 | base-8 | 57.2 | 20.7 | 22.4 / 27 | 6 | 30 | 0 / 0 | true | true / 4 | 8.3 | 4.4 | 152 |
| 16 | branch-8 | 64.1 | 24.0 | 27.5 / 23 | 8 | 29 | 0 / 0 | true | true / 4 | 9.4 | 4.8 | 161 |
| 17 | base-9 | 59.2 | 19.6 | 22.9 / 28 | 6 | 30 | 0 / 0 | true | true / 4 | 10.5 | 6.4 | 154 |

Loadavg stayed ~0.7–1.1 on 4 CPUs throughout (see `ab-progress.log`).

Summary valid runs (min / median / spread):

| Metric | Base (pos 3,5,7,9,11,13,15,17) | Branch (pos 2,4,6,8,10,12,14,16) | Median difference | Larger spread | Separated? |
|---|---|---|---:|---:|---|
| wall s | 53.13 / 62.69 / 20.09 | 40.50 / 64.62 / 36.73 | 1.93 | 36.73 | no |
| layout s | 17.85 / 19.95 / 5.54 | 15.83 / 20.99 / 8.18 | 1.04 | 8.18 | no |
| flush s | 19.62 / 23.13 / 7.28 | 15.51 / 22.23 / 12.49 | 0.90 | 12.49 | no |
| flush full passes | 26.0 / 27.0 / 2.0 | 23.0 / 24.5 / 3.0 | 2.5 | 3.0 | no |
| full passes | 6.0 / 7.5 / 2.0 | 7.0 / 8.0 / 1.0 | 0.5 | 2.0 | no |
| subtree passes | 28.0 / 29.5 / 3.0 | 28.0 / 29.0 / 2.0 | 0.5 | 3.0 | no |
| load s | 8.25 / 8.90 / 2.51 | 7.78 / 9.17 / 3.55 | 0.27 | 3.55 | no |
| worst frame stall s | 2.78 / 4.73 / 6.41 | 2.72 / 3.63 / 4.16 | 1.10 | 6.41 | no |
| flush calls | 148 / 154.5 / 15 | 147 / 154.5 / 14 | 0 | 15 | no |

Live wall, layout, flush and full-pass medians do **not** separate by more than
the larger spread. Branch flush medians are lower (flush 22.23 vs 23.13 s,
flush full 24.5 vs 27.0), but wall and layout medians are slightly higher
(+1.93 s wall, +1.04 s layout) and all differences are inside spread. The
branch is not slower beyond spread. No live speed claim is made; the page did
not freeze (worst branch frame 3.63 s median vs base 4.73 s, both within spread;
no load regression).

## 5. Merge, release, gates

**Merge: yes** — merge commit `928b1b4` (branch commit `ea06182`) on `main`.
Offline is neutral (all differences within larger spread, identical structural
counts, paint diff 0/errors 0) and live is not slower beyond spread.

**Release `0.2.0-alpha.5`: no.** Neither live wall nor layout median separates
by more than the larger spread (wall 1.93 < 36.73; layout 1.04 < 8.18), so no
version bump was made and no release was cut. `0.2.0-alpha.4` remains latest.

### Gates on `main` after merge (`928b1b4`)

| Gate | Result | Log |
|---|---|---|
| `cargo test --workspace` run 1 | exit 0, 920 passed, 0 failed, 1 ignored (95 suites) | `gates-cargo-test-run1.log` |
| `cargo test --workspace` run 2 | exit 0, 920 passed, 0 failed, 1 ignored (95 suites) | `gates-cargo-test-run2.log` |
| `scripts/layout_conformance.mjs` | 155/155 match Chromium, exit 0 | `gates-layout-conformance.log` |
| `scripts/testsite_check.mjs` | Veyra 164/164, Chromium 164/164, exit 0 | `gates-testsite-check.log` |
| testsite perf (`--paintcheck --rowmut --boxcheck --bottomcheck --scrollcheck=24`) | insert/remove/settle stages boxes_diff 0, table_diff 0, metrics/text/image/content/exact diff 0; bottom differing_bytes 0; paint diff 0; scroll maxdiff 0; errors 1 = expected `boom-test` timer; exit 0 | `gates-testsite-perf.log` |
| 3 clean watch evals | all exit 0, meta true, recs 4, metaText 1226, zero timer/step/promise/Uncaught/error lines; elements 3468 / 3453 / 3472. Eval 2 first attempt hit a transient page `Uncaught (in promise) Error: Bj` and was rerun clean with a fresh HOME; attempt kept as `eval-clean-2-unclean-attempt.log` | `eval-clean-1..3.log` |
| 3 consecutive paint-diff-0 runs | all exit 0, paint diff 0, errors 0, settled true, meta true, recs 4; wall 65.4 / 66.2 / 68.3 s, layout 20.4 / 22.6 / 23.7 s, flush 23.9 / 26.1 / 22.8 s, full 9 / 7 / 8, flush full 25 / 26 / 25 | `paint-run-1..3.log` |

All gate commands ran on `main` after the merge with `CARGO_TARGET_DIR` under
`$HOME`; loadavg stayed ~0.5–2.4 on 4 CPUs (`gates-progress.log`).

## 6. Disk

- Before cleanup after gates: 58 GB free (`df -h /workspace`, 42 GB used,
  42%): `$HOME/target-r144` 33 GB (release plus cargo-test debug), copied
  `$HOME/target-r144-base` 1.1 GB, repo `target/release/veyra` 28 MB.
- Final after cleanup: **91 GB free** (`df -h /workspace`, 7.3 GB used, 8%).
  Removed both r144 target dirs, repo `target`, temp eval homes and the local
  testsite server log. Kept runtime sysroots, browser cache, evidence
  (`artifacts/youtube/r144`, 536 KB), and the pre-existing untracked
  `veyra-android-v0.2.0-alpha.4.apk`. `git status` shows no modified or
  untracked files from this round after the evidence commit; the only
  remaining untracked file is that pre-existing alpha.4 APK.
