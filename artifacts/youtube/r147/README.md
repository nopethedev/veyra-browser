# veyra r147: non-layout wall time on the YouTube watch page

Branch: `r147-nonlayout-wall`, based on local main `a2b9280` (r146 merge
`b63dde1` plus its evidence commit). A `cloud_git pull` first reported remote
main already up to date; local main was at `a2b9280`, and no remote change was
pulled. No commit was made on the r147 branch and nothing was pushed.

Temporary call/native/kind instrumentation was added only for profiling and was
removed from the final code before the build, tests, offline runs and live A/B.

## 1. Profile

Profiles are in this directory:
`profile-base.out` (static opcode profiler), `profile-inst.out` (first call
profiler pass), `profile-inst2.out` (call profiler with native and callback-kind
scopes).

### Wall and phase split (`profile-inst2.out`)

- wall: **52,380.5 ms** (one live watch-page run; page variant metaText 1247)
- layout: **20,972 ms**; flush_layout: **15,622.1 ms**; full passes: **4**
  (flush-full: 6)
- script_ms: **4,262 ms**
- timer_callback_ms: **14,048.2 ms**
- microtask_job_ms: **25,525.9 ms**
- paint_ms: **555 ms**; net_fetch_ms: **1,655.3 ms**
- errors 0, paint_check_diff 0, settled true, meta true, recs 4

Phase totals include native work done inside callbacks, so they overlap layout
and are not additive. The pure-JS self-time split (25.339 s total) is:

| callback kind | JS self time | calls | median |
|---|---:|---:|---:|
| script | 3.980 s | 945,469 | 0.0049 ms |
| timer | 4.913 s | 1,173,091 | 0.0040 ms |
| microtask | 16.445 s | 3,050,088 | 0.0017 ms |

The remainder of the 52.38 s wall is native/DOM work (layout flushes, styles,
fetch, paint, idle). Top native self entries in `profile-inst2.out`:

| native | self time | calls | avg/call |
|---|---:|---:|---:|
| call (nested entries not additive) | 11.780 s | 131,221 | 89.8 us |
| clientWidth | 11.329 s | 450 | 25,176.7 us |
| offsetWidth | 2.399 s | 15 | 159,911.1 us |
| set | 1.774 s | 27,238 | 65.1 us |
| fetch | 1.739 s | 156 | 11,145.1 us |
| matches | 1.220 s | 12,572 | 97.0 us |
| scrollHeight | 1.211 s | 22 | 55,067.3 us |
| getBoundingClientRect | 0.699 s | 10 | 69,913.3 us |

### Top 5 scripts by pure-JS self time

| script | self time | share | calls | median ms/call |
|---|---:|---:|---:|---:|
| `ytmainappweb.../m=base` | 11.375 s | 44.9% | 2,559,210 | 0.0016 |
| `ytmainappweb.../m=late,app` | 4.467 s | 17.6% | 793,481 | 0.0086 |
| `s/player/32ecd6ef/.../base.js` | 4.358 s | 17.2% | 673,067 | 0.0058 |
| `<unknown>` (incl. inline scripts) | 4.087 s | 16.1% | 971,395 | 0.0151 |
| `webcomponents-sd.vflset/webcomponents-sd.js` | 0.665 s | 2.6% | 137,915 | 0.0029 |

All other scripts are <0.2 s each.

### Top functions and call counts

Top self-time functions:

| function | self time | calls | median ms/call |
|---|---:|---:|---:|
| `base :: hPP:596` | 1.381 s | 171,476 | 0.0055 |
| `<unknown> :: C:3758` | 0.824 s | 9,933 | 0.3285 |
| `base :: Zo:940` | 0.807 s | 6 | 268.4282 |
| `base :: Oa:605` | 0.420 s | 245,719 | 0.0007 |
| `<unknown> :: (anonymous):3673` | 0.384 s | 53,403 | 0.0085 |
| `base :: t62:603` | 0.375 s | 54,190 | 0.0053 |
| `late,app :: MOX:7212` | 0.328 s | 430 | 0.0312 |
| `base :: Bz:824` | 0.324 s | 104,313 | 0.0030 |
| `base :: M6p:598` | 0.314 s | 135,069 | 0.0015 |
| `base :: b:819` | 0.263 s | 103,681 | 0.0048 |

Highest call-count entries (huge count, tiny per-call cost):

| function | calls | self time | median ms/call |
|---|---:|---:|---:|
| `<unknown> :: (anonymous):9715` | 254,833 | 0.198 s | 0.0004 |
| `base :: Oa:605` | 245,719 | 0.420 s | 0.0007 |
| `base :: x:1110` | 214,848 | 0.234 s | 0.0006 |
| `base :: hPP:596` | 171,476 | 1.381 s | 0.0055 |
| `base :: consumerOnSignalRead:3081` | 163,136 | 0.134 s | 0.0003 |
| `base :: M6p:598` | 135,069 | 0.314 s | 0.0015 |
| `base :: he:798` | 107,036 | 0.215 s | 0.0011 |
| `base :: Bz:824` | 104,313 | 0.324 s | 0.0030 |
| `base :: b:819` | 103,681 | 0.263 s | 0.0048 |

The `m=base` module dominates: 2.56 M calls at a 1.6 us median. `Oa`,
`(anonymous):9715` and `x:1110` are sub-microsecond per call. This is
interpreter call/property/dispatch overhead, not a slow function body. The hot
script source is an Angular signals runtime; `hPP`, `Oa`, `M6p`, `t62`, `Bz`,
`b` are its signal read/dirty/link helpers.

## 2. Change made (unmerged)

Files changed:

- `crates/veyra-js/src/bytecode.rs`
  - `Chunk` records `slot_plan_ok` and `param_count`.
  - `plan_slots` now collects function-scoped `var` declarations recursively
    (including blocks and `for` initialisers), not only top-level `var`, and
    marks the plan only when every parameter/var is a simple identifier with no
    duplicates or `arguments`.
  - `compare_jump` no longer emits the env-only fused test for a slotted local.
  - Added `run_with_locals`; `run` seeds slots from the environment as before
    and then uses the same executor.
- `crates/veyra-js/src/runtime.rs`
  - Direct-slot call fast path for compiled leaf functions: when
    `slot_plan_ok` holds, the body has no closures/eval/arguments (guaranteed by
    compilation), and there is no `self_bind`, class/home/super state, the call
    creates the child environment for `this`/globals, seeds parameter slots
    directly from the arguments (rest undefined), and skips per-call `bind_env`
    parameter binding, `hoist` AST walk and slot lookup loop.
  - Added `bytecode_fast_calls` diagnostic counter.
- `crates/veyra-js/tests/engine.rs`
  - Focused test `bytecode_direct_slots_match_tree_walker_for_nested_vars`
    covers nested `var` in `if`/blocks, `for (var i; i < 2; ...)`, hoisting
    before declaration, parameter shadowing, recursion, argument/duplicate
    fallbacks, and asserts the direct-slot counter increments.

This attacks interpreter call overhead for the top-call script. It is a
call-dispatch cut, not a native/layout change.

## 3. Behaviour gates

All commands ran on the branch binary with temporary instrumentation removed.

- `cargo test --workspace`: **923 passed, 0 failed**, run twice (both logs).
- `layout_conformance.mjs`: **155/155** cases match Chromium.
- `testsite_check.mjs`: **164/164** on both Veyra and Chromium (**0 fail**).
- testsite perf (row mut/box/bottom/scroll checks): `boxes_diff=0`,
  `table_diff=0`, `metrics_diff=0`, `text_diff=0`, `image_diff=0`,
  `content_diff=0`, `exact_diff=0`, `max_delta=0`, `paint_check_diff=0`,
  `scroll_check_maxdiff=0`, `differing_bytes=0`. `errors=1` is the intentional
  `boom-test` fixture in the testsite, identical to r146 (error_sample:
  `uncaught timer: Uncaught Error: boom-test`).
- clean eval runs x3: all rc 0; WATCH_PROBE meta true, recs 4, metaText 1247.
- live paint runs x3: all rc 0; paint_check_diff 0, errors 0, settled true,
  meta true, recs 4, metaText 1247.

Logs: `gates-*.log`, `eval-clean-*.log`, `paint-run-*.log`.

## 4. Offline benchmarks (5 runs each)

`RUNS=5 WAIT=8000 FRAMES=20`, base = r146/r147 base binary, branch = r147
direct-slot build.

| fixture | side | wall min/med/max (ms) | spread | layout min/med/max (ms) | boxes | errors | paint diff |
|---|---|---:|---:|---:|---:|---:|---:|
| watch_like_bench | base | 2190.2 / 2197.8 / 2273.5 | 83.3 | 978 / 993 / 1027 | 27,611 | 0 | 0 |
| watch_like_bench | branch | 2182.9 / 2424.3 / 3187.1 | 1004.2 | 986 / 1112 / 1392 | 27,611 | 0 | 0 |
| flex_ancestor_bench | base | 1220.8 / 1471.8 / 1633.8 | 413.0 | 421 / 474 / 512 | 24,039 | 0 | 0 |
| flex_ancestor_bench | branch | 1205.0 / 1311.7 / 1406.4 | 201.4 | 412 / 427 / 467 | 24,039 | 0 | 0 |

Watch-like medians are dominated by layout/noise (one branch outlier 3187.1 ms);
flex medians favour the branch. Box counts are identical. Logs:
`offline-*.log`.

## 5. Live 8+8 strict-alternating A/B

URL `https://www.youtube.com/watch?v=dQw4w9WgXcQ`, `--width=1024 --height=768
--wait=6000 --frames=20 --paintcheck=1`. All 16 accepted runs satisfy meta true,
recs 4, paint 0, errors 0, settled true (`BAD_RUNS []`). The script retried one
invalid base attempt (`pos1 attempt1`, recs 3) and discarded it; artifacts
include that as `*.invalid-attempt1`. Two valid runs had metaText 357 (base-6
and branch-7); all others had metaText 1247. Files: `ab-{base,branch}-*-pos*.log`.

### Summary (min / median / max / spread)

| metric | base | branch | median delta | separated? |
|---|---:|---:|---:|---|
| wall s | 38.447 / 52.686 / 79.701 / 41.253 | 42.654 / 62.604 / 70.812 / 28.158 | +9.919 | no |
| layout s | 12.805 / 14.736 / 20.324 / 7.519 | 12.951 / 14.098 / 18.866 / 5.915 | -0.638 | no |
| script s | 3.511 / 3.666 / 4.259 / 0.748 | 3.289 / 3.595 / 4.080 / 0.791 | -0.071 | no |
| timers s | 7.676 / 9.409 / 16.150 / 8.474 | 8.015 / 9.364 / 11.106 / 3.091 | -0.045 | no |
| microtasks s | 16.081 / 18.580 / 24.320 / 8.239 | 14.947 / 19.572 / 35.621 / 20.674 | +0.992 | no |
| flush s | 10.827 / 18.231 / 31.018 / 20.190 | 11.724 / 17.672 / 28.717 / 16.993 | -0.558 | no |
| flush full | 6 / 6 / 7 / 1 | 6 / 6 / 7 / 1 | 0 | no |
| full passes | 4 / 4 / 5 / 1 | 4 / 4 / 5 / 1 | 0 | no |
| subtree | 31 / 32 / 35 / 4 | 31 / 33 / 35 / 4 | +1 | no |
| load s | 7.597 / 8.393 / 9.515 / 1.918 | 7.022 / 8.171 / 11.128 / 4.106 | -0.223 | no |
| worst stall s | 1.861 / 2.739 / 3.955 / 2.094 | 2.156 / 3.394 / 6.104 / 3.947 | +0.654 | no |
| flush calls | 128 / 161.5 / 168 / 40 | 146 / 156.5 / 182 / 36 | -5 | no |

### Per-run values

| pos | run | wall s | layout s | script s | timers s | micro s | flush s | flush-full | passes | load s | stall s |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | base-1 | 79.7 | 20.3 | 4.26 | 16.15 | 24.32 | 31.0 | 6 | 4 | 9.5 | 4.0 |
| 2 | branch-1 | 64.1 | 18.9 | 4.08 | 11.11 | 23.11 | 15.1 | 6 | 4 | 11.1 | 3.0 |
| 3 | base-2 | 55.4 | 14.3 | 3.79 | 9.49 | 18.76 | 14.6 | 6 | 4 | 9.1 | 2.7 |
| 4 | branch-2 | 64.9 | 16.5 | 3.73 | 10.51 | 22.49 | 28.7 | 6 | 4 | 11.1 | 3.3 |
| 5 | base-3 | 48.2 | 14.1 | 3.76 | 9.33 | 16.49 | 12.9 | 7 | 4 | 9.1 | 2.4 |
| 6 | branch-3 | 61.1 | 13.0 | 3.60 | 9.50 | 18.80 | 22.9 | 6 | 5 | 9.0 | 3.5 |
| 7 | base-4 | 64.7 | 15.7 | 3.93 | 10.52 | 21.38 | 25.8 | 6 | 4 | 9.0 | 3.1 |
| 8 | branch-4 | 70.8 | 17.4 | 3.42 | 10.16 | 20.34 | 26.1 | 6 | 5 | 7.7 | 5.2 |
| 9 | base-5 | 64.8 | 15.8 | 3.51 | 11.09 | 18.40 | 26.5 | 6 | 5 | 7.8 | 3.6 |
| 10 | branch-5 | 55.0 | 14.1 | 3.38 | 8.91 | 17.40 | 20.3 | 6 | 4 | 7.8 | 2.6 |
| 11 | base-6 | 45.3 | 13.7 | 3.52 | 7.68 | 16.71 | 10.8 | 6 | 4 | 7.8 | 1.9 |
| 12 | branch-6 | 42.7 | 13.9 | 3.29 | 8.01 | 14.95 | 12.0 | 6 | 4 | 7.5 | 2.2 |
| 13 | base-7 | 38.4 | 15.2 | 3.57 | 8.28 | 16.08 | 13.2 | 6 | 5 | 7.7 | 1.9 |
| 14 | branch-7 | 45.8 | 14.1 | 3.59 | 9.23 | 16.30 | 13.1 | 7 | 5 | 7.0 | 6.1 |
| 15 | base-8 | 50.0 | 12.8 | 3.53 | 9.12 | 19.01 | 21.9 | 7 | 5 | 7.6 | 2.8 |
| 16 | branch-8 | 64.7 | 13.3 | 3.83 | 9.03 | 35.62 | 11.7 | 6 | 4 | 8.6 | 4.9 |

### Per-pair deltas (branch - base)

| pair | wall | layout | script | timers | micro | flush | flush-full | passes | load | stall |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | -15.62 | -1.46 | -0.18 | -5.04 | -1.21 | -15.95 | 0 | 0 | +1.54 | -0.94 |
| 2 | +9.54 | +2.25 | -0.06 | +1.02 | +3.74 | +14.14 | 0 | 0 | +2.04 | +0.65 |
| 3 | +12.91 | -1.19 | -0.17 | +0.17 | +2.31 | +10.03 | -1 | +1 | -0.03 | +1.10 |
| 4 | +6.16 | +1.66 | -0.52 | -0.35 | -1.04 | +0.26 | 0 | +1 | -1.31 | +2.11 |
| 5 | -9.78 | -1.74 | -0.13 | -2.18 | -1.00 | -6.22 | 0 | -1 | -0.02 | -0.97 |
| 6 | -2.65 | +0.21 | -0.23 | +0.34 | -1.76 | +1.15 | 0 | 0 | -0.35 | +0.29 |
| 7 | +7.40 | -1.10 | +0.02 | +0.95 | +0.22 | -0.11 | +1 | 0 | -0.72 | +4.16 |
| 8 | +14.64 | +0.48 | +0.30 | -0.09 | +16.62 | -10.16 | -1 | -1 | +0.97 | +2.06 |

## 6. Decision

- Target metric moved? Script median moved only -0.071 s on a 3.666 s base
  (about 1.9%), far inside its 0.791 s spread. Timers median -0.045 s and
  microtasks median +0.992 s are within their spreads. Wall median is **+9.919 s**
  worse for the branch (inside the 41.253 s spread, and four pairs are faster and
  four slower). The fix did not produce a clear win on the live page; it is not
  proven.
- Merge: **not merged**. Main remains at `a2b9280`; the branch changes are left
  uncommitted on `r147-nonlayout-wall` for safety.
- `v0.2.0-alpha.5`: **not cut**. Neither live wall median nor live
  script-execution median separates from base by more than the larger spread
  (wall delta +9.919 vs spread 41.253; script delta -0.071 vs spread 0.791).

## 7. Housekeeping

- No new native crates, no DRM, no push, no force-push.
- Cleaned `$HOME/target-r147`, project `target/`, temporary r147 binaries and
  base.js after gates. `df -h /workspace`: `/dev/vdc 99G 7.6G 91G 8%` (91 GB
  free).
