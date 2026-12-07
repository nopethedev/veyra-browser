# Veyra performance sweep

Generated 2026-12-07T14:18:31.605Z from build `1ac2650-dirty`. One fresh Veyra process per page through examples/perf_page. fetch_ms = navigation to document bytes; dcl_ms = bytes to DOMContentLoaded (engine); parse_ms = HTML tokenizer/tree builder; style_ms and layout_ms are cumulative across rebuilds; first_paint_ms = full viewport rasterisation; frame_* = per-frame timers + one 120 px wheel notch + repaint while bouncing top<->bottom, 48 frames. Scroll jank is frame_p95_ms.

Settings: wait 6000 ms, 48 scroll frames, 1 run(s) per page (minimum kept), page set `wide`.

| viewport | pages | median DCL | median parse | median style+layout | median first paint | median frame p95 | median peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1024x768 | 31 | 461 ms | 0 ms | 68 ms | 34.1 ms | 5.2 ms | 129 MB |

| page | viewport | fetch | DCL | parse | style | layout | first paint | frame p50 | frame p95 | peak RSS | document | elements |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| gridbyexample | 1024x768 | 350 | 4327 | 0 | 851 | 8 | 813.3 | 4.6 | 13.2 | 221.2 | 11910 | 590 |
| debian | 1024x768 | 283 | 2988 | 0 | 7 | 2 | 425.7 | 3.2 | 8.1 | 126.1 | 1903 | 267 |
| mdn-table | 1024x768 | 14 | 2824 | 3 | 967 | 6918 | 162.6 | 65.7 | 70.4 | 292.5 | 25550 | 2145 |
| dawn-collection | 1024x768 | 335 | 2130 | 3 | 1183 | 409 | 431.9 | 99.8 | 132.3 | 225.4 | 2521 | 1926 |
| voidhosting | 1024x768 | 774 | 1602 | 0 | 226 | 1 | 62 | 0 | 0 | 116.5 | 768 | 94 |
| markdown-guide | 1024x768 | 152 | 1579 | 1 | 31 | 124 | 20.1 | 15.8 | 33 | 361.6 | 23155 | 1359 |
| openbsd-faq | 1024x768 | 739 | 1081 | 0 | 4 | 4 | 3.7 | 0.6 | 0.9 | 100 | 4928 | 240 |
| github-login | 1024x768 | 244 | 950 | 0 | 140 | 0 | 2.3 | 0.2 | 0.2 | 325.3 | 768 | 257 |
| dawn-product | 1024x768 | 57 | 838 | 0 | 0 | 0 | 67.5 | 0 | 0 | 132.3 | 768 | 21 |
| iana-root | 1024x768 | 69 | 740 | 21 | 1424 | 351 | 50.5 | 29.4 | 31.9 | 432.5 | 59279 | 23240 |
| tailwind-docs | 1024x768 | 74 | 713 | 3 | 370 | 31 | 7.2 | 5.2 | 10 | 200.7 | 3357 | 1056 |
| hackernews | 1024x768 | 207 | 615 | 0 | 12 | 4 | 73.1 | 1.6 | 2.2 | 104.2 | 1232 | 784 |
| python-docs | 1024x768 | 20 | 604 | 10 | 89 | 61 | 15.2 | 8.1 | 8.8 | 145.4 | 55118 | 10641 |
| cern | 1024x768 | 376 | 512 | 0 | 0 | 0 | 2.5 | 0 | 0 | 97.4 | 768 | 52 |
| bootstrap-docs | 1024x768 | 43 | 503 | 1 | 21 | 62 | 22.5 | 3.6 | 5.2 | 142.8 | 5423 | 1102 |
| usagov | 1024x768 | 29 | 461 | 0 | 340 | 23 | 109.3 | 88.6 | 128.4 | 1130.9 | 3615 | 466 |
| bootstrap-signin | 1024x768 | 63 | 451 | 0 | 8 | 0 | 2.3 | 0 | 0 | 129 | 768 | 71 |
| craigslist-sites | 1024x768 | 21 | 407 | 2 | 45 | 23 | 34.1 | 24 | 31.4 | 245.2 | 6374 | 2047 |
| rust-lang | 1024x768 | 35 | 381 | 0 | 248 | 9 | 3 | 0.7 | 3.6 | 122.4 | 3731 | 242 |
| lobsters | 1024x768 | 99 | 335 | 1 | 14 | 6 | 507.6 | 0.7 | 1.1 | 104.7 | 1744 | 828 |
| npr-text | 1024x768 | 183 | 326 | 0 | 0 | 1 | 3 | 0.5 | 0.6 | 99.2 | 2220 | 75 |
| danluu | 1024x768 | 126 | 317 | 0 | 4 | 7 | 4.2 | 0.5 | 0.7 | 103.3 | 7025 | 638 |
| rust-book | 1024x768 | 19 | 315 | 0 | 106 | 3 | 39.8 | 40.3 | 51.2 | 157.7 | 3428 | 784 |
| sqlite-docs | 1024x768 | 79 | 309 | 0 | 6 | 8 | 5.2 | 0.8 | 2.6 | 102 | 10844 | 399 |
| govuk | 1024x768 | 14 | 297 | 0 | 49 | 8 | 28.8 | 1.3 | 2 | 130.7 | 4855 | 617 |
| paulgraham | 1024x768 | 77 | 271 | 0 | 4 | 22 | 67.3 | 9.7 | 15.1 | 109.4 | 22749 | 821 |
| rust-blog | 1024x768 | 16 | 269 | 1 | 441 | 24 | 41.9 | 22.5 | 28.3 | 123.3 | 29478 | 1787 |
| wikipedia | 1024x768 | 22 | 258 | 13 | 752 | 5216 | 238.8 | 170.1 | 226.5 | 303.8 | 29864 | 9914 |
| css2-propidx | 1024x768 | 30 | 208 | 1 | 18 | 9 | 48.7 | 47.1 | 60.3 | 104.9 | 8121 | 1620 |
| example | 1024x768 | 23 | 172 | 0 | 0 | 0 | 4.9 | 1.6 | 1.8 | 99.5 | 812 | 22 |
| lite-cnn | 1024x768 | 29 | 167 | 0 | 5 | 3 | 3.7 | 0.7 | 1 | 102.1 | 3246 | 240 |

JSON with every field: `artifacts/perf/before-1024/report.json`.
