# veyra r148: interpreter microbenchmark and env-free compiled calls

Branch: `r147-nonlayout-wall`, based on local main `a2b9280` (r146 merge
`b63dde1` plus its evidence commit).

- r147 work was first committed on `r147-nonlayout-wall` as WIP commit
  `3020731` (bytecode/runtime/tests plus `artifacts/youtube/r147`).
- A `cloud_git fetch` showed remote `origin/main` (`cf641f3`) was an older
  ancestor of local main `a2b9280`; there was no newer remote change to pull.
  Nothing was overwritten or reverted, and nothing was pushed.

## 1. Microbenchmark

Files added by `e0eca10`:

- `tests/fixtures/interp_microbench.html`: deterministic workload with 8
  batches (4 microtask, 4 timer), 400,000 iterations per batch. It calls tiny
  functions 3,225,000 times in total (`iters*8 + iters/16`), using slotted
  locals/arguments, property gets/sets, comparisons, small loops and 0–3
  argument calls. It reports `ms`, `calls`, `ns_per_call`, and `checksum`
  through `window.__interp_result`.
- `crates/veyra-engine/examples/interp_bench.rs`: loads the fixture, runs it in
  the engine, prints `INTERP {...}`.
- `scripts/interp_microbench.mjs`: strict-alternating 9+9 runner (base/branch
  alternate each run), reports min/median/max/spread and separation. A result
  is separated only when `abs(delta_median) > max(base_spread, branch_spread)`.

Base binary = `a2b9280`; branch binary = `r147-nonlayout-wall`. Each command ran
each side 9 times. Checksum was `31750108` on every run (identical work).

### r147 direct-slot path vs base (`microbench-r147.log`)

| side | min ns/call | median ns/call | max ns/call | spread |
|---|---:|---:|---:|---:|
| base (`a2b9280`) | 1032.696 | 1040.516 | 1128.756 | 96.060 |
| branch (r147) | 556.965 | 578.549 | 605.844 | 48.879 |

`delta_median = -461.967 ns/call`, `larger_spread = 96.060`,
**separated = true**. The r147 fast path passes the microbench gate.

### Final branch (r147 + env-free compiled calls) vs base (`microbench-env.log`)

| side | min ns/call | median ns/call | max ns/call | spread |
|---|---:|---:|---:|---:|
| base (`a2b9280`) | 1070.596 | 1123.635 | 1190.804 | 120.208 |
| branch (final) | 519.866 | 550.705 | 637.872 | 118.006 |

`delta_median = -572.930 ns/call`, `larger_spread = 120.208`,
**separated = true**. Total median ms: base 3623.722, branch 1776.024
(delta -1847.698 ms, spread 387.668 ms, separated). Calls 3,225,000 on both
sides, checksum `31750108`.

The r147 change was therefore not reverted. One further step was kept:
compiled leaf chunks with no environment instructions (`uses_env == false`) now
run without allocating a child `Env` or registering one; `LoadThis` gets the
`this` value directly, and calls with `uses_env == true` still allocate the
environment. Focused tests in `crates/veyra-js/tests/engine.rs`
(`bytecode_direct_slots_*`) check the fast path against the tree-walker for
missing/extra args, `this`, globals, lexical `let`/`const`, nested vars,
mutated closures and property get/set.

Two further steps were measured and **dropped** (not committed):

- Reusing per-call stack/locals `Vec`s in a small pool (`microbench-pool.log`):
  branch median 554.544 ns/call vs the prior 550.705 (base 1163.213,
  delta -608.669, spread 241.999); no separation/improvement, so reverted.
- Inline-cache get/set tweaks on cached receivers, compared directly against
  the env-only binary (`microbench-step3-incremental.log`): base (env-only)
  median 535.618, new median 540.212, delta +4.594 ns/call,
  larger_spread 100.167, **separated = false**, so reverted.

Final code on the branch therefore contains only the r147 WIP and the env-free
compiled-call step (`25574fd`).

## 2. Gates (all passed, logs in this directory)

- `cargo test --workspace` twice: both runs **924 passed, 0 failed**
  (`gates-cargo-test-run1.log`, `gates-cargo-test-run2.log`; no tests removed or
  weakened).
- `scripts/layout_conformance.mjs`: **155/155** cases match Chromium
  (`gates-layout-conformance.log`).
- `scripts/testsite_check.mjs`: **164/164 pass, 0 fail** on both Veyra and
  Chromium (`gates-testsite-check.log`).
- testsite perf (`gates-testsite-perf.log`): `boxes_diff=0`, `table_diff=0`,
  `metrics_diff=0`, `text_diff=0`, `image_diff=0`, `content_diff=0`,
  `exact_diff=0`, `max_delta=0.0000`; ROWCHECK scroll/bottom checks passed
  (`differing_bytes=0`, `scroll_check_maxdiff=0`). `errors=1` is only the
  intentional `boom-test` fixture (`error_sample` contains
  `Uncaught Error: boom-test [line 2]`), identical to r146.
- Live paint runs x3 (`paint-run-1..3.log`): all rc 0, `paint_check_diff=0`,
  `errors=0`, `settled=true`.
- Live clean-HOME eval runs x3 (`eval-clean-1..3.log`): all rc 0, probe
  `meta=true`, `metaText=1247`, `recs=4`.

## 3. Offline benchmarks (9 runs per side, WAIT=8000, FRAMES=20)

| fixture | side | wall min / median / max (ms) | spread (ms) | boxes laid |
|---|---|---:|---:|---:|
| watch_like_bench | base | 2163.6 / 2292.2 / 2526.6 | 363.0 | 27611 (all 9) |
| watch_like_bench | branch | 2228.2 / 2341.8 / 2786.1 | 557.9 | 27611 (all 9) |
| flex_ancestor_bench | base | 1193.1 / 1242.8 / 1424.4 | 231.3 | 24039 (all 9) |
| flex_ancestor_bench | branch | 1159.0 / 1235.7 / 1596.2 | 437.2 | 24039 (all 9) |

All runs had `paint_check_diff=0` and `errors=0`; box counts were identical
across sides and runs. The machine is still noisy: watch-like spread is
**557.9 ms** on branch (363.0 ms base) even at 9 runs, and flex is 437.2 ms
branch; medians do not separate.

## 4. Live 8+8 strict-alternating A/B (watch page)

16/16 runs accepted (all rc 0, all attempts succeeded on attempt 1):
**meta=true, recs=4, paint_check_diff=0, errors=0, settled=true** for every
run. `metaText=1247` on 15 runs; branch-5 had `metaText=1194` (page variant).
Files: `ab-{base,branch}-*-pos*.log`; full per-run and per-pair numbers in
`ab-summary.txt`.

### Side summaries (seconds)

| metric | base min / med / max / spread | branch min / med / max / spread | median delta | separated |
|---|---:|---:|---:|---|
| wall | 55.313 / 64.343 / 93.189 / 37.877 | 45.894 / 51.781 / 64.018 / 18.125 | -12.563 | no |
| layout | 13.428 / 15.792 / 18.371 / 4.943 | 11.874 / 15.212 / 17.844 / 5.970 | -0.580 | no |
| script | 3.287 / 3.941 / 5.216 / 1.929 | 3.141 / 3.471 / 3.919 / 0.778 | -0.470 | no |
| timers | 8.414 / 11.383 / 13.748 / 5.333 | 8.458 / 8.990 / 10.015 / 1.557 | -2.394 | no |
| microtasks | 17.623 / 20.329 / 46.838 / 29.215 | 16.206 / 17.663 / 26.237 / 10.030 | -2.666 | no |
| flush | 13.130 / 19.459 / 31.890 / 18.760 | 11.810 / 14.806 / 23.284 / 11.474 | -4.653 | no |
| flush-full | 6 / 6 / 7 / 1 | 6 / 6 / 7 / 1 | 0 | no |
| full passes | 4 / 4 / 5 / 1 | 4 / 4 / 5 / 1 | 0 | no |
| load | 7.494 / 9.299 / 14.154 / 6.660 | 7.157 / 8.054 / 10.037 / 2.880 | -1.245 | no |
| worst stall | 2.354 / 3.694 / 5.753 / 3.399 | 1.989 / 2.530 / 4.875 / 2.886 | -1.165 | no |

`flush calls`: base median 160.5 (spread 37), branch median 162.5 (spread 81),
delta +2.0, not slower beyond spread. No live metric median is slower than base
beyond the larger spread.

### Per-pair deltas (branch - base, seconds)

| pair | wall | layout | script | timers | microtasks | flush | flush-full | passes | load | stall |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | -13.98 | +1.85 | -1.44 | -2.54 | -10.60 | +4.31 | 0 | 0 | -4.45 | -2.89 |
| 2 | -47.30 | -0.45 | -1.37 | -1.39 | -27.48 | -7.85 | 0 | 0 | -5.92 | -3.01 |
| 3 | -13.40 | -0.46 | -0.58 | -2.71 | -1.60 | -1.45 | +1 | 0 | +0.57 | -1.40 |
| 4 | -14.72 | -1.88 | +0.08 | -1.50 | -1.42 | -13.23 | 0 | -1 | -0.34 | -3.10 |
| 5 | -0.82 | +2.92 | -0.07 | +1.53 | -2.47 | +0.11 | 0 | 0 | -0.71 | +0.11 |
| 6 | -10.44 | -1.37 | -0.12 | -1.86 | -2.60 | -13.81 | 0 | -1 | -0.12 | -0.88 |
| 7 | -13.95 | -6.50 | +0.19 | -4.72 | -3.73 | -10.48 | 0 | +1 | +0.23 | -0.28 |
| 8 | -0.88 | +1.27 | -0.45 | -3.73 | -10.00 | +7.29 | 0 | +1 | -1.64 | +1.24 |

Wall was faster on all 8 pairs, but the base wall spread (37.877 s) is still
larger than the -12.563 s median delta, so live wall does not separate.

## 5. Decisions

- Microbench: **separated in favour** both for r147 and the final branch
  (final median 550.705 vs base 1123.635 ns/call, delta -572.930 vs larger
  spread 120.208).
- Live A/B: no metric median is slower than base beyond the larger spread.
- Merge: **merged** into `main` with a real merge commit (`--no-ff`), after
  committing this evidence on `r147-nonlayout-wall`. Main was at `a2b9280`
  before the merge. Nothing was pushed.
- `v0.2.0-alpha.5`: **not cut**. Live wall median delta (-12.563 s) is inside
  the larger spread (37.877 s), so the wall-separation gate for cutting was
  not met.

## 6. What is proven and what is not

- Proven: the r147 direct-slot path and the env-free compiled-call step make
  the deterministic interpreter microbench ~2.0x faster in ns/call with
  identical checksum and identical testsite/conformance behaviour; gates pass.
- Not proven on the live page: wall/script/layout improvements are within the
  large live run-to-run spread; live cannot resolve interpreter-only gains.
- Offline spreads remain wide (watch-like branch 557.9 ms), so the machine is
  noisy for small effects.

## 7. Housekeeping

- No new native crates, no DRM, no push, no force-push.
- Cleaned `$HOME/target-r148`, `$HOME/target-r148-base`, the
  `$HOME/r148-base-src` worktree, temporary r148 binaries/logs, and project
  `target/` build output at the end. Free space reported in the final message.
