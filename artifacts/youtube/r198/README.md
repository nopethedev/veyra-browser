# r198 layout: end-to-end measurement round (offline bench + live attempt)

Tree unchanged (`e462ab01` code). Not pushed/merged; main `15aca54`.

## Offline bench, 9 runs per fixture, perf_page r182 binary (same tree code)

`offline-watch_like_bench.log`, `offline-geometry_reads_bench.log`; load1
0.24-0.99; all runs paint_check_diff 0, errors 0.

| fixture | metric | min | median | max (spread) |
|---|---|---:|---:|---:|
| watch_like_bench | wall_ms | 3888 | 5623.8 | 6846.4 (2958.4) |
| watch_like_bench | layout_ms (total) | 1766 | 2691 | 3347 (1581) |
| watch_like_bench | flush_layout_ms | 1606.9 | 2300.5 | 2664.2 (1057.3) |
| watch_like_bench | paint_ms | 211 | 319 | 357 (146) |
| geometry_reads_bench | wall_ms | 343.2 | 531.8 | 797.4 (454.2) |
| geometry_reads_bench | layout_ms | 2 | 3 | 5 (3) |
| geometry_reads_bench | paint_ms | 2 | 2 | 5 (3) |

watch_like_bench (3946 elements, 1 full layout + 15 subtree layouts, 27611
boxes laid): layout is about 48% of wall (median 2691 of 5624 ms), paint
about 6% (319 ms). The rest (about 46%) is outside layout/paint: DOM/style
prep before layout, the settle loop, workers/timers and decode in the
harness.

geometry_reads_bench (413 elements): full layout is 3 ms of 532 ms wall
(0.6%); wall is dominated by other work/timers, not layout.

## Live watch page and heavy page

Not obtained: the live perf_page loop (5 runs each for the YouTube watch page
and the Wikipedia Web_browser page) did not finish inside the 290 s command
limit and wrote no valid row before timeout. No live wall, first-paint or
byte numbers are claimed. `live.jsonl` is empty.

## Where the time goes and next target

On the heavy watch-like page layout is near half the active wall time, not
20% or less, so layout still matters there; but the largest single share
outside it is the remaining ~46% (DOM/style prep and the settle loop), plus
paint at ~6%. Live watch page not measured yet; run it in a background job
with per-run timeout next. No code change this round.
