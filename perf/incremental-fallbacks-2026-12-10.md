# Incremental layout fallbacks and the stored key map, 2026-12-10 (chunk 3)

Before: `b476505`. After: this chunk. Same A/B method as before: two binaries,
interleaved in one session, 2 sessions x 2 repeats, minimum of each metric.

## Rebuild counters (`VEYRA_DEBUG_INCREMENTAL=1`, testsite, 1 run)

| result | before | after |
|---|---:|---:|
| accepted by the incremental path | 55 | 73 |
| declined: a following sibling cannot be shifted rigidly | 3 | 0 |
| declined: dirty node has no box | 15 | 0 |
| declined: the reflow changed nothing | 0 | 0 |
| **total rebuilds** | 73 | 73 |

All 73 testsite rebuilds now take the incremental path, and the testsite still
passes 161/161.

## What each fallback was, and what handles it now

| case | count | handled by |
|---|---:|---|
| a node that was removed from the document is queued dirty | 11 | it has no box and needs none: the removal itself dirties the box it left, which is laid out again |
| a detached `<section>`, `<a>`, `<fragment>` or custom element in the dirty list | 4 | same skip; the connected check tells a removed node from one the tree lost |
| an out-of-flow box inside a following sibling, anchored to a box that does not move | 3 | it keeps its position and its text stays with it |
| an out-of-flow box anchored to a box the shift grows, with a `bottom` offset | 0 on this page | it moves down with the delta |

Still declining (each keeps the full-layout fallback):

- a dirty node that is still in the document but has no box anywhere up its
  chain (only a full pass can create the box), and every dirty node inside a
  shadow tree;
- a following sibling with `clear`, a fixed-position box inside it, or an
  out-of-flow box with no recorded containing block;
- a reflow whose result is the same box (it saves no work and would swap a
  subtree the paint pass already knows about).

## Pixels

All nine renders are byte-identical to the table in `docs/HANDOFF.md`:
`39497bc7…` structural, `584b26ea…` hover-focus plain, `a1f06239…` hover,
`9f546d99…` focus, `6f07ed40…` dom-large, `021834c5…` text-heavy,
`3f7b1646…` table-large, `95d0da82…` paint-heavy, `45842b9d…` script-mutate.

## Perf

Whole corpus, two binaries (`b476505` and this chunk), interleaved, 2 sessions
x 2 repeats, minimum. **The box drifted hard during this run** (the two base
sessions summed to 7,058 ms and 4,899 ms with the same binary), so single rows
here are not trustworthy:

| page | CPU before | CPU after | style before | style after |
|---|---:|---:|---:|---:|
| testsite | 2,851 ms | 2,497 ms | 136 ms | 105 ms |
| text-heavy | 390 ms | 374 ms | 15 ms | 15 ms |
| table-large | 242 ms | 284 ms | 6 ms | 6 ms |
| dom-large | 381 ms | 377 ms | 60 ms | 59 ms |
| paint-heavy | 812 ms | 656 ms | 11 ms | 11 ms |
| script-mutate | 222 ms | 249 ms | 10 ms | 9 ms |
| total | 4,899 ms | 4,436 ms | | |

So the two pages that matter were measured again on their own, 3 sessions x
2 repeats each, alternating the binaries:

| page | CPU before (all sessions) | CPU after (all sessions) |
|---|---|---|
| testsite | 3,108 ms (4129 / 3876 / 3108) | 3,101 ms (3775 / 3733 / 3101) |
| script-mutate | 219 ms (309 / 279 / 219) | 222 ms (302 / 251 / 222) |

**The honest reading: this chunk is neutral on time.** The 18 rebuilds it now
accepts cost less than the run-to-run spread of the box, and the stored key map
saves microseconds per restyle. What it buys is that the incremental path is now
the only path taken on the testsite, so its correctness is exercised on every
rebuild, and the remaining full layouts on a mutating page are gone.
