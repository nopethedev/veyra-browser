# Veyra performance benchmark

Generated 2026-12-14T23:16:27.256Z from build `4aafd61-dirty`, viewport 1024x768.
Settings: 3 run(s) per page (minimum kept), wait 4000 ms, 48 scroll frames.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| dom-large | 274.3 | 196.2 | 7 | 77 | 45 | 5.5 | 0 | 2 | 125.7 |
| text-heavy | 292.1 | 172.6 | 3 | 19 | 85 | 6.7 | 0 | 3 | 126.7 |
| paint-heavy | 407.5 | 137.3 | 2 | 14 | 28 | 25.2 | 0 | 6 | 118 |
| table-large | 171 | 115.1 | 2 | 9 | 40 | 4.8 | 0 | 1.6 | 114.7 |
| testsite | 3228.7 | 98.2 | 0 | 169 | 739 | 17.2 | 1 | 29.8 | 166.6 |
| script-mutate | 84.7 | 87.6 | 0 | 10 | 5 | 1.7 | 9 | 0.4 | 109.2 |

## Diagnostics

| page | cpu load | cpu scroll | rebuilds | paints | damage paints | DCL | event loop |
|---|---:|---:|---:|---:|---:|---:|---:|
| dom-large | 157 | 94 | 1 | 49 | 0 | 63 | 0 |
| text-heavy | 133 | 137 | 1 | 49 | 0 | 59 | 0 |
| paint-heavy | 75.3 | 275 | 1 | 49 | 0 | 66 | 0 |
| table-large | 77.6 | 71 | 1 | 49 | 0 | 59 | 0 |
| testsite | 41.7 | 1339 | 225 | 49 | 0 | 70 | 449 |
| script-mutate | 49.9 | 17 | 1 | 49 | 0 | 69 | 0 |

## Change against the baseline

Baseline build `4aafd61-dirty` from 2026-12-14T23:16:27.256Z.

A delta is called a change only when it is larger than the spread of that metric over the repeats.

| page | metric | baseline | now | delta | spread |
|---|---|---:|---:|---:|---:|
| dom-large | cpu_cost_ms | 274.3 | 274.3 | ~0 (0%) | 0 |
| dom-large | nav_to_first_paint_ms | 196.2 | 196.2 | ~0 (0%) | 17.7 |
| dom-large | parse_ms | 7 | 7 | ~0 (0%) | 0 |
| dom-large | style_ms | 77 | 77 | ~0 (0%) | 17 |
| dom-large | layout_ms | 45 | 45 | ~0 (0%) | 3 |
| dom-large | first_paint_ms | 5.5 | 5.5 | ~0 (0%) | 0.1 |
| dom-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| dom-large | frame_p95_ms | 2 | 2 | ~0 (0%) | 0.4 |
| dom-large | peak_rss_mb | 125.7 | 125.7 | ~0 (0%) | 0.4 |
| text-heavy | cpu_cost_ms | 292.1 | 292.1 | ~0 (0%) | 0 |
| text-heavy | nav_to_first_paint_ms | 172.6 | 172.6 | ~0 (0%) | 6.2 |
| text-heavy | parse_ms | 3 | 3 | ~0 (0%) | 0 |
| text-heavy | style_ms | 19 | 19 | ~0 (0%) | 0 |
| text-heavy | layout_ms | 85 | 85 | ~0 (0%) | 1 |
| text-heavy | first_paint_ms | 6.7 | 6.7 | ~0 (0%) | 0.1 |
| text-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| text-heavy | frame_p95_ms | 3 | 3 | ~0 (0%) | 0.3 |
| text-heavy | peak_rss_mb | 126.7 | 126.7 | ~0 (0%) | 0.3 |
| paint-heavy | cpu_cost_ms | 407.5 | 407.5 | ~0 (0%) | 0 |
| paint-heavy | nav_to_first_paint_ms | 137.3 | 137.3 | ~0 (0%) | 30.5 |
| paint-heavy | parse_ms | 2 | 2 | ~0 (0%) | 2 |
| paint-heavy | style_ms | 14 | 14 | ~0 (0%) | 1 |
| paint-heavy | layout_ms | 28 | 28 | ~0 (0%) | 3 |
| paint-heavy | first_paint_ms | 25.2 | 25.2 | ~0 (0%) | 7 |
| paint-heavy | script_ms | 0 | 0 | ~0 (0%) | 0 |
| paint-heavy | frame_p95_ms | 6 | 6 | ~0 (0%) | 2.6 |
| paint-heavy | peak_rss_mb | 118 | 118 | ~0 (0%) | 0.1 |
| table-large | cpu_cost_ms | 171 | 171 | ~0 (0%) | 0 |
| table-large | nav_to_first_paint_ms | 115.1 | 115.1 | ~0 (0%) | 6.7 |
| table-large | parse_ms | 2 | 2 | ~0 (0%) | 0 |
| table-large | style_ms | 9 | 9 | ~0 (0%) | 0 |
| table-large | layout_ms | 40 | 40 | ~0 (0%) | 1 |
| table-large | first_paint_ms | 4.8 | 4.8 | ~0 (0%) | 1 |
| table-large | script_ms | 0 | 0 | ~0 (0%) | 0 |
| table-large | frame_p95_ms | 1.6 | 1.6 | ~0 (0%) | 2.4 |
| table-large | peak_rss_mb | 114.7 | 114.7 | ~0 (0%) | 0.4 |
| testsite | cpu_cost_ms | 3228.7 | 3228.7 | ~0 (0%) | 0 |
| testsite | nav_to_first_paint_ms | 98.2 | 98.2 | ~0 (0%) | 6.2 |
| testsite | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| testsite | style_ms | 169 | 169 | ~0 (0%) | 19 |
| testsite | layout_ms | 739 | 739 | ~0 (0%) | 43 |
| testsite | first_paint_ms | 17.2 | 17.2 | ~0 (0%) | 5.6 |
| testsite | script_ms | 1 | 1 | ~0 (0%) | 0 |
| testsite | frame_p95_ms | 29.8 | 29.8 | ~0 (0%) | 10.5 |
| testsite | peak_rss_mb | 166.6 | 166.6 | ~0 (0%) | 0.6 |
| script-mutate | cpu_cost_ms | 84.7 | 84.7 | ~0 (0%) | 0 |
| script-mutate | nav_to_first_paint_ms | 87.6 | 87.6 | ~0 (0%) | 6.2 |
| script-mutate | parse_ms | 0 | 0 | ~0 (0%) | 0 |
| script-mutate | style_ms | 10 | 10 | ~0 (0%) | 1 |
| script-mutate | layout_ms | 5 | 5 | ~0 (0%) | 0 |
| script-mutate | first_paint_ms | 1.7 | 1.7 | ~0 (0%) | 1.8 |
| script-mutate | script_ms | 9 | 9 | ~0 (0%) | 1 |
| script-mutate | frame_p95_ms | 0.4 | 0.4 | ~0 (0%) | 0 |
| script-mutate | peak_rss_mb | 109.2 | 109.2 | ~0 (0%) | 0.3 |

## Totals over the corpus

nav_to_first_paint_ms **807** · parse_ms **14** · style_ms **298** · layout_ms **942** · first_paint_ms **61.1** · script_ms **10**
