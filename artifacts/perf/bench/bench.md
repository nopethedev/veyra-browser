# Veyra performance benchmark

Generated 2026-12-14T20:48:54.890Z from build `f38d4a2-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| testsite | 2805.4 | 241.1 | 0 | 174 | 779 | 154.6 | 1 | 15.1 | 177.8 |
| dom-large | 299.8 | 193.9 | 6 | 73 | 41 | 5.4 | 0 | 2.5 | 125.6 |
| text-heavy | 320 | 183.5 | 3 | 19 | 88 | 7 | 0 | 3.5 | 126.5 |
| paint-heavy | 368.3 | 144.4 | 2 | 14 | 29 | 25.5 | 0 | 7.2 | 116.9 |
| table-large | 198.7 | 128.5 | 2 | 9 | 43 | 5 | 0 | 1.8 | 114.8 |
| script-mutate | 93.2 | 85 | 0 | 11 | 5 | 1.6 | 9 | 0.4 | 109.2 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| testsite | 43.1 | 708 | 224 | 49 | 0 | 73 | 474 |
| dom-large | 146.5 | 106 | 1 | 49 | 0 | 67 | 0 |
| text-heavy | 139 | 149 | 1 | 49 | 0 | 61 | 0 |
| paint-heavy | 75.9 | 235 | 1 | 49 | 0 | 66 | 0 |
| table-large | 80.8 | 79 | 1 | 49 | 0 | 68 | 0 |
| script-mutate | 50 | 17 | 1 | 49 | 0 | 66 | 0 |

## Change against the baseline

Baseline build `f38d4a2-dirty` from 2026-12-14T20:41:09.874Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| testsite | cpu_cost_ms | 3396.3 | 2805.4 | -590.9 (-17.4%) | 0 |
| testsite | nav_to_first_paint_ms | 299.2 | 241.1 | ~-58.1 (-19.4%) | 77.5 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 264 | 174 | -90 (-34.1%) | 47 |
| testsite | layout_ms | 978 | 779 | -199 (-20.3%) | 65 |
| testsite | first_paint_ms | 142.3 | 154.6 | ~+12.3 (+8.6%) | 42.8 |
| testsite | script_ms | 2 | 1 | ~-1 (-50%) | 6 |
| testsite | frame_p95_ms | 23.8 | 15.1 | -8.7 (-36.6%) | 5.3 |
| testsite | peak_rss_mb | 174.8 | 177.8 | +3 (+1.7%) | 0.4 |
| dom-large | cpu_cost_ms | 435.1 | 299.8 | -135.3 (-31.1%) | 0 |
| dom-large | nav_to_first_paint_ms | 302.3 | 193.9 | ~-108.4 (-35.9%) | 117.1 |
| dom-large | parse_ms | 6 | 6 | ~0 (0%) | 2 |
| dom-large | style_ms | 79 | 73 | ~-6 (-7.6%) | 36 |
| dom-large | layout_ms | 52 | 41 | ~-11 (-21.2%) | 31 |
| dom-large | first_paint_ms | 5.5 | 5.4 | ~-0.1 (-1.8%) | 3.7 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 3.2 | 2.5 | ~-0.7 (-21.9%) | 4.2 |
| dom-large | peak_rss_mb | 123.3 | 125.6 | +2.3 (+1.9%) | 0.5 |
| text-heavy | cpu_cost_ms | 477 | 320 | -157 (-32.9%) | 0 |
| text-heavy | nav_to_first_paint_ms | 284.4 | 183.5 | -100.9 (-35.5%) | 16.6 |
| text-heavy | parse_ms | 3 | 3 | ~0 (0%) | 3 |
| text-heavy | style_ms | 21 | 19 | ~-2 (-9.5%) | 9 |
| text-heavy | layout_ms | 91 | 88 | ~-3 (-3.3%) | 8 |
| text-heavy | first_paint_ms | 7.3 | 7 | ~-0.3 (-4.1%) | 0.4 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 4.3 | 3.5 | ~-0.8 (-18.6%) | 2.7 |
| text-heavy | peak_rss_mb | 124.2 | 126.5 | +2.3 (+1.9%) | 0.3 |
| paint-heavy | cpu_cost_ms | 524.2 | 368.3 | -155.9 (-29.7%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 215.1 | 144.4 | -70.7 (-32.9%) | 61.2 |
| paint-heavy | parse_ms | 2 | 2 | ~0 (0%) | 1 |
| paint-heavy | style_ms | 15 | 14 | ~-1 (-6.7%) | 7 |
| paint-heavy | layout_ms | 29 | 29 | ~0 (0%) | 27 |
| paint-heavy | first_paint_ms | 24.1 | 25.5 | ~+1.4 (+5.8%) | 9.5 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 8.4 | 7.2 | ~-1.2 (-14.3%) | 2.1 |
| paint-heavy | peak_rss_mb | 114.5 | 116.9 | +2.4 (+2.1%) | 0.2 |
| table-large | cpu_cost_ms | 341.7 | 198.7 | -143 (-41.8%) | 0 |
| table-large | nav_to_first_paint_ms | 209.9 | 128.5 | -81.4 (-38.8%) | 49.9 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 5 |
| table-large | style_ms | 9 | 9 | ~0 (0%) | 6 |
| table-large | layout_ms | 49 | 43 | ~-6 (-12.2%) | 19 |
| table-large | first_paint_ms | 4.8 | 5 | ~+0.2 (+4.2%) | 6.1 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 2 | 1.8 | ~-0.2 (-10%) | 2.3 |
| table-large | peak_rss_mb | 111.8 | 114.8 | +3 (+2.7%) | 0.2 |
| script-mutate | cpu_cost_ms | 258.9 | 93.2 | -165.7 (-64%) | 0 |
| script-mutate | nav_to_first_paint_ms | 181.8 | 85 | -96.8 (-53.2%) | 55.8 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 12 | 11 | ~-1 (-8.3%) | 16 |
| script-mutate | layout_ms | 5 | 5 | ~0 (0%) | 13 |
| script-mutate | first_paint_ms | 1.6 | 1.6 | ~0 (0%) | 0.4 |
| script-mutate | script_ms | 11 | 9 | ~-2 (-18.2%) | 4 |
| script-mutate | frame_p95_ms | 0.8 | 0.4 | ~-0.4 (-50%) | 1.8 |
| script-mutate | peak_rss_mb | 106.8 | 109.2 | +2.4 (+2.2%) | 0.3 |

## Totals over the corpus

nav_to_first_paint_ms **976.4** · parse_ms **13** · style_ms **300** · layout_ms **985** · first_paint_ms **199.1** · script_ms **10**
