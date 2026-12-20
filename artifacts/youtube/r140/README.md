# r140 — merge decision round

Branch: `fix/layout-declines-r137` at `a0dcd9f` (continues there; no revert).
Base: main `4fcaa6a` binaries `$T/perf_page-r137-base` / `$T/veyra-r137-base`.

## 1. Interleaved live A/B

Sequence **B A A B B A A B B A A B** (6 base, 6 branch), same conditions:
`1024x768`, `--wait=6000 --frames=20 --paintcheck=1`, settle-gated.
Raw logs: `artifacts/youtube/r140/ab-*-pos*.log`, loadavg `ab-loadavg.log`.

| Pos | Run | wall s | layout s | full | flush s | script s | paint s | evloop s | paint diff | errors | loadavg before | loadavg after |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|
| 1 | base-1 | 108.5 | 41.3 | 22 | n/a | 5.3 | 5.0 | 61.1 | 0 | 0 | 0.25 0.34 0.71 | 0.92 0.57 0.76 |
| 2 | branch-1 | 105.8 | 46.7 | 25 | 45.3 | 6.2 | 4.4 | 76.7 | 0 | 0 | 0.92 0.57 0.76 | 1.02 0.75 0.80 |
| 3 | branch-2 | 93.8 | 36.6 | 25 | 39.1 | 6.5 | 3.4 | 68.3 | 0 | 0 | 1.02 0.75 0.80 | 1.01 0.85 0.84 |
| 4 | base-2 | 96.7 | 41.9 | 23 | n/a | 6.0 | 4.4 | 69.4 | 0 | 0 | 1.01 0.85 0.84 | 1.08 0.93 0.87 |
| 5 | base-3 | 100.1 | 30.0 | 26 | n/a | 5.8 | 4.1 | 61.8 | 0 | 0 | 1.08 0.93 0.87 | 1.03 0.97 0.90 |
| 6 | branch-3 | 124.0 | 47.3 | 23 | 35.6 | 5.9 | 4.4 | 85.4 | 0 | 0 | 1.03 0.97 0.90 | 0.94 0.95 0.91 |
| 7 | branch-4 | 122.2 | 37.4 | 29 | 58.3 | 5.2 | 4.3 | 78.7 | 0 | 0 | 0.94 0.95 0.91 | 1.05 0.99 0.93 |
| 8 | base-4 | 62.2 | 18.9 | 25 | n/a | 4.4 | 2.7 | 39.5 | 0 | 0 | 1.05 0.99 0.93 | 1.08 1.02 0.94 |
| 9 | base-5 | 57.0 | 21.9 | 26 | n/a | 4.0 | 3.0 | 45.5 | 0 | 0 | 1.08 1.02 0.94 | 1.05 1.02 0.96 |
| 10 | branch-5 | 77.5 | 29.1 | 22 | 28.3 | 3.9 | 3.1 | 45.4 | 0 | 0 | 1.05 1.02 0.96 | 1.09 1.04 0.98 |
| 11 | branch-6 | 86.0 | 35.1 | 21 | 30.9 | 4.0 | 3.3 | 49.1 | 0 | 0 | 1.09 1.04 0.98 | 1.01 1.03 0.99 |
| 12 | base-6 | 62.9 | 25.9 | 26 | n/a | 3.9 | 3.6 | 51.8 | 0 | 0 | 1.01 1.03 0.99 | 1.02 1.03 1.00 |

All 12 runs: paint diff 0, errors 0, settled=true, watch=true, meta=true, recs=4.
Base-4 had `metaText=357` in the settle probe (meta true, recs 4); all others
had `metaText=1247`. Base lacks the r139 flush counters (`n/a`).

| Metric | Base min / median / spread | Branch min / median / spread | Result |
|---|---:|---:|---|
| wall_ms | 56959 / 79803 / 51532 | 77464 / 99803 / 46549 | difference 20000 < larger spread 51532 → **not worse beyond spread** |
| layout_ms | 18931 / 27984 / 22995 | 29109 / 37004 / 18195 | difference 9020 < larger spread 22995 → within spread |
| full passes | 22 / 25.5 / 4 | 21 / 24 / 8 | branch median 1.5 fewer |
| paint_ms | 2739 / 3856 / 2264 | 3082 / 3841 / 1341 | difference 15 < spread, even |
| boxes_laid | 5039 / 6402 / 2672 | 1147 / 7694 / 7909 | within spread |
| dirty_roots_collected | 183 / 183 / 10 | 163 / 180.5 / 31 | branch lower median |

Interleaved result: branch median wall is 20.0 s higher, but the larger spread
is 51.5 s (drift run 8–12 is much faster for both), and layout/full passes are
within spread. **No branch regression beyond spread.**

## 2. Big-DOM attribute-dirty stress case

Fixture: `tests/fixtures/attr_stress_bench.html`. 30,210 elements, 200
`.sub` sections × 150 cells, flex layout, scroll container, fixed 56px player
chrome. 20 rounds: each round sets one non-style `alt` attribute on 100 cells
in 100 distinct subtrees (2,000 mutations total across 200 subtrees), then
reads `offsetHeight` and `getBoundingClientRect().height` on all 200 subtrees.
Runner: `FIXTURE=tests/fixtures/attr_stress_bench.html RUNS=5 WAIT=8000
FRAMES=20 node scripts/offline_bench.mjs`. Logs: `bigdom-base.log`,
`bigdom-branch.log`. All runs paint diff 0 and errors 0.

| Metric | Base min / median / spread | Branch min / median / spread | Result |
|---|---:|---:|---|
| wall_ms | 5268.6 / 5484.4 / 235 | 3165.1 / 3404.8 / 320.8 | branch 2080 ms faster > larger spread 320.8 → **not slower, win** |
| layout_ms | 2063 / 2124 / 112 | 154 / 159 / 56 | branch much lower normal layout |
| full passes | 21 / 21 / 0 | 1 / 1 / 0 | branch 1 normal full pass |
| subtree layouts | 0 / 0 / 0 | 20 / 20 / 0 | 20 geometry-read flushes |
| flush_layout_ms | n/a | 1990.1 / 2133.7 / 201 | branch flush work is separate; total layout work still lower wall |
| flush calls / full | n/a | 20 / 20 | all 20 flushes used full fallback |
| dirty_roots_collected | 2000 / 2000 / 0 | 2000 / 2000 / 0 | same mutation count |
| boxes_laid | 0 / 0 / 0 | 2000 / 2000 / 0 | base binary reports 0 here (its counter is only updated on subtree/incremental path) |
| paint diff / errors | 0 / 0 | 0 / 0 | pass |

Branch is **not slower** on the big-DOM stress case. Dirty roots stack to 100 per
round, and `relayout_subtree` falls back to full layout every round
(`flush_layout_full=20`), yet the branch is still 2.08 s faster on wall because
it avoids the 21 normal full passes. **No cap was needed and no cap was added.**
(If a future case is slower, the intended cap is 32 dirty roots per flush:
clear dirty roots and take one full layout.)

## 3. Flaky test fix

`crates/veyra-engine/tests/settings_page.rs`:
`user_scripts_run_before_page_scripts_and_respect_their_match` now sets
`browser.profile = Some(dir.join("profile.tsv"))` and calls
`browser.load_profile()` immediately after `Browser::new`, so its settings load
from the test temp dir (default `user_scripts=true`) and never read or write
`~/.veyra/settings.tsv`. The sandbox test is isolated the same way, and the
folder picker test already did this. `grep` shows no other engine test depends
on the real settings file (the picker test still sets `HOME` only for the
browse-folder sequence and restores it).

Verified with a deliberately leaked `~/.veyra/settings.tsv` containing
`user_scripts=0`: `cargo test --workspace` passed twice in a row with no manual
deletion between runs (`cargo-test-run1.log`, `cargo-test-run2.log`), 918
passed, 0 failed, 1 ignored each time.

## 4. Merge decision

**Merge yes.** Interleaved live A/B: median not worse beyond spread (wall
difference 20.0 s < larger spread 51.5 s; layout difference 9.0 s < spread
23.0 s). Big-DOM stress: branch not slower (2.08 s faster). No dirty-root cap
needed. r139 offline benchmark win remains: wall 5946.4 → 4103.2 ms, layout
2854 → 1357 ms, full passes 9 → 1.
