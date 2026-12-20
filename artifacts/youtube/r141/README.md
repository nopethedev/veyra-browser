# r141 — incremental auto-height flex ancestor reflow

Base: `main` at `f688639` (`v0.2.0-alpha.4`). Branch: `fix/layout-declines-r141`.
Branch commit `ebda756`; merged into `main` with a real merge commit
`9649997c339abe4d9abc9ebb195c4f78b5eb3a22` (pushed). No version bump and no
release this round. Temporary APK workflow commits `84e1194` and `7decbea`
were removed from `main` after the upload.

## 1. Decline histogram on the live watch page

Diagnostic: `VEYRA_DEBUG_INCREMENTAL=1 perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`.

### Before (`main` `f688639`, `hist-before-1.*`)

Total declines **54**, accepted **138**. Top reason was **flex ancestor box changed (24)**.

| Decline reason | Count |
|---|---:|
| a flex ancestor box changed | 24 |
| a fixed-height candidate changed its box | 11 |
| flex inputs, child count or scrollbars changed | 8 |
| the candidate block has a transform | 6 |
| the candidate width inputs changed | 3 |
| the candidate block is translucent | 1 |
| an absolute candidate is anchored by right or bottom | 1 |

`full_layouts=25`, `subtree_layouts=12`, settled true, errors 0, paint diff 0.

### After (`hist-trial4.*`, same code as merged branch)

Total declines **22**, accepted **166**, nonzero-delta accepts **23**. The flex
ancestor reason is **0**:

| Decline reason | Count |
|---|---:|
| a fixed-height candidate changed its box | 11 |
| the candidate block has a transform | 6 |
| the candidate width inputs changed | 3 |
| the candidate block is translucent | 1 |
| an absolute candidate is anchored by right or bottom | 1 |

`full_layouts=7`, `subtree_layouts=28`, settled true, errors 0, paint diff 0.

### Fix

- `flex_ancestor_path` returns the **outermost** flex ancestor instead of the
  nearest one.
- Promoted flex reflow now allows height change: `rect.x/y/w` stay exact and
  `rect.h` must be finite and non-negative; content x/y/w and `scroll_size.w`
  stay exact while `scroll_size.h` must be finite. The height delta propagates
  through the existing `!same_box` ancestor/sibling path and `finish_tree`.
- `flex_subtree_ok` was relaxed: the candidate root and surviving children
  matched by `(node, pseudo)` keep their flex inputs and scrollbars, while
  additions, removals and geometry changes inside the reflowed subtree are
  allowed.

Unprovable cases remain full layout: fixed-height candidates, transforms,
width input changes, translucent blocks, and absolute right/bottom anchors.

## 2. Offline benchmarks (5 runs each)

### Existing watch-like fixture — neutral (no win)

| Metric min / median / spread | Base | Branch |
|---|---:|---:|
| wall_ms | 3019.3 / 3109.0 / 315.3 | 3068.6 / 3180.5 / 175.7 |
| layout_ms | 969 / 1008 / 99 | 1004 / 1038 / 55 |
| full_layouts | 1 / 1 / 0 | 1 / 1 / 0 |
| flush_layout_full | 15 / 15 / 0 | 15 / 15 / 0 |
| boxes_laid | 28267 / 28267 / 0 | 27611 / 27611 / 0 |

Wall median difference 71.5 ms < larger spread 315.3 ms. Both do 1 normal
full layout and 15 full-fallback flushes. All runs paint diff 0, errors 0.

### New `tests/fixtures/flex_ancestor_bench.html` — clear win

2,500 static guide rows outside the `#page` flex subtree, 600 rows inside the
flex `#primary`, 200 recommendations, 15 ticks that toggle wrapped text and
read geometry.

| Metric min / median / spread | Base | Branch |
|---|---:|---:|
| wall_ms | 2251.1 / 2285.7 / 77.1 | 1924.4 / 1954.2 / 118.7 |
| layout_ms | 869 / 877 / 40 | 653 / 658 / 62 |
| flush_layout_ms | 893 / 897.3 / 34 | 865 / 877 / 37.2 |
| paint_ms | 222 / 230 / 23 | 193 / 198 / 19 |
| full_layouts | 9 / 9 / 0 | 1 / 1 / 0 |
| subtree_layouts | 7 / 7 / 0 | 15 / 15 / 0 |
| flush_layout_calls / full | 15 / 15 | 15 / 15 |
| dirty_roots_collected | 15 / 15 / 0 | 15 / 15 / 0 |
| boxes_laid | 12607 / 12607 / 0 | 45060 / 45060 / 0 |
| paint diff / errors | 0 / 0 | 0 / 0 |

Wall median difference 331.5 ms > larger spread 118.7 ms; layout median
difference 219 ms > larger spread 62 ms; full passes 9 → 1. Clear offline win.

## 3. Interleaved live A/B (6 base + 6 branch, alternating)

Sequence `B A A B B A A B B A A B`, release `perf_page` on
`https://www.youtube.com/watch?v=dQw4w9WgXcQ`, `1024x768 --wait=6000
--frames=20 --paintcheck=1`. Loadavg logged before/after every run in
`ab-progress.log`; range start `0.17 0.41 0.74`, peak `1.31 1.14 0.99`, end
`1.03 1.09 1.01`.

| Pos | Run | wall s | layout s | full | subtree | flush ms / full | paint diff / errors | settled | probe metaText / recs | loadavg before → after |
|---:|---|---:|---:|---:|---:|---:|---|---|---|---|
| 1 | base-1 | 94.0 | 45.7 | 22 | 16 | 42.3 / 79 | 0 / 0 | true | 1247 / 4 | 0.17 0.41 0.74 → 0.89 0.61 0.78 |
| 2 | branch-1 | 78.4 | 22.9 | 7 | 28 | 36.3 / 61 | 0 / 0 | true | 1247 / 4 | 0.89 0.61 0.78 → 0.96 0.70 0.80 |
| 3 | branch-2 | 69.3 | 22.2 | 7 | 28 | 28.9 / 52 | 0 / 0 | true | 1247 / 4 | 0.96 0.70 0.80 → 0.99 0.78 0.82 |
| 4 | base-2 | 146.6 | 60.2 | 19 | 20 | 65.2 / 82 | 0 / 0 | true | 1247 / 3 | 0.99 0.78 0.82 → 0.98 0.87 0.85 |
| 5 | base-3 | 87.6 | 36.8 | 27 | 11 | 44.1 / 72 | 0 / 0 | true | 1247 / 4 | 0.98 0.87 0.85 → 1.01 0.93 0.88 |
| 6 | branch-3 | 75.9 | 21.8 | 7 | 28 | 28.5 / 50 | 0 / 0 | true | 1247 / 4 | 1.01 0.93 0.88 → 1.02 0.95 0.90 |
| 7 | branch-4 | 78.3 | 23.7 | 8 | 29 | 28.4 / 51 | 0 / 0 | true | 1247 / 4 | 1.02 0.95 0.90 → 1.15 1.01 0.92 |
| 8 | base-4 | 127.9 | 51.1 | 22 | 16 | 63.2 / 79 | 0 / 0 | true | 1247 / 4 | 1.15 1.01 0.92 → 1.31 1.14 0.99 |
| 9 | base-5 | 97.9 | 29.7 | 21 | 16 | 45.1 / 79 | 0 / 0 | true | 1247 / 4 | 1.31 1.14 0.99 → 1.18 1.15 1.01 |
| 10 | branch-5 | 66.4 | 25.9 | 9 | 28 | 34.6 / 56 | 0 / 0 | true | 1247 / 4 | 1.18 1.15 1.01 → 1.08 1.13 1.01 |
| 11 | branch-6 | 87.2 | 24.5 | 8 | 32 | 49.7 / 72 | 0 / 0 | true | 1247 / 3 | 1.08 1.13 1.01 → 1.06 1.11 1.01 |
| 12 | base-6 | 85.0 | 28.0 | 22 | 14 | 39.0 / 78 | 0 / 0 | true | 1247 / 4 | 1.06 1.11 1.01 → 1.03 1.09 1.01 |

All 12 runs: paint diff 0, errors 0, settled true, meta true. Probe recs was 3
on base-2 and branch-6 and 4 on the other 10 runs.

| Metric min / median / spread | Base | Branch | Median difference | Larger spread | Separated? |
|---|---:|---:|---:|---:|---|
| wall (ms) | 85036.9 / 95969.0 / 61593.1 | 66429.4 / 77145.5 / 20763.2 | 18823.5 | 61593.1 | no |
| layout (ms) | 27999 / 41246.5 / 32238 | 21756 / 23322 / 4162 | 17924.5 | 32238 | no |
| full document passes | 19 / 22 / 8 | 7 / 7.5 / 2 | 14.5 | 8 | yes |
| subtree layouts | 11 / 16 / 9 | 28 / 28 / 4 | 12 | 9 | yes |
| flush_layout_ms | 38979.5 / 44632.4 / 26224.3 | 28404.8 / 31777.8 / 21335.1 | 12854.7 | 26224.3 | no |
| flush calls | 154 / 159.5 / 18 | 144 / 153.5 / 35 | 6 | 35 | no |
| flush full fallbacks | 72 / 79 / 10 | 50 / 54 / 22 | 25 | 22 | yes |
| paint (ms) | 3197 / 4183.5 / 4699 | 4150 / 6506.5 / 4438 | 2323 | 4699 | no |

The branch wall and layout medians are lower, but both differences are smaller
than the larger spread, so **no live speed claim** is made. The branch is not
slower beyond spread. Full document passes separate clearly (22 → 7.5) and
full-fallback flushes drop (79 → 54).

## 4. Merge decision

**Merge: yes** — merge commit `9649997c339abe4d9abc9ebb195c4f78b5eb3a22`.

Reason: the deterministic flex-ancestor offline bench is a clear win (wall and
layout medians separate by more than the larger spread; full passes 9 → 1),
and the live A/B is not slower beyond spread. The existing watch-like offline
fixture is neutral. No new crates, no DRM, no limit or correctness weakening.

## 5. Gates on `main` (`9649997`)

| Gate | Result | Log |
|---|---|---|
| `cargo test --workspace` run 1 | exit 0, 918 passed, 0 failed, 1 ignored (93 suites) | `gates-cargo-test-run1.log` |
| `cargo test --workspace` run 2 | exit 0, 918 passed, 0 failed, 1 ignored (93 suites) | `gates-cargo-test-run2.log` |
| `scripts/layout_conformance.mjs` | 155/155 match Chromium, exit 0 | `gates-layout-conformance.log` |
| `scripts/testsite_check.mjs` | Veyra 164/164, Chromium 164/164, exit 0 | `gates-testsite-check.log` |
| testsite perf (`--paintcheck --rowmut --boxcheck --bottomcheck --scrollcheck=24`) | paint diff 0, scroll maxdiff 0, row/table/metrics/text/image/content diffs 0, bottom diff 0; errors 1 = expected `boom-test` timer | `gates-testsite-perf.log` |
| 3 clean watch evals | all exit 0, meta true, recs 4, zero timer/step/promise/Uncaught/error lines; metaText/elements 1247/3578, 1250/3494, 1247/3575 | `eval-clean-1..3.log` |
| 3 consecutive paint-diff-0 runs | all paint diff 0, errors 0, settled true, meta true, recs 4 | `paint-run-1..3.log` |

Note: the two `cargo test` gates require the restored runtime libraries on
`LD_LIBRARY_PATH`. A first attempt without them exited 127 before running
tests; the two logged runs after fixing the path passed back to back with no
file deletion in between.

## 6. APK attachment (release `v0.2.0-alpha.4`, id `489916695`)

The alpha.4 APK is now attached and listed on the release:

- Asset: `veyra-android-v0.2.0-alpha.4.apk`, 25,114,645 bytes,
  SHA-256 `9992b01a5bc6da8a52fc8e10ce5976d1e8a6ffabf368f11f86288166999d5012`
  (matches the local file and the asset digest returned by GitHub).
- Upload route: temporary branch `tmp-alpha4-apk` at `0284910` held
  `dist/veyra-android-v0.2.0-alpha.4.apk`; temporary workflow
  `attach-alpha-apk-temp.yml` (run `50636997724`, conclusion `success`)
  downloaded that commit URL, verified SHA-256, and uploaded with
  `gh release upload --clobber`. The temporary branch was deleted and the
  workflow was removed from `main`.
- Release notes were updated: the APK section now says attached, and the
  "not attached yet" / "NOT attached" text is gone.

## 7. Disk

- Before r141: ~93 GB free on `/workspace`.
- After toolchains and gates, before cleanup: 59 GB free (`df -h /workspace`,
  40 GB used).
- Final after cleanup: **92 GB free** (`df -h /workspace`, 6.2 GB used, 7%).
