# r178 layout performance: group-plan validation and style subtree skip

The branch is `r177-cut` at `9c943389`; r178 adds two commits on top. Nothing
was pushed to origin. `main` stayed at `15aca54`.

## Starting state

The uncommitted edits that the earlier r178 attempt left in another checkout
(`crates/veyra-css/src/cascade.rs`, `crates/veyra-css/src/style.rs`,
`crates/veyra-dom/src/node.rs`) were not a usable r178 cut: `cascade.rs` and
`style.rs` were byte-identical to `9c943389`, and `node.rs` was an older copy
without `subtree_epoch` / `shadow_epoch`, which the r177 `layout.rs` calls. The
r178 work starts from a clean `9c943389` tree and keeps every r177 change.

## Profile of `9c943389` against `15aca54` (geometry fixture)

Release `geometry_bench` on `tests/fixtures/geometry_reads_bench.html`,
`VEYRA_PROFILE_FLUSH=1`, five internal runs, per-fixture totals in ms. The
instrumented flush total includes ~6.3 ms of profiler print time, so use the
phase numbers as a ranking, not as the clean wall time.

| Phase | ms per fixture |
| --- | ---: |
| layout finish incremental (`finish_tree_text_incremental`) | 3.006 |
| fresh + reused child loop in `try_patch_block_children` | 2.971 |
| unattributed layout work (`layout_other`) | 2.820 |
| full-document layout | 2.696 |
| fragment grouping (`group_ns`, before the r178 plan fix) | 1.498 |
| full `finish_tree` | 1.428 |
| post-patch swap / paths / text | 1.221 |
| `ft_inc_walk` / `ft_inc_text_ink` | 1.015 / 0.784 |

Clean `geometry_bench` on `9c943389` now reports `flush_ms` 16–17 ms and
`read_ms` 46–47 ms on an idle host (the 26 ms run seen earlier was taken while
the host was loaded); `15aca54` reports `flush_ms` 21–22 ms on the same host.
The `restyle_dirty` path outside the flush measured 26.2 ms per fixture in the
r177 profile.

## r178 cuts

1. **`FragmentGroupPlan` key without global DOM epochs.** `9c943389` mixed the
   document-wide `child_epoch` and `shadow_epoch` into the plan key, so any
   unrelated child-list change threw every plan away (`patch_group_skips` was
   0 of 104 calls). The plan now stores the resolved direct-child index of
   every old text and image fragment (`text_child`, `image_child`); a hash hit
   validates those indices live against the DOM with `fragment_child` /
   `direct_child` before reuse. Reparenting a text owner or changing child
   lists fails validation exactly; unrelated mutations no longer invalidate.
   `patch_group_skips` is 47 of 104 calls on the fixture (`group_ns`
   1.498 -> 1.50 ms; the hit path still hashes the fragment ids).
2. **Skip unchanged child subtrees in `style_children`.** `style_children` now
   runs only the memo lookup for a child whose memo key id, per-subtree
   `style_epoch`, and shadow epoch all match the stamp recorded when its
   subtree was last styled in full. `style_epoch` is a new per-node DOM
   version bumped on the node and its ancestors by attribute writes and
   child-list changes (`node.rs`). The skip is off inside `compute()`, which
   clears the `styles` map, and for shadow hosts and query containers.
   Counter `style_children_skips` (new field in `geometry_bench`) is 112 per
   fixture run; instrumented `restyle_dirty` recalc fell from 26.2 to 15.7 ms
   per fixture.

The r178 cuts alone, against `9c943389`, showed no `flush_ms` change: one
30-pair block gave median paired delta +0.211 ms, 13/30 negative, p 0.58
(`gate-r177-vs-r178-cut1-block1-flush_ms.json`). The style win is in restyle
recalc, not in the flush metric.

## Strict gate (`15aca54` base against r178)

`gate.mjs`, `geometry_bench` fixture, `flush_ms` (the r177 gate metric), guard
`load1 <= 1.3` before every run, up to 30 clean pairs per block. Rule (a):
`|median paired delta| > max(spread base, spread branch)`. Rule (b): paired
deltas median < 0 and two-sided sign-test p < 0.05.

| Block | base min / median / spread | branch min / median / spread | paired median delta | negative / pairs | p | rule (a) | rule (b) |
| ---: | --- | --- | ---: | ---: | ---: | --- | --- |
| 1 | 22.124 / 23.704 / 3.853 | 16.191 / 18.389 / 4.559 | -5.334 | 30/30 | 1.86e-9 | **pass** | **pass** |
| 2 | 20.322 / 23.177 / 15.777 | 15.627 / 17.781 / 15.422 | -5.121 | 28/30 | 8.68e-7 | fail | **pass** |
| 3 | 18.860 / 29.301 / 21.892 | 16.849 / 23.395 / 19.322 | -6.709 | 30/30 | 1.86e-9 | fail | **pass** |

Rule (b) passed in all 3 blocks; rule (a) passed in block 1 only, where host
jitter was small, and failed in blocks 2 and 3 where spreads were 15.8 and 21.9
ms against a 5–7 ms win. The rule (b) win is the r177 structural cut carried on
this branch; the r178 cuts do not add to the flush median.

## Functional gates

- `cargo test --workspace --no-fail-fast`, `RUST_TEST_THREADS=2`: **941 passed,
  0 failed, 1 ignored**. One earlier run overlapped a release build and failed
  the known timing-sensitive `shared_worker_from_dedicated_worker_and_relative_url`;
  it passed 3/3 isolated and in the clean workspace run.
- `layout_conformance.mjs`: **155/155** match Chromium.
- `testsite_check.mjs`: **164/164 in Veyra and 164/164 in Chromium**.
- Geometry checksum: **-1171028155** on base, `9c943389`, and r178; 5,400
  reads, 136 flushes, 1 full, 655 boxes, errors 0.
- Offline bench (`offline_bench.mjs`, `RUNS=9`, `WAIT=8000`, `FRAMES=20`):
  watch_like_bench 27,611 boxes each run, flex_ancestor_bench 24,039 boxes each
  run, 1 full + 15 subtree layouts each, paint diff 0, errors 0 on both
  fixtures.
- Live watch page (`perf_page`, 1024x768, `--wait=6000 --frames=20
  --paintcheck=1`): `live.jsonl` has 25 runs, 19 qualified (base 10/10, branch
  9/10). Every run settled with watch true, metadata true, zero errors and
  `paint_check_diff=0`. The branch's pair 10 got 3 recommendations instead of 4
  in all three attempts (the same page variation r156 saw with pair 10), so
  pair 10 has no qualified branch side. `live-summary.txt` holds the numbers;
  wall median base 70,933.6 ms (spread 63,663.2) vs branch 76,973.3 (spread
  32,334.1), paired median +2,388.6 ms. No live speedup is claimed.

Binaries: `binaries.sha256`.
