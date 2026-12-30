# r180 layout: in-place dirty-row patch attempt (reverted), r179-vs-r178 check, gates

Branch `r177-cut`, starting commit `f7b838d6` (r179). **No source change landed
in this round**; the tree is the r179 tree. Not pushed, not merged; `main`
stays `15aca54`.

## What was attempted and why it was reverted

The plan was the structural cut from the r179 profile: patch the existing
candidate children vector in place in `relayout_subtree_single`
(`try_patch_same_children_in_place`), update only changed leaf rows, shift the
rest through the same buffer, shift `tree.texts` in place, and run
`finish_tree_text_incremental` instead of rebuilding the vector/texts/plans.
It was implemented and tested on `geometry_reads_bench.html`; the blocking
findings were:

1. **Single-row height changes already take a cheaper path.** With one dirty
   row, the existing code picks the row as the candidate and uses the
   `simple_shift_patch` path (row-level incremental finish plus a direct shift
   of following rows). The in-place candidate would have to be the 400-child
   scroll container, so finishing it took about 115 µs per call (400-row walk
   plus 800-text ink rebuild) against the old row-level finish. It was slower,
   not faster.
2. **Multi-row bursts follow a pending transform in the fixture.** The only
   multi-row height flushes (`i = 44` and `404`) come right after a transform
   tick, so `tree.prepatched_transforms` is non-empty. Refresh through the
   incremental finish gave `#mover` x = 21 instead of the existing build's 22
   and changed the checksum; the old path's full `finish_tree` has a different
   transform refresh result. Matching that output would mean keeping the full
   `finish_tree`, which removes most of the saving for those two flushes.
3. **Child-list edits (modes 5/6) and the padding floor need insert/remove and
   fresh-row handling** that this attempt did not cover; a padding-only variant
   also changed the checksum, so it was dropped too.

Every variant was reverted. `git diff f7b838d6 -- crates/` is empty. Nothing is
stubbed; no gate rule was loosened. **No speed claim**: the target of at least
3 ms off `flush_ms` was not met.

## r179 (`f7b838d6`) vs r178 (`b44b02f8`), 20 clean pairs

`flush_ms`, base = `$H/r178bin/final/geometry_bench` (r178),
branch = `$H/r179bin/geometry_bench` (r179), load1 <= 1.3
(`gate-block1-flush_ms.json`; quiet host, load about 0.9):

| side | min | median | max | spread |
|---|---:|---:|---:|---:|
| r178 | 13.279 | 14.1045 | 15.214 | 1.935 |
| r179 | 12.934 | 13.8945 | 14.990 | 2.056 |
| paired delta | -1.356 | -0.1005 | +0.817 | 2.173 |

12/20 pairs negative, sign-test p = 0.503. Rule (a) fails, rule (b) fails.
**The r179 leaf-row height fast path is dead weight**: no separated win, and
the median is within noise. It skips 66 row layouts per fixture run but the
row layout was already cheap on this fixture.

## Gate vs base `15aca54` (30 clean pairs per block, `flush_ms`, load1 <= 1.3)

Branch is the unchanged r179 binary (`$H/r179bin/geometry_bench`, sha
ea725ad0...). Command per block:

```
node artifacts/youtube/r180/gate.mjs \
  --base=$H/r178bin/base/geometry_bench \
  --branch=$H/r179bin/geometry_bench --block=N --pairs=30 --metric=flush_ms --max-wait=160
```

| block | pairs (rej) | base med [min..max] spread | branch med [min..max] spread | paired med [min..max] | neg/pos | p | rule (a) | rule (b) |
|---|---:|---|---|---|---|---|---|---|
| 1 | 30 (0) | 18.635 [..] 4.344 | 13.851 [..] 2.967 | -4.895 | 30/0 | 1.86e-9 | PASS | PASS |
| 2 | 30 (0) | 18.578 [..] 2.515 | 13.527 [..] 2.200 | -4.980 | 30/0 | 1.86e-9 | PASS | PASS |
| 3 | 30 (0) | 19.087 [..] 13.784 | 14.337 [..] 8.028 | -4.792 | 30/0 | 1.86e-9 | FAIL | PASS |
| 4 | 30 (0) | 27.078 [..] 20.991 | 21.476 [..] 19.281 | -5.521 | 28/2 | 8.68e-7 | FAIL | PASS |

Blocks 3-4 were noisy (spreads 13.8 and 21.0 ms; host load about 1.0). The
about -5 ms drop is the r177/r178 cut, present before r180; r180 added nothing.
Since r180 has no code change, the branch stays unmerged (rule (a) failed on
two blocks; and r180 did not deliver a cut).

## Full gates on the unchanged tree (r179 binary, `$H/r179bin`)

| gate | result |
|---|---|
| `RUST_TEST_THREADS=2 cargo test --workspace --no-fail-fast` (two runs) | run 1: 940 passed / 1 failed / 1 ignored (`cargo-test.log`), failure `shared_worker_from_dedicated_worker_and_relative_url`; clean rerun: **941 passed / 0 failed / 1 ignored** (`cargo-test-clean.log`) |
| that test isolated, 1 thread, 3 runs | **pass, pass, FAIL** (2/3) -> flaky; `-p veyra-engine --test shared_workers ...`; see `shared-worker-*.log` below |
| `layout_conformance.mjs` | **155/155** (`conformance.log`) |
| `testsite_check.mjs` | **164/164 veyra, 164/164 chromium** (`testsite.log`) |
| geometry checksum | **-1171028155**, 5400 reads, 136 flushes, 1 full, 655 boxes, errors 0 |
| offline `watch_like_bench` (RUNS=9, WAIT=8000, FRAMES=20) | 27,611 boxes every run, paint diff 0, errors 0 (`offline-watch_like_bench.log`) |
| offline `flex_ancestor_bench` (same) | 24,039 boxes every run, paint diff 0, errors 0 (`offline-flex_ancestor_bench.log`) |
| live watch page (`perf_page`, 1024x768, wait 6000, frames 20, paintcheck 1) | `live.jsonl`: 6 runs, 2 with recs 4 and 4 with recs 3 (the known page variation); every run errors 0, paint diff 0, settled/watch/meta true |

The workspace test run failed the known timing-sensitive shared-worker test
under test load; isolated it passed 2 of 3 runs, so it is flaky on this host
and not tied to this round (no code changed).

## Files

- `gate.mjs`, `gate-block{1..4}-flush_ms.json`
- `binaries.sha256`, `cargo-test.log`, `conformance.log`, `testsite.log`
- `offline-watch_like_bench.log`, `offline-flex_ancestor_bench.log`
- `live.jsonl`, `shared-worker-run{1,2,3}.log`, `cargo-test-clean.log`

## What is left

- A real structural cut that lands and separates: the in-place child patch
  needs to handle child-list edits (remove/reinsert) and must reuse the old
  cheap row-level finish for single rows, or use a delta update for shifted
  rows that does not walk all 400 children and rebuild text ink.
- The transform refresh divergence between full `finish_tree` and incremental
  finish on pending-transform flushes has to be understood before either path
  can change.
- Decide whether to drop the r179 leaf-row fast path from the branch: it shows
  no measurable benefit (paired median -0.10 ms, p 0.50).
- Live timing pairs remain unmeasured for this host; a noisy host (spreads up
  to 21 ms) still makes rule (a) unreliable.
