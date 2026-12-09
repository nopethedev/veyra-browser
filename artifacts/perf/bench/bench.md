# Veyra performance benchmark

Generated 2026-12-09T14:32:39.474Z from build `684d10c-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| dom-large | 495 | 350.9 | 5 | 175 | 39 | 6 | 0 | 3.4 | 142 |
| paint-heavy | 1009.3 | 260 | 1 | 29 | 22 | 84.3 | 0 | 16.7 | 113.8 |
| text-heavy | 354.4 | 218.2 | 2 | 21 | 70 | 5.6 | 0 | 2.9 | 123.4 |
| table-large | 304.4 | 204.2 | 2 | 45 | 33 | 4.6 | 0 | 2.1 | 117.8 |
| testsite | 2795.4 | 153.8 | 0 | 320 | 753 | 13.9 | 2 | 16.2 | 133.3 |
| script-mutate | 180.6 | 143.2 | 0 | 11 | 4 | 1.7 | 8 | 0.3 | 106.1 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| dom-large | 344.2 | 127 | 1 | 49 | 0 | 125 | 0 |
| paint-heavy | 171.4 | 733 | 1 | 49 | 0 | 116 | 0 |
| text-heavy | 210.5 | 121 | 1 | 49 | 0 | 116 | 0 |
| table-large | 199 | 81 | 1 | 49 | 0 | 119 | 0 |
| testsite | 136.7 | 721 | 225 | 49 | 0 | 129 | 425 |
| script-mutate | 140.1 | 16 | 1 | 49 | 0 | 124 | 0 |

## Change against the baseline

Baseline build `684d10c-dirty` from 2026-12-09T13:51:45.202Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| dom-large | cpu_cost_ms | 1475.8 | 495 | -980.8 (-66.5%) | 0 |
| dom-large | nav_to_first_paint_ms | 475.9 | 350.9 | -125 (-26.3%) | 13.7 |
| dom-large | parse_ms | 6 | 5 | ~-1 (-16.7%) | 1 |
| dom-large | style_ms | 258 | 175 | -83 (-32.2%) | 17 |
| dom-large | layout_ms | 48 | 39 | -9 (-18.7%) | 4 |
| dom-large | first_paint_ms | 7 | 6 | ~-1 (-14.3%) | 2.9 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 5.9 | 3.4 | -2.5 (-42.4%) | 1 |
| dom-large | peak_rss_mb | 142 | 142 | ~0 (0%) | 0.1 |
| paint-heavy | cpu_cost_ms | 1405.1 | 1009.3 | -395.8 (-28.2%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 288.8 | 260 | ~-28.8 (-10%) | 86.2 |
| paint-heavy | parse_ms | 2 | 1 | ~-1 (-50%) | 1 |
| paint-heavy | style_ms | 33 | 29 | ~-4 (-12.1%) | 10 |
| paint-heavy | layout_ms | 23 | 22 | ~-1 (-4.3%) | 14 |
| paint-heavy | first_paint_ms | 108.5 | 84.3 | ~-24.2 (-22.3%) | 48.3 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 19.1 | 16.7 | ~-2.4 (-12.6%) | 9.7 |
| paint-heavy | peak_rss_mb | 113.9 | 113.8 | ~-0.1 (-0.1%) | 0.2 |
| text-heavy | cpu_cost_ms | 816 | 354.4 | -461.6 (-56.6%) | 0 |
| text-heavy | nav_to_first_paint_ms | 270.1 | 218.2 | -51.9 (-19.2%) | 24.8 |
| text-heavy | parse_ms | 2 | 2 | ~0 (0%) | 0 |
| text-heavy | style_ms | 28 | 21 | -7 (-25%) | 4 |
| text-heavy | layout_ms | 76 | 70 | ~-6 (-7.9%) | 15 |
| text-heavy | first_paint_ms | 7.3 | 5.6 | -1.7 (-23.3%) | 1.1 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 4.8 | 2.9 | -1.9 (-39.6%) | 1.3 |
| text-heavy | peak_rss_mb | 123.4 | 123.4 | ~0 (0%) | 0.2 |
| table-large | cpu_cost_ms | 705.7 | 304.4 | -401.3 (-56.9%) | 0 |
| table-large | nav_to_first_paint_ms | 246.1 | 204.2 | -41.9 (-17%) | 13.5 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 0 |
| table-large | style_ms | 51 | 45 | ~-6 (-11.8%) | 7 |
| table-large | layout_ms | 44 | 33 | -11 (-25%) | 4 |
| table-large | first_paint_ms | 5.1 | 4.6 | -0.5 (-9.8%) | 0.4 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 4.5 | 2.1 | -2.4 (-53.3%) | 0.1 |
| table-large | peak_rss_mb | 118 | 117.8 | ~-0.2 (-0.2%) | 0.4 |
| testsite | cpu_cost_ms | 3640.7 | 2795.4 | -845.3 (-23.2%) | 0 |
| testsite | nav_to_first_paint_ms | 180 | 153.8 | -26.2 (-14.6%) | 10.5 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 543 | 320 | -223 (-41.1%) | 52 |
| testsite | layout_ms | 1023 | 753 | -270 (-26.4%) | 51 |
| testsite | first_paint_ms | 16.5 | 13.9 | -2.6 (-15.8%) | 1.2 |
| testsite | script_ms | 2 | 2 | ~0 (0%) | 3 |
| testsite | frame_p95_ms | 22.4 | 16.2 | ~-6.2 (-27.7%) | 7.9 |
| testsite | peak_rss_mb | 133 | 133.3 | ~+0.3 (+0.2%) | 0.4 |
| script-mutate | cpu_cost_ms | 307 | 180.6 | -126.4 (-41.2%) | 0 |
| script-mutate | nav_to_first_paint_ms | 167.1 | 143.2 | ~-23.9 (-14.3%) | 55.9 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 13 | 11 | ~-2 (-15.4%) | 2 |
| script-mutate | layout_ms | 5 | 4 | ~-1 (-20%) | 1 |
| script-mutate | first_paint_ms | 1.8 | 1.7 | ~-0.1 (-5.6%) | 0.5 |
| script-mutate | script_ms | 9 | 8 | ~-1 (-11.1%) | 1 |
| script-mutate | frame_p95_ms | 0.5 | 0.3 | -0.2 (-40%) | 0.1 |
| script-mutate | peak_rss_mb | 106.2 | 106.1 | ~-0.1 (-0.1%) | 0.3 |

## Totals over the corpus

nav_to_first_paint_ms **1330.3** · parse_ms **10** · style_ms **601** · layout_ms **921** · first_paint_ms **116.1** · script_ms **10**
