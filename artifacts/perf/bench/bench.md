# Veyra performance benchmark

Generated 2026-12-10T15:32:51.857Z from build `44ef96d-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| dom-large | 644.6 | 392 | 5 | 194 | 46 | 7.4 | 0 | 5.5 | 142.4 |
| paint-heavy | 850.8 | 285.8 | 2 | 33 | 25 | 53.2 | 0 | 14.5 | 117.2 |
| table-large | 420 | 218.4 | 2 | 45 | 36 | 5.8 | 0 | 4.6 | 121.1 |
| text-heavy | 383.6 | 212.7 | 2 | 21 | 68 | 6.4 | 0 | 3.6 | 126.7 |
| testsite | 3647.3 | 186.4 | 0 | 467 | 1063 | 15.9 | 2 | 25.6 | 134.1 |
| script-mutate | 225.7 | 148.4 | 0 | 12 | 5 | 1.9 | 8 | 0.7 | 106.5 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| dom-large | 381.8 | 180 | 1 | 49 | 0 | 139 | 0 |
| paint-heavy | 219.8 | 504 | 1 | 49 | 0 | 158 | 0 |
| table-large | 211.7 | 147 | 1 | 49 | 0 | 127 | 0 |
| text-heavy | 204.2 | 142 | 1 | 49 | 0 | 113 | 0 |
| testsite | 164.6 | 977 | 220 | 49 | 0 | 158 | 641 |
| script-mutate | 146.4 | 22 | 1 | 49 | 0 | 128 | 0 |

## Change against the baseline

Baseline build `684d10c-dirty` from 2026-12-09T13:51:45.202Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| dom-large | cpu_cost_ms | 1475.8 | 644.6 | -831.2 (-56.3%) | 0 |
| dom-large | nav_to_first_paint_ms | 475.9 | 392 | ~-83.9 (-17.6%) | 146.8 |
| dom-large | parse_ms | 6 | 5 | ~-1 (-16.7%) | 3 |
| dom-large | style_ms | 258 | 194 | ~-64 (-24.8%) | 84 |
| dom-large | layout_ms | 48 | 46 | ~-2 (-4.2%) | 15 |
| dom-large | first_paint_ms | 7 | 7.4 | ~+0.4 (+5.7%) | 3.2 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 5.9 | 5.5 | ~-0.4 (-6.8%) | 3.7 |
| dom-large | peak_rss_mb | 142 | 142.4 | +0.4 (+0.3%) | 0.1 |
| paint-heavy | cpu_cost_ms | 1405.1 | 850.8 | -554.3 (-39.4%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 288.8 | 285.8 | ~-3 (-1%) | 62.6 |
| paint-heavy | parse_ms | 2 | 2 | ~0 (0%) | 2 |
| paint-heavy | style_ms | 33 | 33 | ~0 (0%) | 16 |
| paint-heavy | layout_ms | 23 | 25 | ~+2 (+8.7%) | 14 |
| paint-heavy | first_paint_ms | 108.5 | 53.2 | -55.3 (-51%) | 11 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 19.1 | 14.5 | -4.6 (-24.1%) | 2.6 |
| paint-heavy | peak_rss_mb | 113.9 | 117.2 | +3.3 (+2.9%) | 0.2 |
| table-large | cpu_cost_ms | 705.7 | 420 | -285.7 (-40.5%) | 0 |
| table-large | nav_to_first_paint_ms | 246.1 | 218.4 | ~-27.7 (-11.3%) | 53.5 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 2 |
| table-large | style_ms | 51 | 45 | ~-6 (-11.8%) | 21 |
| table-large | layout_ms | 44 | 36 | ~-8 (-18.2%) | 10 |
| table-large | first_paint_ms | 5.1 | 5.8 | ~+0.7 (+13.7%) | 6.4 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 4.5 | 4.6 | ~+0.1 (+2.2%) | 3.7 |
| table-large | peak_rss_mb | 118 | 121.1 | +3.1 (+2.6%) | 0.3 |
| text-heavy | cpu_cost_ms | 816 | 383.6 | -432.4 (-53%) | 0 |
| text-heavy | nav_to_first_paint_ms | 270.1 | 212.7 | ~-57.4 (-21.3%) | 77.8 |
| text-heavy | parse_ms | 2 | 2 | ~0 (0%) | 1 |
| text-heavy | style_ms | 28 | 21 | ~-7 (-25%) | 13 |
| text-heavy | layout_ms | 76 | 68 | ~-8 (-10.5%) | 21 |
| text-heavy | first_paint_ms | 7.3 | 6.4 | ~-0.9 (-12.3%) | 1 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 4.8 | 3.6 | ~-1.2 (-25%) | 1.4 |
| text-heavy | peak_rss_mb | 123.4 | 126.7 | +3.3 (+2.7%) | 0.2 |
| testsite | cpu_cost_ms | 3640.7 | 3647.3 | +6.6 (+0.2%) | 0 |
| testsite | nav_to_first_paint_ms | 180 | 186.4 | ~+6.4 (+3.6%) | 49.1 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 543 | 467 | -76 (-14%) | 58 |
| testsite | layout_ms | 1023 | 1063 | ~+40 (+3.9%) | 155 |
| testsite | first_paint_ms | 16.5 | 15.9 | ~-0.6 (-3.6%) | 5.3 |
| testsite | script_ms | 2 | 2 | ~0 (0%) | 3 |
| testsite | frame_p95_ms | 22.4 | 25.6 | ~+3.2 (+14.3%) | 11 |
| testsite | peak_rss_mb | 133 | 134.1 | ~+1.1 (+0.8%) | 2.9 |
| script-mutate | cpu_cost_ms | 307 | 225.7 | -81.3 (-26.5%) | 0 |
| script-mutate | nav_to_first_paint_ms | 167.1 | 148.4 | ~-18.7 (-11.2%) | 21.1 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 13 | 12 | ~-1 (-7.7%) | 1 |
| script-mutate | layout_ms | 5 | 5 | ~0 (0%) | 1 |
| script-mutate | first_paint_ms | 1.8 | 1.9 | ~+0.1 (+5.6%) | 0.3 |
| script-mutate | script_ms | 9 | 8 | ~-1 (-11.1%) | 2 |
| script-mutate | frame_p95_ms | 0.5 | 0.7 | ~+0.2 (+40%) | 2 |
| script-mutate | peak_rss_mb | 106.2 | 106.5 | ~+0.3 (+0.3%) | 0.3 |

## Totals over the corpus

nav_to_first_paint_ms **1443.7** · parse_ms **11** · style_ms **772** · layout_ms **1243** · first_paint_ms **90.6** · script_ms **10**
