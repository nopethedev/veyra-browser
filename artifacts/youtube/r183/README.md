# r183 layout: two finish cuts tried and reverted; no code landed

Branch `r177-cut`, HEAD `cf7713f5` (r182), tree otherwise unchanged. Not
pushed, not merged; `main` stays `15aca54`. Checksum stays `345824525`.

No new code commit landed in r183. Two cuts on the r182 finish breakdown were
implemented, measured against the r182 binary (`$H/r182bin/geometry_bench` =
`70fe840a`), and reverted because the touched phase did not separate.

## Attempt 1: old-node remove/mark (0.84 ms target)

Change tried: stop inserting every old node into `last_changed_metrics` in
`finish_tree_text_incremental`; mark only removed nodes there and mark shifted
rigid nodes inside `shift_rigid_subtree_maps` (walked nodes already mark
themselves).

Best of 3 alternating runs each, `VEYRA_PROFILE_FLUSH=1`, 680 flush samples,
host load about 1.1; files `attempt1-oldnode-before.err`,
`attempt1-oldnode-after.err`, `attempt1-oldnode-table.tsv`:

| phase | calls/run | before ms | after ms | delta ms |
|---|---:|---:|---:|---:|
| layout_finish_incr | 80 | 1.676 | 2.021 | **+0.345** |
| ft_inc_text_ink | 80 | 0.496 | 0.601 | +0.105 |
| ft_inc_walk | 80 | 0.353 | 0.551 | +0.197 |
| ft_inc_remove | 80 | 0.393 | 0.400 | +0.006 |
| layout_children | 104 | 1.778 | 2.107 | +0.329 |
| layout_post_swap | 162 | 0.902 | 1.124 | +0.222 |
| layout_ns | 136 | 14.425 | 16.663 | +2.239 |

The remove phase did not drop (the loop's cost is mostly the bitset pass and
the simple-shift map updates, not the mark inserts), and the mark inserts
moved into the rigid-shift walk (+0.197 ms there). The change was slower on
the touched phase and was reverted.

## Attempt 2: sparse text ink for small needed sets (0.73 ms target)

Change tried: in `build_text_ink_dense_needed`, when 64 or fewer nodes are
needed, build a sparse `NodeMap` ink instead of zeroing a dense vector up to
the highest node id; the scan over all 800 text runs stays.

Best of 4 alternating runs (order reversed each pair to reduce drift),
`VEYRA_PROFILE_FLUSH=1`, host load about 1.3:

| phase | calls/run | before ms | after ms | delta ms |
|---|---:|---:|---:|---:|
| layout_finish_incr | 80 | 2.579 | 2.309 | -0.270 |
| ft_inc_text_ink | 80 | 0.757 | 0.693 | **-0.065** |
| ft_inc_walk | 80 | 0.595 | 0.502 | -0.093 |
| ft_inc_remove | 80 | 0.598 | 0.551 | -0.047 |
| layout_children | 104 | 2.668 | 2.257 | -0.411 |
| fragment_group | 104 | 1.411 | 1.171 | -0.240 |
| layout_post_swap | 162 | 1.531 | 1.133 | -0.398 |
| layout_ns | 136 | 21.316 | 18.369 | -2.947 |
| total_ns | 136 | 24.331 | 21.000 | -3.331 |

Untouched phases (children, fragment group, post-swap) all moved by 10-20%
in the same direction as the touched phase, so this run is dominated by host
drift, not the change. The text-ink phase itself moved only -0.065 ms, far
under the 2.5 ms target and inside noise. Reverted; no speed claim.

## Why the target was not reachable from these three phases

The r182 best-of run had `ft_inc_text_ink` 0.73 ms, `ft_inc_remove` 0.84 ms
(mostly the simple-shift loop over ~400 shifted nodes in 31 flushes, not the
mark loop) and `ft_inc_walk` 0.63 ms (fresh rows). Even removing all of the
text-ink scan or the mark inserts cannot give 2.5 ms on one phase; a node to
text index or an ink cache persisted across flushes is needed for a bigger
text-ink cut, and the simple-shift map updates need a separate shape.

## Gates and full gates

The tree is byte-identical to `cf7713f5` (r182), so the r182 results still
apply and were not re-run:

- Gate vs base `15aca54` (r182): rule (b) passed 4/4 blocks; rule (a) passed
  only in the quiet block 3 (paired -4.801 ms, base spread 1.350, branch
  spread 0.975, 30/0, p 1.86e-9); blocks 1, 2, 4 failed rule (a) on 5-29 ms
  spreads. Checksums base -1171028155, branch 345824525.
- Full gates (r182, `70fe840a`): cargo test --workspace 941 passed / 0 failed
  / 1 ignored; conformance 155/155; testsite 164/164 both engines; offline
  9/9 runs per fixture paint diff 0 errors 0 (27,611 and 24,039 boxes); live
  watch page 4 runs (3 recs 4, 1 recs 3), all errors 0, paint diff 0,
  settled/watch/meta true.

## What is left

- Old-node remove/mark cost is mostly the simple-shift loop over 400 shifted
  nodes in `finish_tree_text_incremental`, not the mark inserts; cut that loop
  with a bulk map shift or a node-range shift.
- The text-ink scan over 800 runs needs a node-to-text index or a persisted
  ink cache invalidated on shift/splice; a sparse map only saves the dense
  vector zeroing (-0.065 ms).
- Host drift is large (untouched phases move 10-20% between runs), so phase
  measurements need back-to-back interleaving and best-of comparison; gate
  rule (a) needs quiet windows with base spreads under ~5 ms.
