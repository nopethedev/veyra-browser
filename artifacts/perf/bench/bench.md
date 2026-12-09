# Veyra performance benchmark

Generated 2026-12-09T15:53:47.774Z from build `6f1294e-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| dom-large | 512.5 | 349.9 | 5 | 177 | 41 | 7 | 0 | 3.4 | 142 |
| paint-heavy | 637.3 | 217.2 | 1 | 30 | 22 | 43.9 | 0 | 9 | 114 |
| text-heavy | 349.3 | 209.2 | 2 | 20 | 66 | 5.7 | 0 | 2.8 | 123.4 |
| table-large | 300.1 | 194.8 | 2 | 43 | 34 | 4.8 | 0 | 1.9 | 118 |
| testsite | 2674 | 141.9 | 0 | 293 | 711 | 14.1 | 1 | 15.8 | 130.4 |
| script-mutate | 177.1 | 138.6 | 0 | 11 | 4 | 1.7 | 7 | 0.4 | 106.3 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| dom-large | 339.2 | 140.9 | 1 | 49 | 0 | 118 | 0 |
| paint-heavy | 172.5 | 399 | 1 | 49 | 0 | 117 | 0 |
| text-heavy | 201.2 | 119 | 1 | 49 | 0 | 113 | 0 |
| table-large | 188.9 | 83 | 1 | 49 | 0 | 111 | 0 |
| testsite | 124.8 | 692 | 225 | 49 | 0 | 117 | 411 |
| script-mutate | 136 | 17 | 1 | 49 | 0 | 120 | 0 |

## Change against the baseline

Baseline build `684d10c-dirty` from 2026-12-09T13:51:45.202Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| dom-large | cpu_cost_ms | 1475.8 | 512.5 | -963.3 (-65.3%) | 0 |
| dom-large | nav_to_first_paint_ms | 475.9 | 349.9 | -126 (-26.5%) | 13.7 |
| dom-large | parse_ms | 6 | 5 | -1 (-16.7%) | 0 |
| dom-large | style_ms | 258 | 177 | -81 (-31.4%) | 17 |
| dom-large | layout_ms | 48 | 41 | -7 (-14.6%) | 4 |
| dom-large | first_paint_ms | 7 | 7 | ~0 (0%) | 4.5 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 5.9 | 3.4 | -2.5 (-42.4%) | 2.5 |
| dom-large | peak_rss_mb | 142 | 142 | ~0 (0%) | 0.2 |
| paint-heavy | cpu_cost_ms | 1405.1 | 637.3 | -767.8 (-54.6%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 288.8 | 217.2 | -71.6 (-24.8%) | 62.6 |
| paint-heavy | parse_ms | 2 | 1 | ~-1 (-50%) | 3 |
| paint-heavy | style_ms | 33 | 30 | ~-3 (-9.1%) | 9 |
| paint-heavy | layout_ms | 23 | 22 | ~-1 (-4.3%) | 14 |
| paint-heavy | first_paint_ms | 108.5 | 43.9 | -64.6 (-59.5%) | 11.1 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 19.1 | 9 | -10.1 (-52.9%) | 4 |
| paint-heavy | peak_rss_mb | 113.9 | 114 | ~+0.1 (+0.1%) | 0.1 |
| text-heavy | cpu_cost_ms | 816 | 349.3 | -466.7 (-57.2%) | 0 |
| text-heavy | nav_to_first_paint_ms | 270.1 | 209.2 | -60.9 (-22.5%) | 12 |
| text-heavy | parse_ms | 2 | 2 | ~0 (0%) | 0 |
| text-heavy | style_ms | 28 | 20 | -8 (-28.6%) | 2 |
| text-heavy | layout_ms | 76 | 66 | -10 (-13.2%) | 9 |
| text-heavy | first_paint_ms | 7.3 | 5.7 | -1.6 (-21.9%) | 1 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 4.8 | 2.8 | -2 (-41.7%) | 0.2 |
| text-heavy | peak_rss_mb | 123.4 | 123.4 | ~0 (0%) | 0.1 |
| table-large | cpu_cost_ms | 705.7 | 300.1 | -405.6 (-57.5%) | 0 |
| table-large | nav_to_first_paint_ms | 246.1 | 194.8 | -51.3 (-20.8%) | 27.3 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 0 |
| table-large | style_ms | 51 | 43 | -8 (-15.7%) | 4 |
| table-large | layout_ms | 44 | 34 | -10 (-22.7%) | 3 |
| table-large | first_paint_ms | 5.1 | 4.8 | ~-0.3 (-5.9%) | 2.9 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 4.5 | 1.9 | -2.6 (-57.8%) | 1.5 |
| table-large | peak_rss_mb | 118 | 118 | ~0 (0%) | 0.6 |
| testsite | cpu_cost_ms | 3640.7 | 2674 | -966.7 (-26.6%) | 0 |
| testsite | nav_to_first_paint_ms | 180 | 141.9 | -38.1 (-21.2%) | 13.2 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 543 | 293 | -250 (-46%) | 52 |
| testsite | layout_ms | 1023 | 711 | -312 (-30.5%) | 24 |
| testsite | first_paint_ms | 16.5 | 14.1 | ~-2.4 (-14.5%) | 13.8 |
| testsite | script_ms | 2 | 1 | ~-1 (-50%) | 3 |
| testsite | frame_p95_ms | 22.4 | 15.8 | ~-6.6 (-29.5%) | 7.9 |
| testsite | peak_rss_mb | 133 | 130.4 | -2.6 (-2%) | 0.4 |
| script-mutate | cpu_cost_ms | 307 | 177.1 | -129.9 (-42.3%) | 0 |
| script-mutate | nav_to_first_paint_ms | 167.1 | 138.6 | -28.5 (-17.1%) | 16.6 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 13 | 11 | -2 (-15.4%) | 1 |
| script-mutate | layout_ms | 5 | 4 | ~-1 (-20%) | 1 |
| script-mutate | first_paint_ms | 1.8 | 1.7 | ~-0.1 (-5.6%) | 0.2 |
| script-mutate | script_ms | 9 | 7 | -2 (-22.2%) | 1 |
| script-mutate | frame_p95_ms | 0.5 | 0.4 | ~-0.1 (-20%) | 0.1 |
| script-mutate | peak_rss_mb | 106.2 | 106.3 | ~+0.1 (+0.1%) | 0.2 |

## Totals over the corpus

nav_to_first_paint_ms **1251.6** · parse_ms **10** · style_ms **574** · layout_ms **878** · first_paint_ms **77.2** · script_ms **8**
