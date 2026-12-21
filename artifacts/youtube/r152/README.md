# r152: profile inside the incremental geometry flush and narrow block child relayout

Base: main `e1bc97c` (r151 merged; plus commit `097697d` instrumentation/fixture in the comparison build only for profiling fairness; behavior unchanged).
Branch: `r152-incremental-flush` from `e1bc97c`:
- `097697d` r152: extend geometry fixture and split flush cost profiling
- `5af8a4e` r152: patch unchanged block children instead of reflowing the container subtree

Main was not changed. Merge status and alpha status are at the end.

## 1. Extended geometry fixture (live read shape)

`tests/fixtures/geometry_reads_bench.html` now runs 450 deterministic ticks with:
- 900 `scrollHeight` reads (2 per tick) interleaved with small mutations;
- 450 each of `offsetHeight`, `clientHeight`, `target.getBoundingClientRect()` and `mover.getBoundingClientRect()` (5,400 mixed reads total);
- paint/class/transform/inert-attribute ticks, single-row height changes, childList remove+read+reinsert, wrapper subtree detach+read+reinsert, container padding + sibling width changes;
- every 90th tick changes 59 different row heights in one task, giving a real max-59-dirty-roots flush (profile dirty roots median 2, max 59);
- read time is measured with `performance.now()` around the raw geometry reads only (hash mixing outside the timer), reported as `read_ms`.

9+9 alternating base/branch runs (`geometry-bench.log`; checksum identical on every run: `-1171028155`):

| metric | base median (spread) | branch median (spread) | delta med | larger spread | separated |
|---|---:|---:|---:|---:|---|
| flush_calls | 202 (0) | 202 (0) | 0 | 0 | no (equal) |
| full_flush_calls | 15 (0) | 15 (0) | 0 | 0 | no (equal) |
| boxes_laid | 68830 (0) | 17292 (0) | -51538 | 0 | yes |
| flush_ms | 547.236 (198.835) | 312.734 (111.691) | -234.502 | 198.835 | yes |
| flush_cpu_ms | 547.507 (198.925) | 312.964 (111.803) | -234.543 | 198.925 | yes |
| read_ms | 563.295 (202.216) | 327.886 (117.941) | -235.409 | 202.216 | yes |
| flush_layout_only_ms | 494.411 (182.712) | 253.628 (96.241) | -240.783 | 182.712 | yes |

Boxes laid out drop 74.9% (68,830 -> 17,292); read time drops 41.8% (563.3 -> 327.9 ms median); flush time drops 42.8% (547.2 -> 312.7 ms median). Flush count and full flush count are deliberately unchanged: these real geometry mutations still need one flush each; the change removes work inside the flush, not whole flushes.

## 2. Flush cost split and top callsites

Opt-in `VEYRA_PROFILE_FLUSH=1` instrumentation (`scripts/flush_profile.py`) splits `flush_layout`: style snapshot+compare and recalc inside `restyle_dirty`, cached subtree layout, transform-only refresh, `finish_tree` (ancestor/descendant/derived geometry update), full layout fallback, box/metric map copy-back, and residual other. Profiles are the 5 fixture loads per binary; totals/calls below are per fixture run (/5), median is per call.

### Per-run breakdown (ms)

| piece | base | branch |
|---|---:|---:|
| flush total | 680.364 | 402.282 |
| style restyle total | 48.539 | 48.535 |
| - style snapshot + compare (diff) | 4.982 | 4.833 |
| - style recalc | 42.583 | 42.055 |
| layout total | 614.738 | 337.644 |
| - cached subtree layout (`relayout_subtree`) | 563.106 | 280.558 |
| - `relayout_subtree_single` | 551.018 | 269.615 |
| - transform-only refresh (`try_relayout_transform_only`) | 0.422 | 0.501 |
| - `finish_tree` (ancestor/descendant update) | 13.208 | 12.185 |
| - full layout fallback (`layout_document_at`, 15 full flushes) | 46.972 | 53.268 |
| box/metric map copy-back | 17.322 | 16.900 |
| other | 1.076 | 0.893 |

Incremental-only flushes in branch (935/5 = 187 per run): total 336.300 ms, style 36.472 ms, layout 283.369 ms (`relayout_subtree` 280.306, `relayout_subtree_single` 269.569, `finish_tree` 9.777, transform-only 0.487), copy 15.676 ms, other 0.786 ms. Full flushes (75/5 = 15 per run): total 65.982 ms, style 10.373 ms, layout 54.275 ms (`layout_document_at` 52.813, finish_tree 2.384), copy 1.224 ms, other 0.110 ms.

### Top 5 callsites by total time (per run)

Base:
| callsite | calls | total ms | median ms | max ms |
|---|---:|---:|---:|---:|
| relayout_subtree | 201 | 563.106 | 2.7449 | 16.165 |
| relayout_subtree_single | 215 | 551.018 | 2.5775 | 16.133 |
| restyle_dirty | 393 | 48.545 | 0.0362 | 6.143 |
| layout_document_at | 16 | 46.972 | 2.5891 | 6.381 |
| finish_tree | 74 | 13.208 | 0.1232 | 3.234 |

Branch:
| callsite | calls | total ms | median ms | max ms |
|---|---:|---:|---:|---:|
| relayout_subtree | 201 | 280.558 | 0.9728 | 18.663 |
| relayout_subtree_single | 215 | 269.615 | 0.8944 | 18.601 |
| layout_document_at | 16 | 53.268 | 2.7997 | 9.059 |
| restyle_dirty | 393 | 48.535 | 0.0361 | 4.220 |
| finish_tree | 74 | 12.185 | 0.1212 | 1.573 |

`relayout_subtree_single` is inside `relayout_subtree`; `restyle_dirty` and `layout_document_at` are the style and full-layout callsites counted separately in the breakdown above.

### Max-case 59-dirty-root flush (one flush per fixture run)

Base: total 5.152 ms (style 0.636, layout 4.463; single 4.400, subtree 4.443). Branch: total 3.465 ms (style 0.317, layout 3.066; single 2.996, subtree 3.045). The base flush rebuilt the entire 402-box scroll container subtree; the branch lays out only the 59 changed rows (59 fresh boxes, 343 mirrors reused).

## 3. Change and attack on the biggest piece

The profile showed subtree layout was the dominant cost (base 563.1 ms/run; inside it `relayout_subtree_single` 551.0 ms/run), not style diff/recalc (4.98 ms diff, 42.6 ms recalc) or transform refresh (0.42 ms). Debug counts showed why:
- 129 incremental flushes/run picked `#sc` itself and rebuilt its full ~400-402-box subtree (56 childList row removals, 56 wrapper subtree detaches, 17 other child-list/reinsert states): 51,600 boxes/run. After the patch these same flushes lay out 0, 1, 2, 7 or 59 fresh boxes instead (51,538 fewer boxes/run);
- 59-root height change: one flush/run rebuilt all 402 boxes before the patch; now only the 59 changed rows are laid out;
- 15 full flushes/run (initial geometry flush plus 14 width/padding fallbacks) still fall back to full layout (unchanged by this step).

`5af8a4e` adds `try_patch_block_children` in `crates/veyra-layout/src/layout.rs`, called from `relayout_subtree_single` before rebuilding the candidate:
- only when the candidate is a plain fixed-height block whose own computed style is already current, with simple in-flow block children (static, no float/clear/transform/opacity/overflow, zero margins, same x/width, no generated block pseudo content);
- unchanged children reuse their mirror `LayoutBox` (and their text/image runs in paint order), shifted only by the flow cursor delta;
- dirty or newly attached children are the only ones laid out by the engine; removed children are dropped;
- container `scroll_size` is recomputed from the patched children; the existing validation, subtree swap, map refresh and `finish_tree` still run, so exact equality is enforced by the normal pipeline;
- returns the number of freshly laid boxes so `boxes_laid` reflects real work, not reused mirrors.

Fixture debug after the change: childList removal `boxes=0`, reinsert `boxes=1`, subtree detach `boxes=0`, wrap reattach `boxes=2`, 59-root flush `boxes=59`, single-row height change `boxes=1`; all 201 callsite calls still accepted.

Tests added in `crates/veyra-engine/tests/geometry_flush_cache.rs`:
- `block_child_patch_matches_full_layout_and_still_flushes`: exact `box_check` (`exact_diff=0`) against a full layout after initial, childList removal, reinsert, subtree detach, reattach, 59-row height change and restore, ancestor padding, transform change, and same-task height change; asserts one flush per real mutation and no flush for transform-only edits.
- Existing `cached_and_layout_affecting_geometry_reads_still_flush_immediately` still covers the same five must-still-flush cases; both tests pass.

## 4. Gates

- `cargo test --workspace` twice: exit 0 both, 97 test binaries ok, 0 failures (`gates-cargo-test-run1.log`, `gates-cargo-test-run2.log`).
- Layout conformance: 155/155 (`gates-layout-conformance.log`).
- Testsite check: veyra 164/164, chromium 164/164, 0 fail (`gates-testsite-check.log`).
- Testsite perf: paint_check_diff=0, errors=1 (intentional boom-test), settled=true, rowcheck/boxcheck exact_diff=0 (`gates-testsite-perf.log`).
- Paint runs 1-3 (YouTube watch, 1024x768, wait 6000, 20 frames, paintcheck): paint_check_diff=0, errors=0, settled=true all (`paint-run-1..3.log`).
- Offline 9+9:
  - watch_like: boxes_laid 27611 identical; wall median 2292.0 -> 2189.3 ms (spread 532.4 -> 402.5); layout 1041 -> 990 ms; flush_layout 907.3 -> 886.1 ms; paint_check_diff=0 errors=0.
  - flex_ancestor: boxes_laid 24039 identical; wall median 1199.6 -> 1296.7 ms (spread 211.5 -> 468.2, branch min 1206.4 vs base min 1163.4); layout 388 -> 434 ms (spread 68 -> 247); flush_layout 339.7 -> 376.7 ms; branch difference is within branch spread; paint_check_diff=0 errors=0.
- Live 6+6 (YouTube watch, 1024x768, wait 6000, 20 frames, paintcheck): all 12 valid (meta true, recs 4, paint 0, errors 0, settled true). No metric median slower beyond spread:
  - wall_ms base med 50860 spread 37020 (min 43310 max 80330); branch med 53750 spread 13100 (min 47450 max 60550); delta +2888 < 37020.
  - layout_ms base 14870 -> branch 14520; flush_layout_ms 13590 -> 12540; boxes_laid 19570 -> 19650; flush_layout_calls 142.5 -> 147.5; flush_layout_full 5 -> 5; frame_max_ms 2385 -> 2852 (delta < spread 5218); script/timer/microtask all within spread.
  - Live wall does not separate by more than the larger spread (delta +2888 << 37020).

## 5. What the incremental flush still spends time on (branch, per fixture run)

- Cached subtree layout 280.6 ms: `relayout_subtree_single` 269.6 ms. After the child patch, most remaining work is the per-flush mirror traversal/clone/map maintenance for the scroll container (each patch still walks and clones 400 child mirror boxes and regroups 400 text fragments) and the 27 body-container relayouts (407 boxes each) triggered by the multi-tick mutations. Max single call in the fixture is 18.6 ms (noisy width/padding fallback path).
- Full layout fallback 52.8 ms over 15 flushes (initial + 14 width/padding changes with `candidate width inputs changed` declines) that still rebuild the document. This is the next largest single target after the fast child patch.
- Style recalc 42.1 ms (plus 4.8 ms snapshot/compare): unchanged by this round; equal-style skip / one-root style map avoidance still untouched.
- Box/metric map copy-back 16.9 ms; `finish_tree` 12.2 ms; transform refresh 0.5 ms; other 0.9 ms.

## Merge / alpha

- Literal merge gate: checksum equal, cargo tests x2, conformance, testsite, paint and offline/live checks all pass; **boxes laid out, flush ms and read ms separate by more than the larger spread**, but **flush_calls (202 vs 202) and full_flush_calls (15 vs 15) are equal, not better**, so the stated "each better by more than the larger spread" merge condition did not hold. Main was left at `e1bc97c`; the branch and commits above are ready if the next round accepts unchanged count metrics or attacks full fallback / flush elimination.
- Live wall did not separate (delta +2888 ms < larger spread 37020 ms), so `v0.2.0-alpha.5` was not cut.
