# r139 — profile, non-layout fix, deterministic offline benchmark

Branch: `fix/layout-declines-r137` (continues from `ebaf2fc`; no merge).
Base binary: `$T/perf_page-r137-base` / `$T/veyra-r137-base` from main `4fcaa6a`.

## 1. Watch page profile before and after

Single full watch, `1024x768`, `--wait=6000 --frames=20 --paintcheck=1`.
Before: `profile-before.out` (branch before this fix). After: `profile-after.out`
(branch with this fix). YouTube live runs are noisy; these are one run each.
`layout_ms` counts layout work in the normal layout path. Geometry reads
(`clientWidth`, `offsetWidth`, `scrollTop`, `getBoundingClientRect`) force a
separate `flush_layout` pass; its time is reported separately and overlaps with
timer/microtask callback time. That is the hidden layout cost.

| Phase | Before | After |
|---|---:|---:|
| wall total | 165.5 s | 90.6 s |
| settle (until metadata/recs ready) | 80.3 s | 48.3 s |
| load | 13.4 s | 11.9 s |
| fetch/DNS/parse | net_fetch 4.3 s (293 calls), parse 4 ms | net_fetch 2.9 s (231 calls), parse 3 ms |
| script eval | 5.26 s | 4.86 s |
| style | 1.79 s | 2.29 s |
| layout (`layout_ms`) + full passes | 64.6 s, 29 full passes | 41.2 s, 25 full passes |
| geometry-read flush (`flush_layout`) | 69.1 s, 179 calls, 104 full | 39.0 s, 149 calls, 69 full |
| paint | 6.99 s | 5.15 s |
| event loop total | 96.0 s | 63.3 s |
| microtask checkpoints | 114 batches, 57.1 s (4,642 jobs) | 121 batches, 31.8 s (4,028 jobs) |
| timer batches | 36 batches, 73.9 s (587 callbacks) | 39 batches, 47.1 s (602 callbacks) |
| scroll stage | 89.0 s | 58.3 s |
| errors / paint diff | 0 / 0 | 0 / 0 |

### Where the "non-layout" time went

The old "layout" number only counted the normal layout path. A large part of
the wall and of timer/microtask callback time was **layout inside geometry-read
flushes**: YouTube scroll handlers (`onThrottledScroll`, `onWatchScroll`) and
timer callbacks read `offsetWidth`, `scrollTop` and `getBoundingClientRect`
after DOM mutations. Each read ran `Page::flush_layout`; when the cached flush
tree could not be reused, it rebuilt the full document layout (104 of 179 calls
before the fix). That work showed up under timer/microtask time, not under
`layout_ms`. In the before sample, 69.1 s was spent in these flushes (plus
normal layout time), which explains most of the ~50 s that looked like
"non-layout".

Top line-level JS hot spots from `VEYRA_PROFILE_JS=1` run
(`profile-before2.out`; bundle-relative line numbers; this profiled run was
slower and network waits vary):

1. `onThrottledScroll:25898` — 3.93 s self (6.1%)
2. `j:7919` — 3.56 s self (5.5%)
3. `qm:1590` — 3.16 s self (4.9%)

Native self-time hot spots in the same profile: `appendChild` 11.9 s (8,152
calls), `bound ready` 6.6 s, `offsetWidth` 5.49 s (30 calls),
`fetch` 3.68 s (239 calls), `getBoundingClientRect` 1.98 s (19 calls).
The geometry getters and DOM appends are the callers of the flush layout path.

## 2. Fix

File: `crates/veyra-engine/src/state.rs`, `DomState::note_mutation`.

Before, a non-style attribute mutation bumped `geom_epoch` but did not record
the target for the geometry-read flush. The flush therefore had no dirty roots
and could only rebuild the full document layout. Now the target element is
added to `flush_dirty` for `kind == "attributes"` when `!style_only`:

```rust
if !style_only {
    self.geom_epoch += 1;
    if m.kind == "attributes" && self.doc.is_element(m.target) {
        self.flush_dirty.insert(m.target);
    }
}
```

`flush_dirty` is drained by `Page::flush_layout`, which tries
`relayout_subtree` on the cached flush tree first; it falls back to full
layout if that fails. I also tried adding the target to `layout_dirty`; that
doubled `dirty_roots_collected` on YouTube (≈190 → ≈400) and `boxes_laid`
(≈7k → ≈15k), so I removed that line and kept only `flush_dirty`. No limit,
step or time budget was weakened.

Movement on the watch sample (one run each, noisy): layout 64.6 → 41.2 s,
full passes 29 → 25, geometry flush 69.1 → 39.0 s, full flushes 104 → 69,
microtask 57.1 → 31.8 s, timer 73.9 → 47.1 s. Wall moved 165.5 → 90.6 s, but
live wall spread is too wide to claim a wall win from one sample. The
provable win is the offline benchmark below.

## 3. Deterministic offline benchmark

Fixture: `tests/fixtures/watch_like_bench.html` (no network). 3,946 elements,
nested flex layout, fixed-height 56px `.ytp-chrome-bottom` player chrome,
scrollable `#comments` container, and a deterministic 15-tick update loop
(chained `setTimeout(..., 10)`): each tick reads geometry and mutates a comment
row's text/height; odd ticks also set a non-style `alt` attribute on an avatar.
Runner: `scripts/offline_bench.mjs` (5 runs, `WAIT=8000 FRAMES=20`,
`--paintcheck=1`, logs loadavg before/after each run, prints min/median/spread,
fails on paint diff or errors). Logs: `offline-base.log`, `offline-branch.log`.

| Run | Variant | wall (ms) | layout (ms) | full / subtree passes | flush (ms) | paint (ms) | paint diff | errors | loadavg before → after |
|---:|---|---:|---:|---|---:|---:|---:|---:|---|
| 1 | base | 6113.5 | 2964 | 9 / 7 | n/a | 119 | 0 | 0 | 0.44 0.51 0.62 → 0.53 0.52 0.62 |
| 2 | base | 5663.4 | 2802 | 9 / 7 | n/a | 103 | 0 | 0 | 0.53 0.52 0.62 → 0.57 0.53 0.62 |
| 3 | base | 6107.6 | 2956 | 9 / 7 | n/a | 117 | 0 | 0 | 0.57 0.53 0.62 → 0.55 0.53 0.62 |
| 4 | base | 5920.1 | 2854 | 9 / 7 | n/a | 110 | 0 | 0 | 0.55 0.53 0.62 → 0.54 0.53 0.62 |
| 5 | base | 5946.4 | 2852 | 9 / 7 | n/a | 114 | 0 | 0 | 0.54 0.53 0.62 → 0.58 0.54 0.62 |
| 1 | branch | 4345.9 | 1398 | 1 / 15 | 2641.2 | 106 | 0 | 0 | 0.78 0.87 0.98 → 0.80 0.87 0.98 |
| 2 | branch | 4103.2 | 1357 | 1 / 15 | 2423.5 | 116 | 0 | 0 | 0.80 0.87 0.98 → 0.75 0.86 0.98 |
| 3 | branch | 3939.6 | 1276 | 1 / 15 | 2361.8 | 97 | 0 | 0 | 0.75 0.86 0.98 → 0.71 0.84 0.97 |
| 4 | branch | 4318.8 | 1416 | 1 / 15 | 2605.8 | 100 | 0 | 0 | 0.71 0.84 0.97 → 0.73 0.85 0.97 |
| 5 | branch | 3885.0 | 1322 | 1 / 15 | 2282.9 | 91 | 0 | 0 | 0.73 0.85 0.97 → 0.69 0.84 0.97 |

All branch rows above are the final binary (only `flush_dirty`; the extra
`layout_dirty` line was removed). Summary:

| Metric | Base min / median / spread | Branch min / median / spread | Separation |
|---|---:|---:|---|
| wall_ms | 5663.4 / 5946.4 / 450.1 | 3885 / 4103.2 / 460.9 | 1843.2 ms > larger spread 460.9 ms → **win** |
| layout_ms | 2802 / 2854 / 162 | 1276 / 1357 / 140 | 1497 ms > larger spread 162 ms → **win** |
| full layouts | 9 / 9 / 0 | 1 / 1 / 0 | -8 full passes |
| subtree layouts | 7 / 7 / 0 | 15 / 15 / 0 | +8 subtree passes |
| flush calls / full | n/a | 15 / 15 | |
| paint_ms | 103 / 114 / 16 | 91 / 100 / 25 | 14 ms < larger spread 25 ms → no claim |
| paint_check_diff / errors | 0 / 0 | 0 / 0 | required checks pass |

Raw per-run lines are in `artifacts/youtube/r139/offline-base.log` and
`offline-branch.log` (all runs paint diff 0 and errors 0).

## 4. `recs=0` check

Three main evals and three branch evals launched at the same time
(`eval-main-{1,2,3}.log`, `eval-branch-{1,2,3}.log`, all exit 0, zero
timer/step/promise errors):

| Binary | Window 1 | Window 2 | Window 3 |
|---|---|---|---|
| main `4fcaa6a` | meta=false, recs=0 | meta=false, recs=0 | meta=true, metaText=1247, **recs=4** |
| branch | meta=true, metaText=0, recs=0 | meta=false, recs=0 | meta=true, metaText=1247, **recs=4** |

Answer: `recs=0` appears on **both** binaries under concurrent load (main 2/3
zero, branch 2/3 zero). It is not branch-specific and not a branch blocker.
Why: under six simultaneous loads the page hydration does not always finish
before the eval window ends. Sequential clean branch runs all completed:

| Run | meta | metaText | recs | elements | title | errors |
|---|---|---:|---:|---:|---|---:|
| `eval-clean-1.log` | true | 1247 | 4 | 3495 | Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster) - YouTube | 0 |
| `eval-clean-2.log` | true | 1247 | 4 | 3491 | same | 0 |
| `eval-clean-3.log` | true | 1247 | 4 | 3493 | same | 0 |

## 5. Five-run YouTube perf, main vs branch

nproc=4. Command per run: `perf_page URL --width=1024 --height=768 --wait=6000
--frames=20 --paintcheck=1`; logs `perf-base-*.log`, `perf-branch-*.log`,
loadavg `perf-loadavg.log`. Base binary lacks the new flush/time counters, so
those cells are `n/a`. All 10 runs: `paint_check_diff=0`, `errors=0`, settled
with `meta=true`, `metaText=1247`, `recs=3–4`.

| Run | wall s | layout s | full | flush s | flush calls/full | script s | paint s | evloop s | paint diff | errors | loadavg before | loadavg after |
|---|---:|---:|---:|---:|---|---:|---:|---:|---:|---:|---|---|
| base-1 | 81.6 | 24.8 | 22 | n/a | n/a | 4.8 | 3.1 | 55.4 | 0 | 0 | 0.89 1.20 1.67 | 0.82 1.07 1.57 |
| base-2 | 69.0 | 16.4 | 23 | n/a | n/a | 4.5 | 3.3 | 50.4 | 0 | 0 | 0.82 1.07 1.57 | 0.95 1.05 1.52 |
| base-3 | 89.0 | 28.4 | 25 | n/a | n/a | 5.2 | 6.3 | 62.8 | 0 | 0 | 0.95 1.05 1.52 | 0.93 1.01 1.44 |
| base-4 | 85.9 | 24.7 | 25 | n/a | n/a | 6.3 | 3.5 | 55.4 | 0 | 0 | 0.93 1.01 1.44 | 0.97 1.00 1.39 |
| base-5 | 100.2 | 50.7 | 22 | n/a | n/a | 5.3 | 5.6 | 70.3 | 0 | 0 | 0.97 1.00 1.39 | 1.01 1.00 1.34 |
| **base median / spread** | **85.9 / 31.1** | **24.8 / 34.3** | **23 / 3** | | | **5.2 / 1.8** | **3.5 / 3.3** | **55.4 / 19.9** | **0 / 0** | **0 / 0** | | |
| branch-1 | 99.3 | 44.9 | 29 | 64.0 | 185/106 | 5.1 | 2.9 | 83.9 | 0 | 0 | 0.66 1.80 1.46 | 1.02 1.50 1.39 |
| branch-2 | 84.4 | 32.0 | 23 | 33.0 | 149/71 | 5.5 | 3.1 | 54.8 | 0 | 0 | 1.02 1.50 1.39 | 1.02 1.36 1.35 |
| branch-3 | 103.3 | 32.4 | 22 | 33.3 | 150/69 | 6.4 | 5.0 | 58.9 | 0 | 0 | 1.02 1.36 1.35 | 1.06 1.26 1.31 |
| branch-4 | 103.2 | 52.7 | 24 | 31.0 | 149/71 | 5.8 | 4.3 | 62.8 | 0 | 0 | 1.06 1.26 1.31 | 0.99 1.15 1.26 |
| branch-5 | 108.5 | 34.9 | 21 | 55.3 | 175/82 | 5.0 | 7.6 | 64.1 | 0 | 0 | 0.99 1.15 1.26 | 1.00 1.09 1.22 |
| **branch median / spread** | **103.3 / 24.1** | **34.9 / 20.7** | **23 / 8** | **33.3 / 33.0** | **150/71** | **5.5 / 1.4** | **4.3 / 4.7** | **62.8 / 29.1** | **0 / 0** | **0 / 0** | | |

YouTube medians: wall 85.9 s base vs 103.3 s branch. Difference 17.4 s is
**smaller than the larger spread (31.1 s)**, so this is **not a proven
separation**; no YouTube speed win is claimed. Branch median layout is higher
than main in this live sample (34.9 vs 24.8 s), with wide spread; YouTube is
used here only as the live regression check (metadata, recs, paint diff,
errors all pass). The deterministic offline benchmark is the claim above.

## 6. Gates

| Gate | Result | Evidence |
|---|---|---|
| `cargo test --workspace` | exit 0, 918 passed, 0 failed, 1 ignored (93 suites) | `gates-cargo-test.log` |
| layout conformance | exit 0, 155/155 cases match Chromium | `gates-layout-conformance.log` |
| testsite check | exit 0, veyra 164/164, chromium 164/164 | `gates-testsite-check.log` |
| testsite perf | exit 0, paint diff 0, row/table/metrics/text/image/content diffs 0, bottom diff 0, scroll maxdiff 0; only expected `boom-test` timer error | `gates-testsite-perf.log` |
| 3 clean watch evals | all meta=true, metaText=1247, recs=4, title correct, zero timer/step/promise errors | `eval-clean-{1,2,3}.log` |
| 3+ consecutive paint diff 0 | all 5 base + all 5 branch YouTube runs, all 5 offline runs each, testsite perf | perf logs |
| no new native crates / no DRM/Widevine | no dependency changes; none added | git diff |

Note: the `settings_page::user_scripts...` test reads/saves
`~/.veyra/settings.tsv`. A prior test run leaves `user_scripts=0` in that file
and makes the next run fail unless the test-generated settings file is removed
first. I removed that generated file and reran: the suite passes. No test or
engine behavior was changed for this.

## 7. Artifacts in this folder

- `profile-before.out/.err`, `profile-before2.out/.err`, `profile-before3.out/.err`,
  `profile-after.out/.err` — watch phase profiles.
- `debug-flush.out/.err` — short debug run showing flush full vs incremental counts.
- `offline-base.log`, `offline-branch.log` — 5-run offline benchmark.
- `eval-main-*.log`, `eval-branch-*.log`, `eval-clean-*.log`, `evals-rc.log` — recs=0 and clean evals.
- `perf-base-*.log`, `perf-branch-*.log`, `perf-loadavg.log` — 5-run YouTube tables.
- `gates-*.log`, `build-final.log` — gates and release build.
