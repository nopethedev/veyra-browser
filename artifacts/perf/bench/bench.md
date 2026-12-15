# Veyra performance benchmark

Generated 2026-12-15T00:04:30.147Z from build `4d6ceff-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| dom-large | 488.7 | 259.5 | 6 | 110 | 61 | 6.3 | 0 | 6.3 | 126.8 |
| text-heavy | 462.4 | 205.6 | 2 | 22 | 90 | 10.5 | 0 | 6.1 | 126.8 |
| paint-heavy | 499.8 | 169 | 2 | 14 | 27 | 30.9 | 0 | 10.2 | 118.1 |
| table-large | 260.9 | 165.8 | 2 | 9 | 43 | 5.8 | 0 | 3.8 | 115 |
| testsite | 3751.2 | 117 | 0 | 277 | 977 | 17.8 | 1 | 44.4 | 167.5 |
| script-mutate | 115.3 | 100.6 | 0 | 10 | 5 | 1.9 | 9 | 0.5 | 109.4 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| dom-large | 209.7 | 146 | 1 | 49 | 0 | 78 | 0 |
| text-heavy | 150.9 | 228 | 1 | 49 | 0 | 69 | 0 |
| paint-heavy | 87.6 | 336 | 1 | 49 | 0 | 75 | 0 |
| table-large | 90.3 | 101 | 1 | 49 | 0 | 103 | 0 |
| testsite | 50.6 | 1453 | 222 | 49 | 0 | 84 | 662 |
| script-mutate | 53.6 | 19 | 1 | 49 | 0 | 79 | 0 |

## Change against the baseline

Baseline build `4d6ceff-dirty` from 2026-12-15T00:04:30.147Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| dom-large | cpu_cost_ms | 488.7 | 488.7 | ~0 (0%) | 0 |
| dom-large | nav_to_first_paint_ms | 259.5 | 259.5 | ~0 (0%) | 203 |
| dom-large | parse_ms | 6 | 6 | ~0 (0%) | 8 |
| dom-large | style_ms | 110 | 110 | ~0 (0%) | 94 |
| dom-large | layout_ms | 61 | 61 | ~0 (0%) | 35 |
| dom-large | first_paint_ms | 6.3 | 6.3 | ~0 (0%) | 5.9 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 6.3 | 6.3 | ~0 (0%) | 1.9 |
| dom-large | peak_rss_mb | 126.8 | 126.8 | ~0 (0%) | 0.1 |
| text-heavy | cpu_cost_ms | 462.4 | 462.4 | ~0 (0%) | 0 |
| text-heavy | nav_to_first_paint_ms | 205.6 | 205.6 | ~0 (0%) | 85.8 |
| text-heavy | parse_ms | 2 | 2 | ~0 (0%) | 6 |
| text-heavy | style_ms | 22 | 22 | ~0 (0%) | 30 |
| text-heavy | layout_ms | 90 | 90 | ~0 (0%) | 35 |
| text-heavy | first_paint_ms | 10.5 | 10.5 | ~0 (0%) | 3.3 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 6.1 | 6.1 | ~0 (0%) | 2.4 |
| text-heavy | peak_rss_mb | 126.8 | 126.8 | ~0 (0%) | 0.1 |
| paint-heavy | cpu_cost_ms | 499.8 | 499.8 | ~0 (0%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 169 | 169 | ~0 (0%) | 25.1 |
| paint-heavy | parse_ms | 2 | 2 | ~0 (0%) | 2 |
| paint-heavy | style_ms | 14 | 14 | ~0 (0%) | 2 |
| paint-heavy | layout_ms | 27 | 27 | ~0 (0%) | 19 |
| paint-heavy | first_paint_ms | 30.9 | 30.9 | ~0 (0%) | 8.2 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 10.2 | 10.2 | ~0 (0%) | 7 |
| paint-heavy | peak_rss_mb | 118.1 | 118.1 | ~0 (0%) | 0.1 |
| table-large | cpu_cost_ms | 260.9 | 260.9 | ~0 (0%) | 0 |
| table-large | nav_to_first_paint_ms | 165.8 | 165.8 | ~0 (0%) | 83.1 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 1 |
| table-large | style_ms | 9 | 9 | ~0 (0%) | 2 |
| table-large | layout_ms | 43 | 43 | ~0 (0%) | 64 |
| table-large | first_paint_ms | 5.8 | 5.8 | ~0 (0%) | 25.6 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 3.8 | 3.8 | ~0 (0%) | 2.4 |
| table-large | peak_rss_mb | 115 | 115 | ~0 (0%) | 0.2 |
| testsite | cpu_cost_ms | 3751.2 | 3751.2 | ~0 (0%) | 0 |
| testsite | nav_to_first_paint_ms | 117 | 117 | ~0 (0%) | 18.9 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 277 | 277 | ~0 (0%) | 26 |
| testsite | layout_ms | 977 | 977 | ~0 (0%) | 100 |
| testsite | first_paint_ms | 17.8 | 17.8 | ~0 (0%) | 4.4 |
| testsite | script_ms | 1 | 1 | ~0 (0%) | 5 |
| testsite | frame_p95_ms | 44.4 | 44.4 | ~0 (0%) | 7.5 |
| testsite | peak_rss_mb | 167.5 | 167.5 | ~0 (0%) | 0.4 |
| script-mutate | cpu_cost_ms | 115.3 | 115.3 | ~0 (0%) | 0 |
| script-mutate | nav_to_first_paint_ms | 100.6 | 100.6 | ~0 (0%) | 86.6 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 10 | 10 | ~0 (0%) | 9 |
| script-mutate | layout_ms | 5 | 5 | ~0 (0%) | 10 |
| script-mutate | first_paint_ms | 1.9 | 1.9 | ~0 (0%) | 1.6 |
| script-mutate | script_ms | 9 | 9 | ~0 (0%) | 15 |
| script-mutate | frame_p95_ms | 0.5 | 0.5 | ~0 (0%) | 1.9 |
| script-mutate | peak_rss_mb | 109.4 | 109.4 | ~0 (0%) | 0.2 |

## Totals over the corpus

nav_to_first_paint_ms **1017.5** · parse_ms **12** · style_ms **442** · layout_ms **1203** · first_paint_ms **73.2** · script_ms **10**
