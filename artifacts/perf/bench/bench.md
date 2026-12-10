# Veyra performance benchmark

Generated 2026-12-10T16:34:23.158Z from build `986cd40-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| dom-large | 690.2 | 398.7 | 5 | 205 | 39 | 13.2 | 0 | 4.1 | 142.2 |
| text-heavy | 424.9 | 231.2 | 2 | 23 | 74 | 6.5 | 0 | 3.5 | 126.8 |
| paint-heavy | 809.7 | 231.2 | 1 | 35 | 24 | 45.9 | 0 | 18.3 | 117.2 |
| table-large | 339.8 | 211.3 | 2 | 45 | 37 | 5.3 | 0 | 2.3 | 121 |
| script-mutate | 223.1 | 161.7 | 0 | 11 | 4 | 1.6 | 8 | 0.4 | 106.6 |
| testsite | 3167.5 | 149.1 | 0 | 386 | 926 | 14.2 | 1 | 18.2 | 136.6 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| dom-large | 375.6 | 172 | 1 | 49 | 0 | 128 | 0 |
| text-heavy | 223.7 | 150 | 1 | 49 | 0 | 124 | 0 |
| paint-heavy | 184.6 | 500 | 1 | 49 | 0 | 122 | 0 |
| table-large | 204 | 98 | 1 | 49 | 0 | 118 | 0 |
| script-mutate | 159 | 18 | 1 | 49 | 0 | 141 | 0 |
| testsite | 130.6 | 772 | 221 | 49 | 0 | 123 | 486 |

## Change against the baseline

Baseline build `684d10c-dirty` from 2026-12-09T13:51:45.202Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| dom-large | cpu_cost_ms | 1475.8 | 690.2 | -785.6 (-53.2%) | 0 |
| dom-large | nav_to_first_paint_ms | 475.9 | 398.7 | ~-77.2 (-16.2%) | 225.7 |
| dom-large | parse_ms | 6 | 5 | ~-1 (-16.7%) | 1 |
| dom-large | style_ms | 258 | 205 | ~-53 (-20.5%) | 139 |
| dom-large | layout_ms | 48 | 39 | -9 (-18.7%) | 8 |
| dom-large | first_paint_ms | 7 | 13.2 | ~+6.2 (+88.6%) | 9 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 5.9 | 4.1 | ~-1.8 (-30.5%) | 10 |
| dom-large | peak_rss_mb | 142 | 142.2 | ~+0.2 (+0.1%) | 0.2 |
| text-heavy | cpu_cost_ms | 816 | 424.9 | -391.1 (-47.9%) | 0 |
| text-heavy | nav_to_first_paint_ms | 270.1 | 231.2 | ~-38.9 (-14.4%) | 54.5 |
| text-heavy | parse_ms | 2 | 2 | ~0 (0%) | 1 |
| text-heavy | style_ms | 28 | 23 | ~-5 (-17.9%) | 12 |
| text-heavy | layout_ms | 76 | 74 | ~-2 (-2.6%) | 17 |
| text-heavy | first_paint_ms | 7.3 | 6.5 | ~-0.8 (-11%) | 1 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 4.8 | 3.5 | -1.3 (-27.1%) | 0.8 |
| text-heavy | peak_rss_mb | 123.4 | 126.8 | +3.4 (+2.8%) | 0.1 |
| paint-heavy | cpu_cost_ms | 1405.1 | 809.7 | -595.4 (-42.4%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 288.8 | 231.2 | ~-57.6 (-19.9%) | 74.1 |
| paint-heavy | parse_ms | 2 | 1 | ~-1 (-50%) | 3 |
| paint-heavy | style_ms | 33 | 35 | ~+2 (+6.1%) | 9 |
| paint-heavy | layout_ms | 23 | 24 | ~+1 (+4.3%) | 14 |
| paint-heavy | first_paint_ms | 108.5 | 45.9 | -62.6 (-57.7%) | 52 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 19.1 | 18.3 | ~-0.8 (-4.2%) | 1.1 |
| paint-heavy | peak_rss_mb | 113.9 | 117.2 | +3.3 (+2.9%) | 0.1 |
| table-large | cpu_cost_ms | 705.7 | 339.8 | -365.9 (-51.8%) | 0 |
| table-large | nav_to_first_paint_ms | 246.1 | 211.3 | ~-34.8 (-14.1%) | 98.7 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 0 |
| table-large | style_ms | 51 | 45 | ~-6 (-11.8%) | 31 |
| table-large | layout_ms | 44 | 37 | ~-7 (-15.9%) | 46 |
| table-large | first_paint_ms | 5.1 | 5.3 | ~+0.2 (+3.9%) | 0.4 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 4.5 | 2.3 | -2.2 (-48.9%) | 0.5 |
| table-large | peak_rss_mb | 118 | 121 | +3 (+2.5%) | 0.4 |
| script-mutate | cpu_cost_ms | 307 | 223.1 | -83.9 (-27.3%) | 0 |
| script-mutate | nav_to_first_paint_ms | 167.1 | 161.7 | ~-5.4 (-3.2%) | 55 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 13 | 11 | -2 (-15.4%) | 1 |
| script-mutate | layout_ms | 5 | 4 | ~-1 (-20%) | 1 |
| script-mutate | first_paint_ms | 1.8 | 1.6 | ~-0.2 (-11.1%) | 0.9 |
| script-mutate | script_ms | 9 | 8 | ~-1 (-11.1%) | 1 |
| script-mutate | frame_p95_ms | 0.5 | 0.4 | ~-0.1 (-20%) | 0.5 |
| script-mutate | peak_rss_mb | 106.2 | 106.6 | +0.4 (+0.4%) | 0.2 |
| testsite | cpu_cost_ms | 3640.7 | 3167.5 | -473.2 (-13%) | 0 |
| testsite | nav_to_first_paint_ms | 180 | 149.1 | ~-30.9 (-17.2%) | 62.9 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 543 | 386 | -157 (-28.9%) | 66 |
| testsite | layout_ms | 1023 | 926 | -97 (-9.5%) | 42 |
| testsite | first_paint_ms | 16.5 | 14.2 | ~-2.3 (-13.9%) | 16.9 |
| testsite | script_ms | 2 | 1 | ~-1 (-50%) | 3 |
| testsite | frame_p95_ms | 22.4 | 18.2 | ~-4.2 (-18.7%) | 15.4 |
| testsite | peak_rss_mb | 133 | 136.6 | +3.6 (+2.7%) | 0.6 |

## Totals over the corpus

nav_to_first_paint_ms **1383.2** · parse_ms **10** · style_ms **705** · layout_ms **1104** · first_paint_ms **86.7** · script_ms **9**
