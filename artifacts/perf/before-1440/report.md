# Veyra performance sweep

Generated 2026-12-07T14:57:41.348Z from build `1ac2650-dirty`. One fresh Veyra process per page through examples/perf_page. fetch_ms = navigation to document bytes; dcl_ms = bytes to DOMContentLoaded (engine); parse_ms = HTML tokenizer/tree builder; style_ms and layout_ms are cumulative across rebuilds; first_paint_ms = full viewport rasterisation; frame_* = per-frame timers + one 120 px wheel notch + repaint while bouncing top<->bottom, 48 frames. Scroll jank is frame_p95_ms.

Settings: wait 6000 ms, 48 scroll frames, 1 run(s) per page (minimum kept), page set `wide`.

| viewport | pages | median DCL | median parse | median style+layout | median first paint | median frame p95 | median peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1440x900 | 31 | 541 ms | 0 ms | 81 ms | 30.2 ms | 5.1 ms | 129.1 MB |

| page | viewport | fetch | DCL | parse | style | layout | first paint | frame p50 | frame p95 | peak RSS | document | elements |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| gridbyexample | 1440x900 | 347 | 4202 | 0 | 73 | 8 | 1373 | 4.5 | 14.4 | 224.4 | 7434 | 590 |
| mdn-table | 1440x900 | 163 | 2683 | 2 | 912 | 7324 | 209.7 | 71.3 | 99.5 | 298.3 | 25009 | 2145 |
| dawn-collection | 1440x900 | 132 | 2533 | 4 | 1171 | 438 | 497.1 | 117.5 | 162.4 | 229.2 | 2697 | 1926 |
| debian | 1440x900 | 205 | 2192 | 0 | 6 | 2 | 317.2 | 3.5 | 11.5 | 127.6 | 2019 | 267 |
| markdown-guide | 1440x900 | 146 | 1966 | 1 | 34 | 137 | 30.1 | 22.8 | 41.7 | 364.2 | 22327 | 1359 |
| voidhosting | 1440x900 | 829 | 1734 | 0 | 152 | 0 | 46.2 | 0 | 0 | 118.6 | 900 | 94 |
| openbsd-faq | 1440x900 | 763 | 1067 | 0 | 2 | 3 | 5 | 0.8 | 1.2 | 101.8 | 4548 | 240 |
| dawn-product | 1440x900 | 69 | 865 | 0 | 0 | 0 | 59.1 | 0 | 0 | 134.4 | 900 | 21 |
| tailwind-docs | 1440x900 | 115 | 781 | 1 | 455 | 28 | 9.9 | 6.1 | 10.2 | 202.6 | 2497 | 1056 |
| github-login | 1440x900 | 19 | 693 | 0 | 160 | 0 | 3.4 | 0.2 | 0.5 | 326.3 | 900 | 257 |
| iana-root | 1440x900 | 65 | 661 | 20 | 1365 | 350 | 79.5 | 26.6 | 37.7 | 433.8 | 59258 | 23240 |
| usagov | 1440x900 | 34 | 614 | 0 | 262 | 25 | 113.6 | 119.5 | 162 | 1130 | 3079 | 466 |
| hackernews | 1440x900 | 206 | 602 | 0 | 14 | 5 | 73.6 | 1.4 | 1.8 | 106 | 1232 | 784 |
| python-docs | 1440x900 | 35 | 594 | 10 | 87 | 77 | 14.3 | 8.8 | 12.6 | 147.4 | 52672 | 10641 |
| bootstrap-docs | 1440x900 | 51 | 571 | 1 | 23 | 55 | 30.2 | 3.2 | 4.3 | 144.7 | 4853 | 1102 |
| cern | 1440x900 | 400 | 541 | 0 | 0 | 0 | 3.1 | 0 | 0 | 99.5 | 900 | 52 |
| bootstrap-signin | 1440x900 | 71 | 522 | 0 | 8 | 0 | 3.3 | 0 | 0 | 129.1 | 900 | 71 |
| wikipedia | 1440x900 | 20 | 505 | 12 | 767 | 14302 | 94 | 503.5 | 716.8 | 316 | 31051 | 9914 |
| npr-text | 1440x900 | 352 | 495 | 0 | 0 | 1 | 3.7 | 0.7 | 1 | 101 | 2220 | 75 |
| govuk | 1440x900 | 15 | 383 | 0 | 64 | 25 | 29.1 | 4.6 | 5.1 | 133.2 | 4904 | 617 |
| lobsters | 1440x900 | 81 | 364 | 1 | 19 | 8 | 628.6 | 3.6 | 4.6 | 106.7 | 1744 | 835 |
| rust-lang | 1440x900 | 38 | 360 | 0 | 177 | 8 | 5.5 | 0.7 | 2.6 | 124.4 | 3478 | 242 |
| rust-blog | 1440x900 | 21 | 351 | 1 | 374 | 18 | 28.7 | 23 | 29.4 | 125.1 | 29382 | 1787 |
| craigslist-sites | 1440x900 | 28 | 344 | 1 | 57 | 30 | 45.2 | 35.2 | 47.7 | 246.9 | 6374 | 2051 |
| danluu | 1440x900 | 150 | 338 | 0 | 4 | 5 | 4.6 | 0.6 | 0.7 | 105.2 | 7025 | 638 |
| paulgraham | 1440x900 | 102 | 312 | 0 | 4 | 25 | 91.3 | 12.2 | 19.2 | 111.4 | 22749 | 821 |
| rust-book | 1440x900 | 19 | 304 | 0 | 91 | 6 | 34.7 | 35.8 | 39.4 | 160.9 | 3323 | 784 |
| sqlite-docs | 1440x900 | 96 | 300 | 0 | 4 | 11 | 11.3 | 1.1 | 3.2 | 104.1 | 9425 | 399 |
| css2-propidx | 1440x900 | 36 | 226 | 1 | 32 | 8 | 47.2 | 52 | 63.7 | 106.9 | 5493 | 1620 |
| lite-cnn | 1440x900 | 23 | 187 | 0 | 6 | 4 | 5.5 | 0.7 | 0.8 | 103.8 | 3189 | 240 |
| example | 1440x900 | 29 | 173 | 0 | 0 | 0 | 5.5 | 0 | 0 | 101.5 | 900 | 22 |

JSON with every field: `artifacts/perf/before-1440/report.json`.
