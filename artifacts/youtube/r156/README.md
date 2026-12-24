# r156 geometry reads

The local starting point was r155 (`3352c3f`). The fetch returned `cf641f3`,
five commits beyond the local tracking ref `f688639`. All five were already
ancestors of the starting point. Nothing was pushed.

## What the profile showed

The [instrumented r155 fixture](profile.log) used temporary timers enabled
by `VEYRA_PROFILE_FLUSH=1`. The numbers below are totals per fixture, averaged
over the binary's five internal runs. Timing individual comparisons adds
overhead. The clean release binaries supplied the timing gate.

| Work | ms per run |
| --- | ---: |
| Compare computed styles for child reuse | 12.008 |
| Look up those computed styles | 1.696 |
| Build the old-child map and check eligibility | 0.877 |
| Group old text and image runs | 4.875 |
| Lay out fresh children | 1.071 |
| Allocate their box handles | 0.019 |
| Build new node sets and record damage | 3.586 |
| Remove and rebuild paths | 3.311 |
| Swap and shift boxes | 0.817 |
| Splice text and record paint edits | 6.053 |
| Copy back boxes / text signatures / metrics | 0.726 / 4.308 / 0.752 |
| Restyle snapshots / cascade / comparison across the entire fixture | 0.616 / 21.581 / 1.154 |

The child loop already had the old style in each box. It compared 41,508
styles by value, including 39,729 pairs pointing at the same immutable object.
There was no separate per-child style allocation. The restyle snapshot walk
runs in the engine, often in a getter before the timed layout flush.

## Changes and controls

- A dirty child or descendant still forces layout. Otherwise identical style
  handles allow sharing. Different handles still get full value comparison
  because a parent dirty root can cover a changed child.
- Synchronous reads use their own layout mirror. They no longer generate
  paint edits, hidden-node lists or damage sets in the subtree swap. The
  mirror drops its paint snapshot identity and advertises full damage and
  full map copies. It still maintains the geometry, paths, text and images.
  The next paint compares text signatures with the previous rebuilt frame.
- Rewriting the same serialized inline declaration keeps the existing scope
  of pending restyles. Attribute writes still happen. Missing and empty
  attributes remain distinct. Pending geometry work still disables the
  child-list shortcut when the cascade reports a layout change.
- The fixture counts fresh direct child styles as `style_snapshots`, full
  value comparisons as `style_comparisons`, and old styles captured during
  restyle as `restyle_snapshots`. The [nine count samples](counters.tsv)
  use a separate r155 build with counters since r155 lacked those fields.

## Deterministic gate

Build `geometry_bench` in release mode for each revision. Run
`RUNS=9 BASE_BIN=... BRANCH_BIN=... node scripts/geometry_reads_bench.mjs`.
[All 18 runs](geometry-bench.log) used the original fixture, alternating
base and candidate on one CPU. Spread is maximum minus minimum. The
established harness takes the lowest flush CPU sample of five per process.
No values were dropped from the 9+9 summary.

| Metric | r155 median (spread) | r156 median (spread) | Change |
| --- | ---: | ---: | ---: |
| Flush ms | 66.582 (6.859) | 46.975 (11.517) | −19.607 |
| Read ms | 104.720 (9.701) | 76.083 (15.679) | −28.637 |
| Flush CPU ms | 66.586 (6.871) | 46.974 (11.505) | −19.612 |
| Layout-only ms | 60.133 (5.309) | 44.735 (11.115) | −15.398 |
| Full style comparisons | 41,508 (0) | 1,713 (0) | −39,795 |
| Child style snapshots | 112 (0) | 112 (0) | 0 |
| Restyle snapshots | 23,357 (0) | 12,049 (0) | −11,308 |

All runs had checksum `-1171028155`, 5,400 reads, 136 flushes (one full),
655 boxes laid, zero mirror box and text copies, and zero errors. A separate
[per-value comparison](trace-check.log) matched all 5,400 results.

## Experiment record

- The style-only trials were noisy during compilation, with compilation
  paused, and after [CPU calibration](calibration.log). The [reverse
  comparison](geometry-style-ablation.log) isolated the 39,795 avoided
  comparisons with zero spread. Individual wall times did not separate.
- [Cloning the geometry maps](geometry-copyback.log) did not clear the timing
  gate and was removed. [Skipping paint bookkeeping](geometry-paint-history.log)
  on top of the style change saved 8.430 ms on flush and 9.457 ms on reads,
  exceeding the larger spreads of 2.592 and 4.108 ms.
- [Flat text groups](geometry-text-groups.log) did not separate and were
  removed. [Before narrowing repeated style writes](geometry-before-inline.log)
  flush passed but read time missed the threshold.
- [Ignoring repeated writes entirely](geometry-identical-write-rejected.log)
  changed six transformed x coordinates and was rejected. Retaining the
  pending style check [reduced restyle snapshots](geometry-scoped.log)
  deterministically. This stage's read time alone was within the spread.
  The combined clean build passed both timing thresholds above.
- [Retaining paths when node IDs and child indices matched](geometry-paths.log)
  saved 1.791 ms on flushes and 2.309 ms on reads against the final candidate.
  The larger spreads were 3.741 and 7.675 ms. This change stayed in an
  experimental source copy.

## Correctness checks

The regression tests in `geometry_flush_cache.rs` cover a child hidden by a
parent dirty root, preserving text damage across two synchronous reads,
a repeated inline write with a pending child change, and the complete geometry
fixture. The release build used the repository's optimization profile and
the locked dependency graph. The [binary hashes](binaries.sha256) identify
the exact fixture and live executables.

- [Conformance](conformance.log) matched Chromium in 155/155 cases.
- [Testsite](testsite.log) passed 164/164 in Veyra and Chromium.
- [Testsite performance](testsite-perf.log) had zero box, table, metric,
  text, image, content and exact differences on all three row checks. The
  bottom screenshot had zero differing bytes. Paint and scroll differences
  were zero. The single recorded error was the intentional `boom-test`.
- A [workspace run overlapping the release build](tests-build-overlap.log)
  observed the page's first SharedWorker echo before the second connection.
  The [isolated worker test](worker-isolated.log) passed. A concurrent
  [offline sample](offline-watch-during-build.log) completed 14 subtree
  updates and laid 27,608 boxes. The fixture schedules 15 updates.
  Both original outcomes are retained. The follow-up runs were scheduled
  separately from compilation.
- [Workspace pass 1](tests-1.log) and [pass 2](tests-2.log) each passed
  940 tests, with zero failures and one pre-existing ignored internet test.
  Both used `RUST_TEST_THREADS=2`. [Scroll repaint](scroll-repaint.log)
  passed 9/9.
- [Offline validation](offline-checks.log) ran both fixtures nine times
  per side with `WAIT=8000` and `FRAMES=20`. All 36 samples completed one
  full and 15 subtree layouts. Every watch sample laid 27,611 boxes and
  every flex sample laid 24,039. Paint differences and errors were zero.
- [Three independent watch-page paint checks](paint.json) all settled
  with metadata and four recommendations. All had zero errors and zero
  paint differences.

## Live watch page

The live fixture used `perf_page` on
`https://www.youtube.com/watch?v=dQw4w9WgXcQ` with
`--width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`.
Each pair launched r155 first and r156 second in fresh processes. A valid
run required exit zero, settled status, metadata, four recommendations,
zero errors and zero paint differences. [Samples](live.jsonl) include
attempt numbers. The [summary](live-summary.txt) gives all paired deltas
and medians in milliseconds or counts. Deltas are candidate minus base.

Twenty runs qualified. The first attempt at base pair 10 loaded three
recommendations and was excluded. Its replacement passed. Wall median
was 45,936.65 ms (spread 17,143.40) on r155 and 44,672.65 ms (spread
22,860.50) on r156. The 1,264.00 ms difference was smaller than the
larger spread. Median paired change was −1,918.60 ms. The live flush layout
median increased from 5,700.25 to 7,269.70 ms, also within the larger
spread of 6,610.00 ms. No live speedup is established. Alpha.5 stays on hold.

| Pair | Base wall ms | Branch wall ms | Difference ms |
| ---: | ---: | ---: | ---: |
| 1 | 56,041.9 | 59,334.8 | +3,292.9 |
| 2 | 48,014.8 | 44,391.4 | -3,623.4 |
| 3 | 44,710.2 | 36,474.3 | -8,235.9 |
| 4 | 40,960.9 | 38,626.7 | -2,334.2 |
| 5 | 48,108.2 | 37,715.0 | -10,393.2 |
| 6 | 41,741.8 | 47,699.1 | +5,957.3 |
| 7 | 43,154.6 | 49,219.9 | +6,065.3 |
| 8 | 47,163.1 | 44,953.9 | -2,209.2 |
| 9 | 38,898.5 | 42,237.6 | +3,339.1 |
| 10 | 51,668.9 | 50,040.9 | -1,628.0 |

## Disk

The initial disk check displayed 26G free. The build used the existing
home toolchain and a per-run home under the checkout for Cargo targets,
temporary files and source archives. Free space rose from 19.47 GiB to
25.08 GiB after cleanup. The untracked alpha.4 APK passed its original
SHA-256 check.
