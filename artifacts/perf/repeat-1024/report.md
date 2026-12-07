# Veyra performance sweep

Generated 2026-12-07T14:41:32.869Z from build `1ac2650-dirty`. One fresh Veyra process per page through examples/perf_page. fetch_ms = navigation to document bytes; dcl_ms = bytes to DOMContentLoaded (engine); parse_ms = HTML tokenizer/tree builder; style_ms and layout_ms are cumulative across rebuilds; first_paint_ms = full viewport rasterisation; frame_* = per-frame timers + one 120 px wheel notch + repaint while bouncing top<->bottom, 48 frames. Scroll jank is frame_p95_ms.

Settings: wait 6000 ms, 48 scroll frames, 1 run(s) per page (minimum kept), page set `wide`.

| viewport | pages | median DCL | median parse | median style+layout | median first paint | median frame p95 | median peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1024x768 | 31 | 465 ms | 0 ms | 51 ms | 34.8 ms | 5.3 ms | 129 MB |

| page | viewport | fetch | DCL | parse | style | layout | first paint | frame p50 | frame p95 | peak RSS | document | elements |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| gridbyexample | 1024x768 | 345 | 4089 | 0 | 240 | 8 | 806.2 | 3.6 | 12.7 | 221.1 | 11910 | 590 |
| debian | 1024x768 | 296 | 3057 | 0 | 6 | 2 | 478.1 | 2.7 | 7.8 | 125.9 | 1903 | 267 |
| mdn-table | 1024x768 | 19 | 2900 | 2 | 1117 | 7350 | 158.2 | 78.2 | 97.1 | 292.3 | 25550 | 2145 |
| dawn-collection | 1024x768 | 228 | 2612 | 5 | 1238 | 427 | 694.3 | 107.7 | 149.2 | 232.4 | 2521 | 1926 |
| markdown-guide | 1024x768 | 19 | 2589 | 1 | 31 | 128 | 22 | 15.3 | 32.3 | 361.7 | 23155 | 1359 |
| voidhosting | 1024x768 | 646 | 1438 | 0 | 50 | 0 | 46.1 | 0 | 0 | 116.8 | 768 | 94 |
| tailwind-docs | 1024x768 | 444 | 1041 | 1 | 418 | 41 | 6.2 | 5.5 | 8.5 | 200.7 | 3357 | 1056 |
| dawn-product | 1024x768 | 60 | 842 | 0 | 0 | 0 | 58.8 | 0 | 0 | 132.1 | 768 | 21 |
| openbsd-faq | 1024x768 | 483 | 769 | 0 | 2 | 4 | 3.5 | 0.6 | 0.9 | 99.8 | 4928 | 240 |
| iana-root | 1024x768 | 61 | 688 | 26 | 1202 | 354 | 52.5 | 25.9 | 30.6 | 432.6 | 59279 | 23240 |
| github-login | 1024x768 | 18 | 648 | 0 | 149 | 0 | 1.8 | 0.2 | 0.2 | 326 | 768 | 257 |
| hackernews | 1024x768 | 211 | 633 | 0 | 11 | 6 | 71.2 | 1.1 | 2.9 | 104.1 | 1232 | 784 |
| python-docs | 1024x768 | 16 | 564 | 11 | 102 | 92 | 33.6 | 8.3 | 12.4 | 145.6 | 55118 | 10641 |
| cern | 1024x768 | 375 | 550 | 0 | 0 | 0 | 4.5 | 0 | 0 | 97.5 | 768 | 52 |
| usagov | 1024x768 | 32 | 479 | 0 | 170 | 20 | 80 | 80.5 | 105.5 | 1130.2 | 3615 | 466 |
| bootstrap-docs | 1024x768 | 36 | 465 | 1 | 17 | 62 | 35.9 | 3.2 | 5.3 | 141.9 | 5423 | 1102 |
| craigslist-sites | 1024x768 | 26 | 372 | 1 | 52 | 25 | 40.4 | 24.4 | 31.2 | 245.6 | 6374 | 2047 |
| lobsters | 1024x768 | 80 | 350 | 1 | 23 | 9 | 616.8 | 1.2 | 3.5 | 104.7 | 1744 | 835 |
| rust-lang | 1024x768 | 43 | 343 | 0 | 73 | 6 | 5 | 0.6 | 2.2 | 122.5 | 3731 | 242 |
| bootstrap-signin | 1024x768 | 36 | 337 | 0 | 9 | 0 | 3.8 | 0 | 0 | 129 | 768 | 71 |
| rust-book | 1024x768 | 20 | 334 | 0 | 96 | 3 | 34.8 | 33.9 | 41.1 | 157.9 | 3428 | 784 |
| rust-blog | 1024x768 | 27 | 314 | 1 | 103 | 18 | 26.2 | 25 | 33.5 | 123.3 | 29478 | 1787 |
| danluu | 1024x768 | 132 | 305 | 0 | 4 | 4 | 3.1 | 0.5 | 0.8 | 103.3 | 7025 | 638 |
| paulgraham | 1024x768 | 99 | 293 | 0 | 3 | 21 | 66 | 8.4 | 10.5 | 109.5 | 22749 | 821 |
| sqlite-docs | 1024x768 | 91 | 288 | 0 | 6 | 10 | 6.7 | 0.7 | 1.1 | 102 | 10844 | 399 |
| govuk | 1024x768 | 15 | 276 | 4 | 43 | 8 | 13.3 | 1.6 | 2.2 | 131 | 4855 | 617 |
| wikipedia | 1024x768 | 21 | 266 | 12 | 641 | 3976 | 115.6 | 152.1 | 209.5 | 304.1 | 29864 | 9914 |
| css2-propidx | 1024x768 | 35 | 205 | 1 | 18 | 8 | 40.7 | 41.2 | 55 | 104.9 | 8121 | 1620 |
| lite-cnn | 1024x768 | 28 | 194 | 0 | 7 | 4 | 3.5 | 1 | 2.9 | 102.2 | 3246 | 240 |
| npr-text | 1024x768 | 33 | 184 | 0 | 1 | 1 | 3 | 0.5 | 0.6 | 99.2 | 2220 | 75 |
| example | 1024x768 | 20 | 169 | 0 | 0 | 0 | 5.9 | 1.7 | 2 | 99.5 | 812 | 22 |

JSON with every field: `artifacts/perf/repeat-1024/report.json`.
