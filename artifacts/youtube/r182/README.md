# r182 layout: delta-shift rigid reused child rows in incremental finish

Branch `r177-cut`, start `ebfe2759`. Not pushed, not merged; `main` stays
`15aca54`. Checksum stays `345824525` (side-specific gate checksum flags:
base `15aca54` `-1171028155`, branch `345824525`).

## What landed

Commit `70fe840a` (code) and the evidence commit (this README, HANDOFF, logs).

- `try_patch_block_children` now records the indices of freshly laid children.
- In `relayout_subtree_single`, for a same-box block patch with deferred child
  shifts, reused children that are plain in-flow block/text subtrees (no
  pseudo, no transform, no containing block, no inline) are marked rigid with
  their per-child `dy`. Style-handle updates are still rigid because their
  style values matched.
- `finish_tree_text_incremental` takes that list. For a rigid child it shifts
  the stored `tree.boxes` and `tree.metrics` by `dy` and reuses the stored
  scroll extent and `paint_bounds` instead of walking the child subtree.
  Text ink is built only for the candidate, path prefixes and the children
  that still need a walk (`build_text_ink_dense_needed`).
- This targets the 46 remove/reinsert flushes (modes 5/6) and the 3 burst
  flushes where the old finish walked all ~400 child rows each time.

## Phase profile (best of 3 alternating runs each, `VEYRA_PROFILE_FLUSH=1`)

Before = `$H/r181bin/geometry_bench` (`ebfe2759`), after =
`$H/r182bin/geometry_bench` (`70fe840a`). Full files:
`profile-before.err`, `profile-after.err`, `profile-table.tsv`. 680 flush
samples each; host load 0.35 at the end of the run (it was 0.4-1.3 during).

| phase | calls/run | before ms | after ms | delta ms |
|---|---:|---:|---:|---:|
| layout_finish_incr | 80 incremental finishes | 3.557 | 2.744 | **-0.813** |
| - ft_inc_text_ink | 80 | 0.899 | 0.727 | -0.172 |
| - ft_inc_walk | 80 | 1.467 | 0.629 | **-0.838** |
| - ft_inc_remove | 80 | 0.646 | 0.841 | +0.194 |
| - ft_inc_metrics | 80 | 0.178 | 0.176 | -0.001 |
| - ft_inc_paint | 80 | 0.153 | 0.155 | +0.002 |
| layout_children | 104 patch-group calls | 2.774 | 2.893 | +0.120 |
| fragment_group | 104 | 1.444 | 1.495 | +0.050 |
| layout_post_swap | 162 single patches | 1.811 | 1.504 | -0.307 |
| layout_finish_full | 43 full finishes | 1.700 | 1.611 | -0.089 |
| layout_full_doc | 1 full layout | 2.265 | 2.223 | -0.042 |
| layout_ns | 136 flushes | 22.080 | 20.925 | -1.155 |
| total_ns | 136 | 25.518 | 23.996 | -1.522 |
| style_ns | 136 | 1.069 | 0.568 | -0.500 |
| layout_profiler_output_ns | 680 | 4.261 | 4.055 | -0.207 |

The touched phase (`layout_finish_incr`) drops 0.81 ms and its walk part
drops 0.84 ms. **This does not reach the 2.5 ms per-phase target.** Other
phases moved with host noise (style, children, fragment group); earlier
best-of runs on the same build gave `layout_finish_incr` -0.32 to -0.45 ms
with `layout_post_swap` +0.4 ms, so the phase drop is real but modest and the
total is not a separated win.

## Parent comparison r181 (`ebfe2759`) vs r182 (`70fe840a`)

Not a substitute for the base gate; measured with the same gate script and
parent checksum on both sides (host was noisy, spreads 7-13 ms):

- run 1: 20 clean pairs, base med 14.382 (sp 6.466), branch 15.027 (sp 7.111),
  paired -0.360 ms, 11/20 negative, p 0.82, rules (a) and (b) fail.
- run 2: 24 clean pairs, base med 18.221 (sp 10.692), branch 18.473 (sp
  12.885), paired +0.024 ms, 12/12, p 1.0, rules fail.

So the cut's own flush_ms win is not separated from host noise yet. I kept it
because the touched phase moved down consistently and checksum/behaviour are
unchanged, but **no speed claim is made for the cut**.

## Strict gate vs base `15aca54` (`flush_ms`, 30 clean pairs/block)

Base `$H/r178bin/base/geometry_bench`, branch `$H/r182bin/geometry_bench`.
Guard load1 <= 1.3. Blocks 1, 2, 4 were re-run in the quiet window; the host
got noisy again during those runs (load1 0.35 -> 0.98, spreads 14-29 ms). Block
3 was the quiet run. Load averages: 0.35-1.04 around the quiet run, 0.98-1.27
after the last block.

| block | pairs (rej) | base med (spread) | branch med (spread) | paired med [min..max] | neg/pos | p | rule (a) | rule (b) |
|---|---:|---|---|---|---|---|---|---|
| 1 | 30 (0) | 20.140 (14.412) | 15.224 (5.270) | -5.905 [-15.544..-1.152] | 30/0 | 1.86e-9 | FAIL | PASS |
| 2 | 30 (0) | 23.014 (28.878) | 16.151 (9.896) | -6.184 [-26.209..-1.658] | 30/0 | 1.86e-9 | FAIL | PASS |
| 3 | 30 (0) | 17.715 (1.350) | 12.828 (0.975) | -4.801 [-5.555..-4.165] | 30/0 | 1.86e-9 | PASS | PASS |
| 4 | 30 (0) | 21.127 (15.129) | 15.402 (19.500) | -5.782 [-15.483..+4.923] | 29/1 | 5.77e-8 | FAIL | PASS |

Rule (b) passes in all four blocks. Rule (a) passes only in block 3 (the quiet
block, load ~0.4-1.0). Both rules pass 1 of 4 blocks, so the early-stop rule
(3 times) is not reached and **the overall gate is not a pass**. The ~4.8-6.2
ms drop is the r177/r178 cut plus any small r182 contribution; r182's own
contribution is not separated.

## Full gates (committed tree `70fe840a`, `$H/r182bin`)

| gate | result |
|---|---|
| `RUST_TEST_THREADS=2 cargo test --workspace --no-fail-fast` | **941 passed / 0 failed / 1 ignored** (`cargo-test.log`); no isolated reruns needed |
| `layout_conformance.mjs` | 155/155 (`conformance.log`) |
| `testsite_check.mjs` | 164/164 veyra, 164/164 chromium (`testsite.log`) |
| checksum | **345824525**, 5400 reads, 136 flushes, 1 full, 655 boxes, errors 0 |
| offline `watch_like_bench` (9 runs, WAIT=8000, FRAMES=20) | 9/9 runs paint diff 0 errors 0, 27,611 boxes (`offline-watch_like_bench.log`) |
| offline `flex_ancestor_bench` (same) | 9/9 runs paint diff 0 errors 0, 24,039 boxes (`offline-flex_ancestor_bench.log`) |
| live watch page (`perf_page`, 1024x768, wait 6000, frames 20, paintcheck 1) | 4 runs: 3 with recs 4, 1 with recs 3; every run errors 0, paint diff 0, settled/watch/meta true (`live.jsonl`) |

## Files

`gate.mjs`, `gate-block{1..4}-flush_ms.json`, `profile-before.err`,
`profile-after.err`, `profile-table.tsv`, `binaries.sha256`, `build.log`,
`cargo-test.log`, `conformance.log`, `testsite.log`,
`offline-*.log`, `live.jsonl`.

## What is left

- The phase drop is ~0.8 ms (best) but under the 2.5 ms target and the parent
  flush_ms comparison is noise-level; a larger cut is still needed.
- The remaining finish cost after this cut: `ft_inc_remove` (0.84 ms, marking
  old nodes changed and removing stale maps), `ft_inc_text_ink` (0.73 ms still
  scans all 800 text runs to filter), and `ft_inc_walk` (0.63 ms on fresh rows
  and small candidates). A node→text index or a persisted per-node ink cache
  that is invalidated on shift/splice would cut the text-ink scan.
- Rule (a) passes only on the quiet block; the host regularly swings to 5-29
  ms spreads while load1 stays under 1.3, so a clean pass needs repeated quiet
  windows.
