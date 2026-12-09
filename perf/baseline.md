# Veyra performance baseline

Measured 2026-12-09T13:51:45.202Z on build `684d10c-dirty` plus the benchmark instrumentation, viewport 1024x768,
with the old per-frame document link scan (`VEYRA_LEGACY_LINK_SCAN=1`) and the old debug-string style
comparison: the engine state before the 2026-12-09 performance round. Two sessions were merged by taking
the minimum of each metric; `spread` in `baseline.json` is the max minus min over that session's repeats.

Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, minimum of each timing over the repeats. nav_to_first_paint_ms = navigation start to load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = 48 scroll frames of timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.

| page | cpu_cost | nav_to_first_paint | parse | style | layout | first_paint | script | frame_p95 | peak_rss |
|---|---|---|---|---|---|---|---|---|---|
| testsite | 3640.7 | 180 | 0 | 543 | 1023 | 16.5 | 2 | 22.4 | 133 |
| dom-large | 1475.8 | 475.9 | 6 | 258 | 48 | 7 | 0 | 5.9 | 142 |
| paint-heavy | 1405.1 | 288.8 | 2 | 33 | 23 | 108.5 | 0 | 19.1 | 113.9 |
| text-heavy | 816 | 270.1 | 2 | 28 | 76 | 7.3 | 0 | 4.8 | 123.4 |
| table-large | 705.7 | 246.1 | 2 | 51 | 44 | 5.1 | 0 | 4.5 | 118 |
| script-mutate | 307 | 167.1 | 0 | 13 | 5 | 1.8 | 9 | 0.5 | 106.2 |

## Totals

cpu_cost_ms **8350.3** · nav_to_first_paint_ms **1628.0** · parse_ms **12** · style_ms **926** · layout_ms **1219** · first_paint_ms **146.2**

How to reproduce and what each metric means: `perf/README.md`.
