# r181 layout: drop r179 leaf-row path, fix pending-transform refresh, cut attempt reverted, gates

Branch `r177-cut`, start `da04fbb1` (r180). Not pushed, not merged; `main`
stays `15aca54`.

## Commits

- `50c65626` **Drop the r179 leaf-row height fast path.** r179 vs r178 at 20
  clean pairs: paired median -0.1005 ms, 12/20 negative, p 0.503; no separated
  win. Reverted `crates/veyra-layout/src/layout.rs` to the r178 block-child
  patch; everything else stays.
- `5055026b` **Refresh pending transforms on every incremental finish.** The
  correctness fix below; test expectation updated.
- Evidence commit (this README, `docs/HANDOFF.md`, logs and JSONs).
- The r181 cut attempt did not measure faster and was reverted before commit;
  `git diff` for it is empty.

## 1. Pending-transform refresh: which answer was right

**Right answer: x = 21 for tick 44 (`left: 20px` + `translateX(1px)`), and 26
for tick 404 (`left: 20px` + `translateX(6px)`). The wrong side was the
existing incremental finish, which left the stale x = 22 and x = 27.**

How it happened:

- At tick 42 the script sets `mover.style.transform = translateX(1px)` and the
  read is a scrollHeight read, which does not need the transform. The transform
  stays pending in `transform_dirty`; `getBoundingClientRect` answers 21 through
  the pending-style override (`transformed_rect_with_styles`), so ticks 42 and
  43 read 21.
- Tick 44 is a burst block patch (59 row heights change). The geometry flush
  consumes the pending transform (`patch_box_transform_styles` records it in
  `prepatched_transforms`), then `relayout_subtree_single` takes the
  incremental finish with `delta = 0` and `shift = None`.
- `finish_tree_text_incremental` refreshed `prepatched_transforms` only inside
  `if shift.is_some() && ...`. With `shift = None` it skipped the refresh, then
  cleared `prepatched_transforms` at the end. `tree.boxes["mover"]` still held
  the stale value from the previous transform (22 from `translateX(2px)`), and
  the pending-style override was gone, so tick 44 read 22. Tick 404 read 27
  (stale `translateX(7px)`) instead of 26.
- Fix: refresh whenever `prepatched_transforms` is non-empty, not only when
  rows shift; if a pending subtree is not a simple block subtree, return false
  and take the full `finish_tree`. With no pending transforms the behaviour is
  unchanged.

Measured with a fixture copy that records `mover.getBoundingClientRect().x`:

| tick | before (old checksum) | after (fixed) | expected (20 + translateX) |
|---|---:|---:|---:|
| 44 (burst, pending translateX 1px) | 22 | **21** | 21 |
| 404 (burst, pending translateX 6px) | 27 | **26** | 26 |
| 224, 314 (paint/transform ticks, override path) | 24, 37 | 24, 37 | unchanged |

**Exact intended checksum difference:** the fixture mixes `mover.x` into the
hash. Only the two burst reads changed (tick 44: 22 -> 21, tick 404: 27 -> 26),
so the checksum changes from `-1171028155` to **`345824525`**. No other read
or flush scheduled changed (136 flushes, 1 full, 655 boxes, 5400 reads). The
gate script accepts an exact checksum per side (`--base-checksum`,
default `-1171028155`, and `--branch-checksum`, default `345824525`), so the
base `15aca54` binary still matches its old value and the branch matches the
corrected value; it is not a loosened guard. The engine test
`r156_reinsertion_and_repeated_style_writes_keep_transforms_current` now
asserts `[5400,345824525]`.

## 2. Cut attempt this round (reverted)

Chosen from the profile: `layout_finish_incr` (2.16 ms/fixture, 80 calls) was
the largest repeated phase not in the dirty-row child loop. Attempted cut:

1. build the dense text-ink only for nodes the incremental finish looks up
   (candidate subtree via `old_nodes`/`new_nodes` plus path nodes) instead of
   all 800 text runs on every call; and
2. mark only removed old nodes as changed metrics, since the candidate walk
   already inserts every visited node.

Profile before (clean `5055026b`, `profile-before.err`) vs after the cut
(`profile-cut-attempt.err`), ms per fixture, 5 runs, `VEYRA_PROFILE_FLUSH=1`,
680 flush samples each:

| phase | calls/run | before | after | delta |
|---|---:|---:|---:|---:|
| layout_finish_incr | 80 incremental finishes | 2.161 | 2.112 | -0.049 |
| - ft_inc_text_ink | 80 | 0.603 | 0.626 | +0.022 |
| - ft_inc_remove | 80 | 0.396 | 0.302 | -0.094 |
| - ft_inc_walk | 80 | 0.742 | 0.754 | +0.012 |
| layout_children | 104 patch-group calls | 1.862 | 1.802 | -0.061 |
| fragment_group | 104 | 0.947 | 0.940 | -0.007 |
| layout_post_swap | 162 single patches | 0.804 | 0.811 | +0.007 |
| layout_finish_full | 43 full finishes | 1.037 | 1.027 | -0.010 |
| layout_full_doc | 1 full layout | 2.157 | 2.093 | -0.064 |
| layout_ns | 136 flushes | 15.111 | 16.351 | +1.240 |
| layout_profiler_output_ns | 680 | 3.522 | 4.963 | +1.441 |

The touched phase barely moved (-0.05 ms, noise), the filter made text ink
slightly slower because it still scans all 800 text runs, and the run total was
worse (probe-print time also moved). The cut was reverted; **no new code cut
landed in r181** and no speed claim is made for it. The profile is kept so the
next round can pick differently (the dominant finish cost is the per-call
rebuild of ink/walk on 46 remove/reinsert calls with ~400 nodes, not the
reused-node mark loop).

## 3. Strict gate vs base `15aca54` (`flush_ms`, 30 clean pairs/block)

Base `$H/r178bin/base/geometry_bench` (15aca54, checksum -1171028155), branch
`$H/r181bin/geometry_bench` (fixed 5055026b, checksum 345824525). Load average
readings: 0.53 before block 1, 0.99 after gate loop; all pairs ran with load1 <=
1.3 (mostly 0.6-1.0).

| block | pairs (rej) | base med (spread) | branch med (spread) | paired med [min..max] | neg/pos | p | rule (a) | rule (b) |
|---|---:|---|---|---|---|---|---|---|
| 1 | 30 (0) | 16.767 (4.257) | 12.642 (2.476) | -4.142 [-7.420..-1.717] | 30/0 | 1.86e-9 | FAIL (4.142 < 4.257) | PASS |
| 2 | 30 (0) | 17.834 (5.547) | 13.087 (5.280) | -4.573 [-7.446..-1.366] | 30/0 | 1.86e-9 | FAIL | PASS |
| 3 | 30 (0) | 17.492 (6.365) | 13.148 (4.454) | -4.308 [-10.175..-2.565] | 30/0 | 1.86e-9 | FAIL | PASS |
| 4 | 30 (0) | 17.545 (3.365) | 12.956 (4.152) | -4.460 [-6.333..-0.605] | 30/0 | 1.86e-9 | PASS | PASS |

Rule (b) passes in all four blocks; rule (a) passes only in block 4. The host
was quiet enough to stay under load1 1.3 but spreads were 3.4-6.4 ms, larger
than the ~4.4 ms paired drop in three blocks. **No overall gate pass is
claimed.** The drop is the r177/r178 cut; r181's commits add no timing gain.

## 4. Full gates on the committed tree (`5055026b`, `$H/r181bin`)

| gate | result |
|---|---|
| `RUST_TEST_THREADS=2 cargo test --workspace --no-fail-fast` | run 1 (under load, with offline bench running): 940 passed / 1 failed / 1 ignored, failure `compressed_gzip_and_deflate_event_streams_decode_events`; clean rerun: **941 passed / 0 failed / 1 ignored** (`cargo-test-clean.log`) |
| isolated flaky checks (1 thread, 3 runs each) | `compressed_gzip_and_deflate_event_streams_decode_events`: pass, pass, pass; `shared_worker_from_dedicated_worker_and_relative_url`: pass, pass, pass |
| `layout_conformance.mjs` | 155/155 (`conformance.log`) |
| `testsite_check.mjs` | 164/164 veyra, 164/164 chromium (`testsite.log`) |
| geometry checksum | **345824525** (was -1171028155; exact difference in section 1), 5400 reads, 136 flushes, 1 full, 655 boxes, errors 0 |
| offline `watch_like_bench` (RUNS=9, WAIT=8000, FRAMES=20) | 27,611 boxes every run, paint diff 0, errors 0 (`offline-watch_like_bench.log`) |
| offline `flex_ancestor_bench` (same) | 24,039 boxes every run, paint diff 0, errors 0 (`offline-flex_ancestor_bench.log`) |
| live watch page (`perf_page`, 1024x768, wait 6000, frames 20, paintcheck 1) | `live.jsonl`: 5 runs, 3 with recs 4 and 2 with recs 3 (page variation); every run errors 0, paint diff 0, settled/watch/meta true; no timing claim |

Live runs: 5 attempts, 3 valid (recs 4), 2 with recs 3; all 5 had errors 0, paint diff 0, settled/watch/meta true.

## Files

- `gate.mjs`, `gate-block{1..4}-flush_ms.json`
- `profile-before.err`, `profile-cut-attempt.err`
- `geom-clean.txt`, `binaries.sha256`
- `cargo-test.log`, `cargo-test-clean.log`, `isolated-*-{1,2,3}.log`
- `conformance.log`, `testsite.log`
- `offline-watch_like_bench.log`, `offline-flex_ancestor_bench.log`
- `live.jsonl`, `build.log`

## What is left

- A real cut that separates: the incremental finish still walks the whole
  candidate subtree and rebuilds text ink on the 46 remove/reinsert flushes
  (~400 nodes each). A delta update for rigidly shifted child subtrees, or a
  text-ink cache keyed by node, is the next thing to try; the simple filter
  tried here did not pay.
- Rule (a) needs a quieter host (spreads under ~3 ms) or more pairs; at ~4.4 ms
  drop, 4-6 ms base spreads hide it.
- The checksum guard and test now expect 345824525; any older binary compared
  against the branch must use the side-specific checksum flag.
