# Veyra performance benchmark

Generated 2026-12-14T20:41:09.874Z from build `f38d4a2-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| dom-large | 435.1 | 302.3 | 6 | 79 | 52 | 5.5 | 0 | 3.2 | 123.3 |
| testsite | 3396.3 | 299.2 | 0 | 264 | 978 | 142.3 | 2 | 23.8 | 174.8 |
| text-heavy | 477 | 284.4 | 3 | 21 | 91 | 7.3 | 0 | 4.3 | 124.2 |
| paint-heavy | 524.2 | 215.1 | 2 | 15 | 29 | 24.1 | 0 | 8.4 | 114.5 |
| table-large | 341.7 | 209.9 | 2 | 9 | 49 | 4.8 | 0 | 2 | 111.8 |
| script-mutate | 258.9 | 181.8 | 0 | 12 | 5 | 1.6 | 11 | 0.8 | 106.8 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| dom-large | 295 | 105 | 1 | 49 | 0 | 152 | 0 |
| testsite | 150.3 | 826 | 223 | 49 | 0 | 141 | 839 |
| text-heavy | 274.8 | 172 | 1 | 49 | 0 | 151 | 0 |
| paint-heavy | 177.5 | 262 | 1 | 49 | 0 | 132 | 0 |
| table-large | 202.4 | 75 | 1 | 49 | 0 | 142 | 0 |
| script-mutate | 179.3 | 28 | 1 | 49 | 0 | 159 | 0 |

## Change against the baseline

Baseline build `684d10c-dirty` from 2026-12-09T13:51:45.202Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| dom-large | cpu_cost_ms | 1475.8 | 435.1 | -1040.7 (-70.5%) | 0 |
| dom-large | nav_to_first_paint_ms | 475.9 | 302.3 | -173.6 (-36.5%) | 13.7 |
| dom-large | parse_ms | 6 | 6 | ~0 (0%) | 1 |
| dom-large | style_ms | 258 | 79 | -179 (-69.4%) | 17 |
| dom-large | layout_ms | 48 | 52 | ~+4 (+8.3%) | 4 |
| dom-large | first_paint_ms | 7 | 5.5 | ~-1.5 (-21.4%) | 2.9 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 5.9 | 3.2 | -2.7 (-45.8%) | 1 |
| dom-large | peak_rss_mb | 142 | 123.3 | -18.7 (-13.2%) | 0.3 |
| testsite | cpu_cost_ms | 3640.7 | 3396.3 | -244.4 (-6.7%) | 0 |
| testsite | nav_to_first_paint_ms | 180 | 299.2 | +119.2 (+66.2%) | 77.5 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 543 | 264 | -279 (-51.4%) | 52 |
| testsite | layout_ms | 1023 | 978 | -45 (-4.4%) | 24 |
| testsite | first_paint_ms | 16.5 | 142.3 | +125.8 (+762.4%) | 42.8 |
| testsite | script_ms | 2 | 2 | ~0 (0%) | 6 |
| testsite | frame_p95_ms | 22.4 | 23.8 | ~+1.4 (+6.3%) | 7.9 |
| testsite | peak_rss_mb | 133 | 174.8 | +41.8 (+31.4%) | 0.4 |
| text-heavy | cpu_cost_ms | 816 | 477 | -339 (-41.5%) | 0 |
| text-heavy | nav_to_first_paint_ms | 270.1 | 284.4 | +14.3 (+5.3%) | 12 |
| text-heavy | parse_ms | 2 | 3 | ~+1 (+50%) | 3 |
| text-heavy | style_ms | 28 | 21 | ~-7 (-25%) | 9 |
| text-heavy | layout_ms | 76 | 91 | +15 (+19.7%) | 9 |
| text-heavy | first_paint_ms | 7.3 | 7.3 | ~0 (0%) | 1 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 4.8 | 4.3 | ~-0.5 (-10.4%) | 2.7 |
| text-heavy | peak_rss_mb | 123.4 | 124.2 | +0.8 (+0.6%) | 0.1 |
| paint-heavy | cpu_cost_ms | 1405.1 | 524.2 | -880.9 (-62.7%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 288.8 | 215.1 | -73.7 (-25.5%) | 62.6 |
| paint-heavy | parse_ms | 2 | 2 | ~0 (0%) | 1 |
| paint-heavy | style_ms | 33 | 15 | -18 (-54.5%) | 9 |
| paint-heavy | layout_ms | 23 | 29 | ~+6 (+26.1%) | 14 |
| paint-heavy | first_paint_ms | 108.5 | 24.1 | -84.4 (-77.8%) | 9.5 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 19.1 | 8.4 | -10.7 (-56%) | 1.2 |
| paint-heavy | peak_rss_mb | 113.9 | 114.5 | +0.6 (+0.5%) | 0.1 |
| table-large | cpu_cost_ms | 705.7 | 341.7 | -364 (-51.6%) | 0 |
| table-large | nav_to_first_paint_ms | 246.1 | 209.9 | ~-36.2 (-14.7%) | 49.9 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 0 |
| table-large | style_ms | 51 | 9 | -42 (-82.4%) | 4 |
| table-large | layout_ms | 44 | 49 | ~+5 (+11.4%) | 15 |
| table-large | first_paint_ms | 5.1 | 4.8 | ~-0.3 (-5.9%) | 2.4 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 4.5 | 2 | -2.5 (-55.6%) | 2.3 |
| table-large | peak_rss_mb | 118 | 111.8 | -6.2 (-5.3%) | 0.3 |
| script-mutate | cpu_cost_ms | 307 | 258.9 | -48.1 (-15.7%) | 0 |
| script-mutate | nav_to_first_paint_ms | 167.1 | 181.8 | ~+14.7 (+8.8%) | 55.8 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 13 | 12 | ~-1 (-7.7%) | 16 |
| script-mutate | layout_ms | 5 | 5 | ~0 (0%) | 13 |
| script-mutate | first_paint_ms | 1.8 | 1.6 | ~-0.2 (-11.1%) | 0.4 |
| script-mutate | script_ms | 9 | 11 | +2 (+22.2%) | 1 |
| script-mutate | frame_p95_ms | 0.5 | 0.8 | ~+0.3 (+60%) | 1.8 |
| script-mutate | peak_rss_mb | 106.2 | 106.8 | +0.6 (+0.6%) | 0.2 |

## Totals over the corpus

nav_to_first_paint_ms **1492.7** · parse_ms **13** · style_ms **400** · layout_ms **1204** · first_paint_ms **185.6** · script_ms **13**
