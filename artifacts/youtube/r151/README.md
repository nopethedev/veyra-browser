# r151: geometry flush reduction

Base: main `c9f5231` (plus counters/example only for the fixture; behavior unchanged).
Branch: `r151-geometry-flush`.

## Change
- `ComputedStyle` restyles that differ only in `transform`/`transform-origin` (optionally with paint-only fields) no longer bump the geometry epoch or add layout roots. They are tracked in `DomState::transform_dirty`.
- Geometry reads call `flush_layout` as before, but a transform-only pending change returns cached layout geometry without a flush. `getBoundingClientRect`/`toJSON`/used dimensions compute the transformed rect lazily from the current computed styles (`veyra_layout::layout::transformed_rect_with_styles`).
- `scrollWidth`/`scrollHeight` force a transform refresh only when the transformed node is the measured container or inside it.
- Mixed pending transform + real layout flushes patch the cached layout-box transform styles before the real relayout, so the relayout's `finish_tree` refreshes exact derived geometry without adding extra roots.
- Before paint, pending transforms become dirty roots for the layout pass, preserving exact `box_check` and pixels.
- Added deterministic fixture, harness example, 9+9 comparison script, and `geometry_flush_cache.rs` must-still-flush tests (childList removal, subtree detach, ancestor style change, transform change, combined transform+paint, immediate same-task height read).

## Deterministic geometry fixture (9 runs per side)
Fixture: `tests/fixtures/geometry_reads_bench.html` (400 rows, 80 synchronous mutation/read rounds, 2760 reads).
Harness: `crates/veyra-engine/examples/geometry_bench.rs` (loads five times, reports the lowest thread-CPU flush sample; host CPU contention is noisy, every sample is a full fixture run). Script: `scripts/geometry_reads_bench.mjs`.
Log: `geometry-bench.log`.

Checksum: base `1204684085`, branch `1204684085` (equal).

| metric | base med (spread) | branch med (spread) | delta med | larger spread | separated |
|---|---:|---:|---:|---:|---|
| flush_calls | 62 (0) | 52 (0) | -10 | 0 | yes |
| full_flush_calls | 11 (0) | 6 (0) | -5 | 0 | yes |
| boxes_laid | 21313 (0) | 19278 (0) | -2035 | 0 | yes |
| flush_ms | 87.685 (5.989) | 77.532 (7.852) | -10.153 | 7.852 | yes |
| flush_cpu_ms | 87.713 (5.987) | 77.535 (7.870) | -10.178 | 7.870 | yes |
| flush_layout_only_ms | 82.233 (5.311) | 72.760 (7.143) | -9.473 | 7.143 | yes |
| full_layouts | 1 (0) | 1 (0) | 0 | 0 | no (unchanged) |
| subtree_layouts | 0 (0) | 0 (0) | 0 | 0 | no (unchanged) |

`flush_layout_full` counter on base was 11 vs experimental full layout counter 11; branch 6 full flushes removed (5 combined paint+transform full flushes plus one width-related). Boxes count counts full-layout boxes plus incremental rebuilt boxes in geometry flushes.

## Gates (final code)
- `cargo test --workspace` twice: exit 0 both (97 test binaries each, no failures). `final-cargo-test-run1.log`, `final-cargo-test-run2.log`.
- Layout conformance: 155/155. `final-layout-conformance.log`.
- Testsite: veyra 164/164, chromium 164/164, 0 fail. `final-testsite-check.log`.
- Testsite perf: paint_check_diff=0, errors=1 (intentional boom-test), settled=true. `final-testsite-perf.log`.
- Paint runs 1-3 (YouTube watch, 20 frames, paintcheck): paint_check_diff=0, errors=0, settled=true all. `final-paint-run-{1,2,3}.log`.
- Offline 9+9:
  - watch_like: base wall med 2377.1 ms (spread 355.2), branch 2310.1 ms (spread 360.2); layout med 1076 -> 1029; boxes_laid 27611 identical; paint_check_diff=0 errors=0.
  - flex_ancestor: base wall med 1268.3 ms (spread 135.8), branch 1363.0 ms (spread 441.4, min 1211.6 vs base min 1195.2); layout med 417 -> 447 (spread 104.0); boxes_laid 24039 identical; paint_check_diff=0 errors=0. Branch difference is within branch spread; boxes identical.
- Live 6+6 (YouTube watch, 1024x768, wait 6000, 20 frames, paintcheck): all 12 valid (meta true, recs 4, paint 0, errors 0, settled true). No metric median slower beyond spread:
  - wall_ms base med 52261.75 spread 16086.9; branch 56390.35 spread 36450.9; delta +4128.6 < 36450.9.
  - layout_ms base 15220.5 spread 2861; branch 16202.0 spread 12194.
  - script_ms base 3759.5; branch 3595.0. timer_callback_ms base 9039.95; branch 9797.8 (delta < spread 7633.9). microtask_job_ms base 19048.75; branch 18343.95.
  - flush_layout_calls 152 -> 135.5; flush_layout_full 6 -> 5; boxes_laid med 20134 -> 19790.
  - frame_max_ms base 2204.85 spread 955.7; branch 2755.5 spread 1657.9; delta < spread.

## What is unproven / limits
- Live wall does not separate (delta +4128.6 ms << spread 36450.9 ms); live cannot judge this change. No live improvement is claimed.
- `full_layouts`/`subtree_layouts` in the geometry fixture are unchanged (both 1/0), because all reduction came from transform-only pending flushes; full flush count dropped 11 -> 6.
- Transform-only geometry for scroll extents containing the transformed node still flushes lazily (correct, but not flush-free).
- Host CPU contention made longer benchmark runs noisy; the harness takes the minimum of 5 in-process fixture loads per process to reduce scheduling outliers. Timing numbers are still machine-dependent; counts and checksum are deterministic.

## Merge / alpha
- Deterministic gates passed, so merged to main with `--no-ff`.
- Live wall did not separate, so `v0.2.0-alpha.5` was not cut.
