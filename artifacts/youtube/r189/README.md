# r189 layout: row shift bulk-copy tried, not backed by paired gate, reverted

Branch `r177-cut`, HEAD `92fb0dd5` (code `cf7713f5`). Not pushed, not merged;
`main` stays `15aca54`; checksum stays `345824525`; tree clean.

## What was tried

The full ownership move (split old rows and shift the tail in place) is blocked:
`candidate` is an immutable `&LayoutBox` borrowed from `tree.root` for the
whole incremental path, and `try_patch_block_children` also holds
`&mut tree.fragment_group_plans`, so the old child vec cannot be taken out
without a wider borrow refactor.

Feasible part implemented instead: in the reused-child loop of
`try_patch_block_children`, reserve `text_shifts` once and copy each reused
row's text run with one `extend_from_slice`, then append the shift list from
the index range, instead of per-fragment branches and pushes.

Build passed; checksum 345824525, reads 5400, rows 400 match.

## Interleaved profile (5 runs per side, reversed order each pair, best side)

| phase | before ms | after ms | delta ms |
|---|---:|---:|---:|
| layout_children (touched) | 2.832 | 2.574 | −0.258 |
| fragment_group (untouched) | 1.486 | 1.466 | −0.020 |
| layout_finish_incr (untouched) | 2.548 | 2.454 | −0.095 |
| layout_post_swap (untouched) | 1.534 | 1.401 | −0.133 |
| layout_full_doc (untouched) | 2.187 | 2.223 | +0.037 |
| layout_ns | 20.774 | 19.666 | −1.108 |
| total_ns | 23.792 | 22.617 | −1.176 |

Touched phase −0.258 ms is marginal (0.15-0.4), so the rule requires the
paired total to back it.

## Paired check vs parent binary (20 clean pairs, both checksums 345824525)

`gate-block0-flush_ms.json`: base median 15.581 (spread 11.654), branch median
14.971 (spread 12.397), paired median **+0.138 ms** (branch slower), 8/20
negative, p 0.503, rule (a) fail, rule (b) fail. Not backed; reverted.

## Gate and full gates

Tree byte-identical to `92fb0dd5` / `cf7713f5`; r182 gate and full gates still
apply. No speed claim.
