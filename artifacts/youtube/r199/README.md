# r199 layout: watch_like_bench non-layout wall split (existing engine timers)

Tree unchanged (`e462ab01`). 5 offline runs, perf_page, wait 8000, load1
0.65-0.72, all runs paint_check_diff 0, errors 0, 3946 elements, 27611 boxes
laid, 1 full + 15 subtree layouts. Files `run1..5.json`.

| part | min ms | median ms | max ms | spread ms | % of wall (med) |
|---|---:|---:|---:|---:|---:|
| wall_ms (load + settle work + first paint + scroll) | 6639.8 | 7017.6 | 8896.6 | 2256.8 | 100% |
| load_wall_ms (parse/DOM + style + script) | 362.1 | 515.9 | 814.6 | 452.5 | 7.4% |
|  - script_ms | 34 | 55 | 101 | 67 | 0.8% |
|  - style_ms (full cascade) | 107 | 120 | 167 | 60 | 1.7% |
|  - dcl_ms | 78 | 123 | 239 | 161 | 1.8% |
| first_paint_ms | 20.7 | 35.7 | 42.4 | 21.7 | 0.5% |
| settle_work_wall_ms | 5494.6 | 5995.4 | 8003.1 | 2508.5 | 85.4% |
| scroll_wall_ms | 231.8 | 424.1 | 588.7 | 356.9 | 6.0% |
| layout_ms (all layouts) | 3044 | 3276 | 4549 | 1505 | 46.7% |
|  - flush_layout_ms (15 scroll/subtree flushes) | 2568 | 3007.4 | 3482.8 | 914.8 | 42.9% |
|  - full layout | — | ~269 | — | — | 3.8% |
| paint_ms | 221 | 414 | 596 | 375 | 5.9% |
| evloop_ms | 2573 | 3010 | 3486 | 913 | 42.9% |
| cpu_settle_ms | 5530 | 6027.8 | 8002.4 | 2472.4 | 85.9% |

So the ~46% "non-layout/paint" is mostly the settle loop itself (85% of
wall), and inside it 15 incremental layout flushes are ~3.0 s (43% of wall,
about half of settle work). DOM/style/script load is only ~0.5 s (7%). Paint
is 0.4 s (6%). Remaining settle work without layout or paint is about 2.6 s
(37%): the frame loop, scroll events and timers that fire those 15 flushes.

Biggest addressable cost: `flush_layout_ms` (3007 ms median, 15 flushes, 45
dirty roots, 27611 boxes). Next-round candidate: in the page geometry flush
(`Page::flush_layout` / `relayout_subtree` caller around page.rs geometry
flush) coalesce or skip scroll-driven incremental flushes when only scroll
position changed, or batch the per-flush dirty roots into one relayout; target
cut >= half of 3.0 s. Expected effect: wall drop of hundreds of ms to ~1.5 s
if flush count drops from 15 to a few. Not implemented this round (no code
change). Gate/full gates not run (none needed, tree unchanged).
