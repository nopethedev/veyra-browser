# veyra r149: superinstructions and loop-scope environment reuse

Branch: `r149-interp-overhead`, started from local main `753e316` (r148 merge).

- `cloud_git fetch` returned `origin/main` at `cf641f3`, an older ancestor of
  local main `753e316`; no newer remote change, nothing overwritten/reverted.
- Kept steps: `263329b` (slot superinstructions) and `7f573e9` (uncaptured
  loop-scope environment reuse). Both were kept only after microbench separation.
- Step 3 (callback entry) was measured and **reverted**: neither attempt
  separated on the microbench. Nothing from step 3 is in the final code.

## 1. Microbench extension (before engine changes)

- `3a3ad4b`: extended `tests/fixtures/interp_microbench.html` and
  `scripts/interp_microbench.mjs` with slot/property loops, an uncaptured
  block-let loop, and microtask/timer callback chains. New reported fields:
  `let_ms`, `loop_ms`, `callback_ms`, `callback_count`.
- `c4cbc9b`: split callback timing into `micro_cb_ms` and `timer_cb_ms`, and
  batch-scheduled the 500 timers so the timer number measures callback entry
  instead of timer-chain wait time.
- Final workload: 400,000 iterations in 8 batches, **3,400,000 calls**,
  checksum **35600108** on every run of every binary. Strict alternating 9+9
  runner: one side per position, base and branch bins; separated only when
  `abs(delta_median) > max(base_spread, branch_spread)`.
- Base binary: `main` (`753e316`). Branch binaries: step1, step2 and final.

## 2. Step 1 — slot superinstructions (kept, `263329b`)

Added a peephole pass in `Compiler::finish` (decoder/stream only; old opcodes
remain and still execute). It fuses adjacent patterns where no consumed op is a
jump target and remaps all jump targets:

- `LoadSlot` + `LoadSlot` -> `LoadSlot2`
- `LoadSlot` + `LoadSlot` + `Binary` -> `BinarySlots`
- `LoadSlot` + `Const` + `Binary` (and const-first) -> `BinarySlotConst`
- `LoadSlot` + `LoadSlot` + compare + `JumpIfFalse` ->
  `JumpIfSlotCmpFalse`
- `LoadSlot` + `Const` + compare + `JumpIfFalse` ->
  `JumpIfSlotConstCmpFalse`
- `Binary` (compare) + `JumpIfFalse` -> `JumpIfBinaryFalse`
- `LoadSlot` + `Get` -> `GetSlot`
- `LoadSlot` + `StoreSlot` -> `StoreSlotFromSlot`
- `UpdateSlot` + `Pop` -> `UpdateSlotPop`
- `LoadSlot2` + `Binary`/compare covered by the cases above

Focused test `bytecode_slot_superinstructions_match_tree_walker` compares
compiled bytecode with the tree-walker for loops, const-first comparisons,
slot loads/stores, property gets, increments and compare/jumps.

Microbench step1 vs base (`microbench-step1.log`, 9+9):

| metric | base med | branch med | delta med | larger spread | separated |
|---|---:|---:|---:|---:|---|
| ns/call | 707.412 | 607.394 | -100.018 | 32.495 | **yes** |
| total ms | 2405.201 | 2065.138 | -340.063 | 110.482 | **yes** |
| loop_ms | 709.422 | 651.007 | -58.415 | 41.322 | **yes** |
| let_ms | 388.780 | 380.895 | -7.885 | 29.234 | no |
| callback_ms | 791.772 | 792.724 | +0.952 | 20.090 | no |

Checksum 35600108, calls 3,400,000. Kept.

## 3. Step 2 — uncaptured loop-scope environments (kept, `7f573e9`)

`crates/veyra-js/src/runtime.rs`:

- Added conservative capture scan (`expr_has_capture`, `pattern_has_capture`,
  `stmt_has_capture`) that treats any function, class, arrow, direct `eval` or
  `Function` name inside the loop as captured.
- `for (let/const ...)` with no capture reuses one loop environment instead of
  allocating a fresh `iter_env` and cloning `vars` every update.
- A `for` or `while` body that is a block with only uncaptured `let`/`const`
  declarations reuses one block environment, clearing its lexical bindings
  per iteration, instead of `Env::new_block` every iteration. Blocks with
  function/class declarations keep the old path.
- Captured loops still get a fresh binding per iteration.

Focused test `loop_scope_reuse_preserves_captured_bindings` checks both the
uncaptured block-let loops and closures created inside `for (let ...)` and
`while` blocks; `let_and_var_loop_capture` remains and passes.

Microbench step2 vs step1 (`microbench-step2-incremental-2.log`, 9+9):

| metric | step1 med | step2 med | delta med | larger spread | separated |
|---|---:|---:|---:|---:|---|
| let_ms | 385.499 | 304.164 | -81.335 | 29.916 | **yes** |
| loop_ms | 655.733 | 577.545 | -78.188 | 55.129 | **yes** |
| ns/call | 612.690 | 586.700 | -25.990 | 59.199 | no |
| callback_ms | 792.460 | 791.673 | -0.787 | 9.357 | no |

The first step2 run (`microbench-step2-incremental.log`) was noisy: let_ms
median delta -76.818 but larger spread 84.980 (one base outlier at 466 ms);
overall ns/call was also not separated (delta -16.983 vs spread 126.571). The
clean second run above separates on the targeted `let_ms` and `loop_ms` metrics
and shows the effect is not neutral (about 21% off let_ms); kept. Checksum
35600108 both sides.

## 4. Step 3 — microtask/timer callback entry (measured, reverted)

Split timing on the final fixture with step2 binary:
`micro_cb_ms ~18.5 ms` for 20,000 promise-reaction callbacks (about **0.93 µs**
per callback including its tiny body), `timer_cb_ms ~0.9 ms` for 500 timer
callbacks (about **1.8 µs** each). Callback total is ~19 ms of the ~2 s
microbench; the setup (argument Vec, promise reaction allocation/bookkeeping,
stack frame push/pop) is inside those per-callback numbers.

Two changes were tried and both were reverted because they did not separate:

1. Cached `VEYRA_DEBUG_SAMPLE` as an `Interp` field so `check_turn` (called per
   microtask and timer) does not call `env::var_os`. Result
   (`microbench-step3-incremental.log`): `micro_cb_ms` median 18.577 ->
   17.366, delta -1.211 ms, larger spread 1.836 ms, **not separated**;
   `timer_cb_ms` delta -0.010 vs spread 0.121; `callback_ms` delta -1.205 vs
   spread 1.902. Reverted.
2. Allowing zero-slot compiled functions through the direct-call path (with a
   `uses_arguments` guard for `arguments`/`eval`/`Function`; focused test
   `zero_slot_direct_calls_match_tree_walker` passed). Result
   (`microbench-step3b-incremental-2.log`): `micro_cb_ms` median 18.791 ->
   17.559, delta -1.232 ms, larger spread 2.033 ms, **not separated**;
   `callback_ms` delta -1.230 vs spread 2.145. Reverted.

So step 3 stays unproven at the microbench spread; no callback-entry change is
kept. The measured callback overhead is roughly 1–2 µs per callback but the
whole callback workload is too small/noisy to separate a ~1 ms change at 9+9.

## 5. Final microbench (branch at `c4cbc9b` vs main `753e316`)

Clean run at load ~0.8–1.0, `microbench-final-3.log`, 9+9 alternating:

| metric | base median | branch median | delta median | larger spread | separated |
|---|---:|---:|---:|---:|---|
| ns/call | 748.174 | 623.139 | -125.035 | 60.964 | **yes** |
| total ms | 2543.790 | 2118.671 | -425.119 | 207.275 | **yes** |
| let_ms | 425.115 | 342.806 | -82.309 | 56.794 | **yes** |
| loop_ms | 762.957 | 625.764 | -137.193 | 93.463 | **yes** |
| callback_ms | 20.248 | 19.652 | -0.596 | 5.860 | no |
| micro_cb_ms | 19.251 | 18.651 | -0.600 | 5.567 | no |
| timer_cb_ms | 0.960 | 0.927 | -0.033 | 0.293 | no |

Calls 3,400,000, checksum 35600108. Two earlier final attempts
(`microbench-final.log`, `microbench-final-2.log`) ran while the shared VM
load average was 3–4 and did not separate by spread (delta -132.274 vs spread
227.269, and -138.436 vs spread 186.776); medians were in the same direction.
The clean run above is the accepted final measurement.

## 6. Gates (all passed; logs here)

- `cargo test --workspace` twice: both **926 passed, 0 failed**
  (`gates-cargo-test-run1.log`, `gates-cargo-test-run2.log`; +2 tests from r148,
  0 removed/weakened).
- `scripts/layout_conformance.mjs`: **155/155** match Chromium.
- `scripts/testsite_check.mjs`: **164/164 pass, 0 fail** on both Veyra and
  Chromium.
- testsite perf: `boxes=1029 boxes_diff=0 table_boxes=689 table_diff=0
  metrics_diff=0 text_diff=0 image_diff=0 content_diff=0 exact_diff=0
  max_delta=0.0000`; `BOTTOMCHECK differing_bytes=0`;
  `scroll_check_maxdiff=0`; `errors=1` is only the intentional `boom-test`
  fixture.
- paint x3: all rc 0, `paint_check_diff=0`, `errors=0`, `settled=true`.
- clean-HOME eval x3: all rc 0, probe `meta=true`, `metaText=1247`, `recs=4`.

## 7. Offline (9 runs per side, WAIT=8000, FRAMES=20)

| fixture | side | wall min / median / max (ms) | spread (ms) | boxes |
|---|---|---:|---:|---:|
| watch_like_bench | base | 2341.8 / 2471.6 / 2571.9 | 230.1 | 27611 |
| watch_like_bench | branch | 2148.1 / 2323.9 / 2498.5 | 350.4 | 27611 |
| flex_ancestor_bench | base | 1240.0 / 1325.2 / 1425.5 | 185.5 | 24039 |
| flex_ancestor_bench | branch | 1173.7 / 1219.3 / 1350.1 | 176.4 | 24039 |

All runs: `paint_check_diff=0`, `errors=0`, identical box counts per fixture.
Medians favour branch (watch -147.7 ms, flex -105.9 ms), but the larger spreads
(350.4 ms watch, 185.5 ms flex) are wider than those differences: **no offline
win is claimed**; the machine remains noisy for sub-spread effects.

## 8. Live 8+8 strict-alternating A/B (watch page)

16/16 accepted, all attempt 1: **meta=true, recs=4, paint_check_diff=0,
errors=0, settled=true**. `metaText=1247` on 15 runs; base-5 had a different
page variant (`metaText=357`). Files: `ab-{base,branch}-*-pos*.log`; full
numbers in `ab-summary.txt`.

| metric | base med / spread | branch med / spread | delta | separated |
|---|---:|---:|---:|---|
| wall s | 57.506 / 36.872 | 51.967 / 29.115 | -5.539 | no |
| layout s | 13.602 / 2.601 | 15.795 / 4.880 | +2.193 | no |
| script s | 3.421 / 0.981 | 3.479 / 0.409 | +0.058 | no |
| timers s | 9.127 / 4.320 | 9.649 / 3.836 | +0.522 | no |
| microtasks s | 17.489 / 24.301 | 17.543 / 4.425 | +0.054 | no |
| flush s | 20.344 / 12.938 | 19.824 / 15.772 | -0.520 | no |
| flush-full | 6 / 0 | 6 / 1 | 0 | no |
| full passes | 4.5 / 1 | 5 / 1 | +0.5 | no |
| load s | 7.944 / 5.569 | 8.305 / 0.969 | +0.361 | no |
| worst stall s | 2.915 / 3.823 | 2.905 / 3.766 | -0.010 | no |
| flush calls | 165 / 49 | 165.5 / 23 | +0.5 | no |

Per-pair deltas (branch - base, seconds):

| pair | wall | layout | script | timers | micro | flush | full | passes | load | stall |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | -21.46 | +1.69 | -0.04 | -0.37 | -3.70 | -4.91 | 0 | 0 | -0.02 | -1.31 |
| 2 | +6.15 | +4.45 | +0.35 | +2.05 | -1.10 | +2.01 | 0 | +1 | -0.05 | +3.13 |
| 3 | -12.82 | +4.08 | -0.01 | -3.38 | +1.03 | -3.34 | 0 | +1 | +0.79 | +0.39 |
| 4 | -4.52 | -1.02 | -0.18 | -1.45 | -1.61 | -2.31 | +1 | 0 | +0.38 | -0.37 |
| 5 | +7.28 | +1.15 | +0.02 | +1.08 | +4.88 | +13.19 | 0 | +1 | +0.58 | +0.62 |
| 6 | -9.58 | -1.57 | +0.29 | +0.10 | -1.04 | -8.64 | 0 | 0 | +0.61 | -1.11 |
| 7 | +11.41 | +4.53 | -0.11 | +2.72 | +1.71 | +7.13 | 0 | -1 | +0.24 | +0.70 |
| 8 | -18.79 | +1.33 | -0.69 | -0.62 | -21.71 | +3.22 | 0 | -1 | -5.08 | -2.43 |

No live metric median is slower than base beyond the larger spread (the
largest median increase is layout +2.193 s against a 4.880 s spread). Wall is
faster on 5 of 8 pairs; the wall median delta (-5.539 s) is inside the
36.872 s larger spread.

## 9. Decisions

- Microbench: kept steps separated in favour (step1 ns/call -100.018 vs
  spread 32.495; step2 let_ms -81.335 vs spread 29.916; final ns/call
  -125.035 vs spread 60.964).
- Live: no metric median slower beyond spread.
- Merge: **merged** into `main` with a real `--no-ff` merge commit after this
  evidence commit on `r149-interp-overhead`. Not pushed.
- `v0.2.0-alpha.5`: **not cut**. Live wall median delta (-5.539 s) does not
  exceed the larger spread (36.872 s).

## 10. What is proven / unproven

- Proven on the deterministic microbench: fused slot superinstructions and
  uncaptured loop-scope environment reuse reduce interpreter call/loop time
  with identical checksum and matching tree-walker tests; all gates pass.
- Still unproven on the live page: live wall/layout/script/timers/microtasks
  medians stay inside the large live spreads. Offline spreads remain wide
  (up to 350.4 ms), so offline cannot claim a sub-spread win.
- Step 3 callback-entry changes (~1 ms measured on callback_ms) were below the
  9+9 microbench spread and were reverted; callback entry cost remains
  ~0.9 µs per promise-reaction callback and ~1.8 µs per timer callback in this
  microbench, not fixed here.

## 11. Housekeeping

- No new native crates, no DRM, no push, no force-push.
- Cleaned `$HOME/target-r149`, `$HOME/target-r149-base`, `$HOME/r149-base-src`
  worktree, temporary r149 binaries/logs and project `target/` at the end.
  Free space reported in the final message.
