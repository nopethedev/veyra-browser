# r142 — Fixed-height reflow and transform-only incremental updates

Base: `cf641f3` on `main`. Branch: `r142-fixed-height` at `d4cbabe`, merged as
`3843df4515f21101619257bbdf479192667f14f2`.

## 1. Live YouTube incremental histogram

Command (`VEYRA_DEBUG_INCREMENTAL=1`):

```
perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1
```

| Decline reason | Before (`main` `cf641f3`) | After (final branch) |
|---|---:|---:|
| `a fixed-height candidate changed its box` | 11 | **0** |
| `the candidate block has a transform` | 6 | 4 |
| `the candidate width inputs changed` | 3 | 3 |
| `an absolute candidate is anchored by right or bottom` | 3 | **0** |
| `the candidate block is translucent` | 1 | **0** |
| **Declines total** | **24** | **7** |
| **Accepted total** | **172** | **198** (incl. 4 transform-only) |

Key accepted cases after the change: `ytp-chrome-bottom` is picked as an absolute
`h=56 -> 56` candidate (`delta=0`, no decline), 11 fixed-height `div h=56 -> 56`
updates are accepted in place, and 4 transform-only updates are accepted by the
new fast path. `hist-before.*` and `hist-after.*` are the debug and PERF logs.

Single diagnostic run (not a benchmark):

| Run | wall ms | layout ms | full | subtree | flush calls | flush full | paint diff | errors | settled | probe |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|---|
| before (`cf641f3`) | 60,527.4 | 20,595 | 7 | 30 | 151 | 54 | 0 | 0 | true | metaText 1247, recs 4, elements 3395 |
| after (final branch) | 67,729.9 | 26,561 | 8 | 28 | 155 | 39 | 0 | 0 | true | metaText 1226, recs 4, elements 3551 |

The first diagnostic with transform changes still refused entirely was
120,250.9 ms and 37 full layouts. The transform-only fast path removed that
regression before the final diagnostic and A/B.

## 2. What became incremental, what is refused, and why

### Fixed-height (`crates/veyra-layout/src/layout.rs`)

- Absolute candidates are now laid out through `engine.layout_absolute`, the
  same border-box forced-height path as a full pass. This fixes the old
  `ytp-chrome-bottom` box mismatch (56 px layout vs 59 px in the previous
  incremental path) and lets an absolute box change height and y (for bottom
  anchoring) and measure static-position offsets.
- An absolute candidate is refused if it changes width, x, or scrollbars, or
  if the new height is not finite and non-negative. Its descendants are
  re-laid out by `layout_absolute`.
- An in-flow fixed-height candidate may change **only its height, in place**.
  x/y/width must be finite and exact within 0.5 px, and scrollbars must stay
  unchanged. The height delta exists already and propagates to following
  siblings and auto-height ancestors through the existing delta path; the
  tree finishes because the delta is non-zero.
- Refusals: `"an absolute candidate changed width, x or scrollbars"` and
  `"a fixed-height candidate changed more than its height"`. The old
  fixed-height decline and the old absolute right/bottom decline are gone;
  static-position offsets are handled by `layout_absolute`. Unprovable or mixed
  cases still take full layout.

### Transform-only (`try_relayout_transform_only`)

- Accepted only when every dirty node is a connected element whose old vs new
  computed style differs **only** in `transform`, `transform_functions`, and
  `transform_origin` (normalising those fields on the old style must equal the
  new style).
- The new style is patched onto the existing layout boxes, row/cell/table
  caches are cleared, `tree.last_damage_full = true`, and `finish_tree` runs.
  `finish_tree` recomputes hit-test boxes, metrics, scroll/content sizes and
  paint bounds, so hit testing and scroll size cannot stay stale. A persisted
  `paint_full` flag (set with full damage in `DomState`, consumed and cleared in
  `Page::rebuild`) forces a full repaint so transform pixels match a full pass.
- Refused: any mixed/other style or structural change still takes the old
  candidate path (remaining live declines: `"the candidate block has a
  transform"` 4, where transform is combined with other dirty work; `"the
  candidate width inputs changed"` 3). A width change can reflow descendants,
  so it is not treated as paint/compositing-only.

No new native crates, no DRM/Widevine, no limits increased.

## 3. Equality proof

- New fixture: `tests/fixtures/fixed_height_bench.html` exercises fixed-height
  flow, fixed absolute, `ytp-chrome-bottom`-like absolute box, log/delta
  propagation and transform-only changes (transform also changes scroll
  height).
- New release test:
  `cargo test --release -p veyra-engine --test fixed_height_incremental` —
  `fixed_height_and_transform_ticks_match_full_layout_exactly` runs 15 ticks;
  after each tick it asserts `boxes_diff=0 table_diff=0 metrics_diff=0
  text_diff=0 image_diff=0 content_diff=0 exact_diff=0` and compares the
  incremental paint bytes against an invalidated full repaint byte-for-byte.
  `box_check` now checks boxes, metrics (`border_box`, `border`, `scroll`),
  text, images and content size bit-for-bit and prints `exact_diff=...`.
- Fixture debug run on the final binary: `boxcheck exact_diff=0
  content=1024.00x814.25`, `paint_check_diff=0`, `errors=0`. Accepted messages
  include fixed-flow/fixed-abs/log height changes, `chrome h56->56 delta=0`,
  and transform-only updates. The remaining duplicate declines/full layouts in
  that debug run come from later page paint/rebuild passes; the test still
  proves every tick is exact and paint-identical.

## 4. Offline benchmarks and live A/B

### Offline (final branch binary vs base `cf641f3`), 5 runs each, min / median / spread

| Fixture | Side | wall ms | layout ms | full passes | subtree passes | flush full fallbacks | boxes_laid |
|---|---|---|---:|---:|---:|---:|---:|---:|
| `flex_ancestor_bench` | base | 2159.3 / 2284.7 / 349.0 | 711 / 783 / 136 | 1 / 1 / 0 | 15 / 15 / 0 | 15 / 15 / 0 | 45,060 |
| `flex_ancestor_bench` | branch | 1921.4 / 1975.7 / 145.8 | 654 / 663 / 40 | 1 / 1 / 0 | 15 / 15 / 0 | 15 / 15 / 0 | 45,060 |
| `watch_like_bench` | base | 3031.0 / 3215.0 / 278.0 | 974 / 1041 / 97 | 1 / 1 / 0 | 15 / 15 / 0 | 15 / 15 / 0 | 27,611 |
| `watch_like_bench` | branch | 3018.7 / 3064.4 / 174.0 | 970 / 979 / 57 | 1 / 1 / 0 | 15 / 15 / 0 | 15 / 15 / 0 | 27,611 |

Both fixtures are equal-or-faster on the branch medians (flex wall −309.0 ms,
layout −120.0 ms; watch-like wall −150.6 ms, layout −62.0 ms), but the
wall/layout differences are **within** the larger spread on both fixtures
(flex: 309.0 < 349.0 and 120.0 < 136.0; watch-like: 150.6 < 278.0 and
62.0 < 97.0), so there is no wall/layout speed claim from these two fixtures.
Both fixtures take the same full/subtree pass counts and boxes_laid.

### Live interleaved A/B, 6 + 6, sequence `B A A B B A A B B A A B`

Command: `perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ'
--width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`.
Every run exited 0, paint diff 0, errors 0, settled true, meta true; 11 of 12
probes had recs 4, branch-2 had recs 3 (meta true). Loadavg was logged before
and after each run; all were low (~0.2–1.0). Position 2 was resumed after a
runner restart (the duplicate START line in `ab-progress.log` is the killed
attempt; the logged run started at 15:48:08).

| Pos | Run | wall s | layout s | full | subtree | flush ms / full | paint diff / errors | settled | probe meta / recs | loadavg before → after |
|---:|---|---:|---:|---:|---:|---:|---:|---|---|---|
| 1 | base-1 | 106.1 | 24.6 | 7 | 31 | 51.7 / 66 | 0 / 0 | true | true / 4 | 0.82 1.44 1.37 → 0.91 1.24 1.30 |
| 2 | branch-1 | 78.7 | 21.4 | 7 | 28 | 32.6 / 46 | 0 / 0 | true | true / 4 | 0.20 0.86 1.15 → 0.82 0.89 1.13 |
| 3 | branch-2 | 102.3 | 30.5 | 7 | 32 | 54.5 / 51 | 0 / 0 | true | true / 3 | 0.82 0.89 1.13 → 0.96 0.92 1.10 |
| 4 | base-2 | 75.0 | 17.1 | 8 | 28 | 35.3 / 64 | 0 / 0 | true | true / 4 | 0.96 0.92 1.10 → 0.97 0.93 1.08 |
| 5 | base-3 | 92.0 | 24.1 | 7 | 29 | 28.2 / 52 | 0 / 0 | true | true / 4 | 0.97 0.93 1.08 → 0.83 0.90 1.05 |
| 6 | branch-3 | 69.8 | 18.9 | 7 | 29 | 35.9 / 47 | 0 / 0 | true | true / 4 | 0.83 0.90 1.05 → 0.94 0.91 1.04 |
| 7 | branch-4 | 68.4 | 20.2 | 7 | 29 | 28.4 / 40 | 0 / 0 | true | true / 4 | 0.94 0.91 1.04 → 1.01 0.95 1.04 |
| 8 | base-4 | 67.7 | 17.7 | 8 | 29 | 32.9 / 62 | 0 / 0 | true | true / 4 | 1.01 0.95 1.04 → 0.97 0.95 1.02 |
| 9 | base-5 | 78.2 | 19.6 | 8 | 28 | 35.7 / 64 | 0 / 0 | true | true / 4 | 0.97 0.95 1.02 → 1.00 0.97 1.01 |
| 10 | branch-5 | 58.5 | 19.5 | 6 | 29 | 26.3 / 37 | 0 / 0 | true | true / 4 | 1.00 0.97 1.01 → 0.98 0.97 1.01 |
| 11 | branch-6 | 80.1 | 30.7 | 8 | 33 | 44.7 / 48 | 0 / 0 | true | true / 4 | 0.98 0.97 1.01 → 0.92 0.96 1.00 |
| 12 | base-6 | 56.3 | 19.0 | 7 | 30 | 30.0 / 51 | 0 / 0 | true | true / 4 | 0.92 0.96 1.00 → 0.93 0.96 1.00 |

Summary (min / median / spread):

| Metric | Base | Branch | Median difference | Larger spread | Separated? |
|---|---|---|---:|---:|---|
| wall s | 56.3 / 76.6 / 49.8 | 58.5 / 74.3 / 43.7 | 2.4 | 49.8 | no |
| layout s | 17.1 / 19.3 / 7.5 | 18.9 / 20.8 / 11.9 | 1.5 | 11.9 | no |
| full passes | 7 / 7.5 / 1 | 6 / 7 / 2 | 0.5 | 2 | no |
| subtree passes | 28 / 29 / 3 | 28 / 29 / 5 | 0 | 5 | no |
| flush ms | 28.2 / 34.1 / 23.6 | 26.3 / 34.2 / 28.1 | 0.1 | 28.1 | no |
| flush full fallbacks | 51 / 63 / 15 | 37 / 46.5 / 14 | 16.5 | 15 | **yes** |

Live wall and layout medians do **not** separate by more than the larger
spread, and the branch is not slower beyond spread. The live full-fallback
flush count does separate (63 → 46.5), and the reason histogram drops from 24
to 7 declines.

**Merge: yes** — merge commit `3843df4515f21101619257bbdf479192667f14f2`.
The offline fixtures are equal-or-faster on medians with no regression, live is
not slower beyond spread, correctness is proven bit-for-bit, and the live
histogram and full-fallback flush count show the intended reduction. No
wall/layout speed claim is made.

**Release `0.2.0-alpha.5`: no.** Live wall and layout medians do not separate
by more than the larger spread (and full passes alone do not count), so no
release was cut and no version bump was made. `0.2.0-alpha.4` remains the
latest release.

## 5. Gates on `main` (`3843df4515f21101619257bbdf479192667f14f2`)

| Gate | Result | Log |
|---|---|---|
| `cargo test --workspace` run 1 | exit 0, 919 passed, 0 failed, 1 ignored (94 suites) | `gates-cargo-test-run1.log` |
| `cargo test --workspace` run 2 | exit 0, 919 passed, 0 failed, 1 ignored (94 suites) | `gates-cargo-test-run2.log` |
| `scripts/layout_conformance.mjs` | 155/155 match Chromium, exit 0 | `gates-layout-conformance.log` |
| `scripts/testsite_check.mjs` | Veyra 164/164, Chromium 164/164, exit 0 | `gates-testsite-check.log` |
| testsite perf (`--paintcheck --rowmut --boxcheck --bottomcheck --scrollcheck=24`) | paint diff 0, scroll maxdiff 0, row/table/metrics/text/image/content/exact diffs 0, bottom diff 0; errors 1 = expected `boom-test` timer | `gates-testsite-perf.log` |
| 3 clean watch evals | all exit 0, meta true, recs 4, zero timer/step/promise/Uncaught/error lines; metaText 1226 each, elements 3578 / 3470 / 3576 | `eval-clean-1..3.log` |
| 3 consecutive paint-diff-0 runs | all exit 0, paint diff 0, errors 0, settled true, meta true, recs 4; wall 58.5 / 77.9 / 77.7 s, layout 21.3 / 27.9 / 22.8 s, full 8 / 8 / 7, subtree 28 / 28 / 28, flush full 39 / 47 / 45 | `paint-run-1..3.log` |

Clean watch evals used a fresh temporary `HOME` per run and
`veyra eval <watch-url> <probe> --wait 0 --after 60000 --console`; the probe
polls with `setInterval` and logs `WATCH_PROBE` once metadata `mt > 100` and
4 recommendation nodes are present (the first attempt logged early during
loading with the old selector and was discarded and rerun with the combined
`ytd-compact-video-renderer` + `yt-lockup-view-model` selector).

## 6. Disk

- Before cleanup after the gates: 58 GB free (`df -h /workspace`, 41 GB used,
  mostly the 33 GB debug test target dir).
- Final after cleanup: **91 GB free** (`df -h /workspace`, 7.2 GB used, 8%).
  Removed the r142 build target dirs, the base worktree and copied CLI, and
  `artifacts/gpu-debs`; kept the runtime sysroots, browser cache, evidence logs
  and the untracked alpha.4 APK.
