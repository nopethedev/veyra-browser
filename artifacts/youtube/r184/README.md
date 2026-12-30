# r184 layout: simple-shift bookkeeping cut tried and reverted; no code landed

Branch `r177-cut`, HEAD `7bc99387` (code identical to r182 `cf7713f5`).
Not pushed, not merged; `main` stays `15aca54`. Checksum stays `345824525`.

No new code commit landed in r184. One cut was implemented and reverted; the
second shape was assessed and left for the next round.

## Attempt 1: simple-shift map/loop bookkeeping

Target: `ft_inc_remove` (0.55-0.84 ms), which is mostly the simple-shift loop
over ~400 shifted nodes in 31 flushes. Change tried: replace the
`last_changed_metrics: NodeSet` (HashSet) field with the existing dense
`NodeBitset`, so the ~45k per-flush mark inserts become bitset sets; the
`page.rs` cached-metrics loops iterate the bitset instead.

Checksum after the change: 345824525 (matches), reads 5400, rows 400.

Interleaved profile, 5 runs per side in order base/branch then branch/base,
best of each side, host load 0.9-1.3; `profile-before.err`,
`profile-after.err`, `profile-table.tsv`:

| phase | calls/run | before ms | after ms | delta ms |
|---|---:|---:|---:|---:|
| layout_finish_incr | 80 | 2.046 | 2.664 | +0.618 |
| ft_inc_text_ink (untouched) | 80 | 0.565 | 0.752 | +0.187 |
| ft_inc_walk (untouched) | 80 | 0.434 | 0.729 | +0.296 |
| ft_inc_remove (touched) | 80 | 0.555 | 0.486 | **−0.069** |
| layout_children (untouched) | 104 | 3.282 | 3.202 | −0.080 |
| fragment_group (untouched) | 104 | 1.154 | 1.738 | +0.585 |
| layout_post_swap (untouched) | 162 | 1.096 | 1.692 | +0.596 |
| layout_full_doc (untouched) | 1 | 2.353 | 2.424 | +0.071 |
| layout_ns | 136 | 18.538 | 25.909 | +7.371 |
| total_ns | 136 | 21.144 | 29.585 | +8.441 |

Untouched phases moved by −0.08 to +0.60 ms in both directions and run totals
ranged 21-49 ms, so the run is host drift. The touched phase moved only
−0.069 ms. Paired check against the r182 binary (20 pairs, both checksums
345824525, `parent-pair-bitset-flush_ms.json`): base median 15.731 (spread
15.298), branch median 15.433 (spread 11.394), paired median −0.160, 11/20
negative, p 0.82. No separation; reverted. The mark inserts are a small part
of the remove phase; the two HashMap updates per shifted node are the rest.

## Shape 2: text ink index / persisted ink cache

Not implemented this round. Analysis: `tree.texts` has all ~800 fragments
replaced by the block patch splice, so a node-to-text index rebuilt at splice
moves the same ~800-entry build cost from `ft_inc_text_ink` into the splice
loop (no net cut). A sparse map with a full scan was already shown worthless
in r183 (−0.065 ms). The shape with real headroom is a persisted per-node ink
cache stored relative to the node's box top/left, so a delta shift of rigid
rows needs no ink update and only fresh/changed nodes recompute; ancestors of
changed text need invalidation. This is left as the next round's cut.

## Gate and full gates

The tree is byte-identical to `7bc99387` (r182 code `cf7713f5`), so the r182
results still apply and were not re-run:

- Gate vs base `15aca54`: rule (b) passed 4/4 blocks; rule (a) passed only the
  quiet block 3 (paired −4.801 ms [−5.555..−4.165], base spread 1.350, branch
  0.975, 30/0, p 1.86e-9). Blocks 1, 2, 4 failed rule (a) on 5-29 ms spreads.
  Checksums base −1171028155, branch 345824525.
- Full gates: cargo test --workspace 941 passed / 0 failed / 1 ignored;
  conformance 155/155; testsite 164/164 both engines; offline 9/9 runs per
  fixture, paint diff 0, errors 0; live watch page 4 runs clean.

## What is left

- Persisted relative per-node text ink cache (invalidated for fresh/changed
  nodes and ancestors of changed text) to cut `ft_inc_text_ink` without a
  per-flush 800-fragment index build.
- `ft_inc_remove` is the simple-shift HashMap updates for ~400 nodes in 31
  flushes plus the simple-shift loop; a dense map keyed by NodeId, or a row
  range offset applied at read time, would be needed for a larger cut.
