# Veyra performance sweep

Generated 2026-12-08T15:03:46.534Z from build `c142abe-dirty`. One fresh Veyra process per page through examples/perf_page. fetch_ms = navigation to document bytes; dcl_ms = bytes to DOMContentLoaded (engine); parse_ms = HTML tokenizer/tree builder; style_ms and layout_ms are cumulative across rebuilds; first_paint_ms = full viewport rasterisation; frame_* = per-frame timers + one 120 px wheel notch + repaint while bouncing top<->bottom, 48 frames. Scroll jank is frame_p95_ms.

Settings: wait 6000 ms, 48 scroll frames, 1 run(s) per page (minimum kept), page set `wide`.

| viewport | pages | median DCL | median parse | median style+layout | median first paint | median frame p95 | median peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1024x768 | 30 | 1263.5 ms | 0 ms | 108.5 ms | 6.8 ms | 2 ms | 133.1 MB |

| page | viewport | fetch | DCL | parse | style | layout | first paint | frame p50 | frame p95 | peak RSS | document | elements |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| mdn-table | 1024x768 | 216 | 6266 | 3 | 1038 | 46 | 5.9 | 3.1 | 5.8 | 288.4 | 25550 | 2145 |
| dawn-product | 1024x768 | 726 | 5832 | 2 | 2017 | 215 | 60.7 | 176 | 229.7 | 411.8 | 3465 | 1260 |
| dawn-collection | 1024x768 | 567 | 4936 | 3 | 877 | 318 | 16 | 103.8 | 156.8 | 237.9 | 2510 | 1926 |
| markdown-guide | 1024x768 | 587 | 3119 | 1 | 31 | 19 | 18.1 | 12 | 14 | 355.7 | 23203 | 1359 |
| voidhosting | 1024x768 | 1232 | 3000 | 0 | 402 | 0 | 48.7 | 0 | 0 | 118 | 768 | 94 |
| gridbyexample | 1024x768 | 601 | 2972 | 0 | 505 | 7 | 18.8 | 0.8 | 5.5 | 138.6 | 11884 | 575 |
| github-login | 1024x768 | 449 | 2201 | 0 | 143 | 0 | 2.3 | 0.1 | 0.2 | 325 | 768 | 257 |
| rust-book | 1024x768 | 491 | 1959 | 0 | 1077 | 3 | 71.1 | 66.3 | 80.9 | 158.8 | 3428 | 784 |
| python-docs | 1024x768 | 412 | 1932 | 10 | 85 | 64 | 11.5 | 4.5 | 5.6 | 147.3 | 55144 | 10641 |
| bootstrap-docs | 1024x768 | 277 | 1885 | 2 | 69 | 66 | 16.1 | 1.5 | 2 | 142.4 | 5423 | 1092 |
| tailwind-docs | 1024x768 | 515 | 1633 | 1 | 833 | 24 | 6.6 | 2 | 4 | 201.5 | 3357 | 1056 |
| rust-lang | 1024x768 | 788 | 1578 | 0 | 793 | 5 | 2.5 | 0.6 | 1.6 | 126.9 | 3731 | 242 |
| usagov | 1024x768 | 417 | 1474 | 0 | 2356 | 27 | 41 | 1.9 | 33.3 | 570.3 | 3615 | 466 |
| debian | 1024x768 | 848 | 1319 | 0 | 7 | 2 | 25 | 1.8 | 7.7 | 135.1 | 1903 | 267 |
| paulgraham | 1024x768 | 584 | 1270 | 0 | 3 | 27 | 5.5 | 1.5 | 53.9 | 111.3 | 22749 | 821 |
| iana-root | 1024x768 | 540 | 1257 | 18 | 1356 | 762 | 23.7 | 9.2 | 14 | 350.3 | 61254 | 25794 |
| openbsd-faq | 1024x768 | 763 | 1091 | 0 | 3 | 4 | 4.5 | 0.8 | 1.1 | 101.1 | 4928 | 240 |
| danluu | 1024x768 | 502 | 1088 | 0 | 3 | 4 | 3.7 | 0.6 | 1.3 | 104.2 | 7025 | 638 |
| craigslist-sites | 1024x768 | 477 | 1007 | 1 | 39 | 58 | 31.4 | 1.2 | 2 | 253.5 | 6374 | 2047 |
| css2-propidx | 1024x768 | 583 | 945 | 1 | 18 | 12 | 11.8 | 9.2 | 11.7 | 106.5 | 8058 | 1620 |
| govuk | 1024x768 | 404 | 890 | 0 | 112 | 8 | 5.4 | 0.6 | 0.8 | 131.2 | 4855 | 617 |
| bootstrap-signin | 1024x768 | 452 | 889 | 0 | 11 | 0 | 1.8 | 0 | 0 | 142.6 | 768 | 71 |
| lobsters | 1024x768 | 510 | 822 | 1 | 12 | 5 | 5.6 | 0.7 | 0.9 | 105.7 | 1817 | 834 |
| rust-blog | 1024x768 | 433 | 787 | 1 | 754 | 44 | 3.3 | 0.9 | 1 | 126.9 | 29459 | 1787 |
| npr-text | 1024x768 | 590 | 757 | 0 | 0 | 1 | 5.5 | 0.6 | 0.7 | 100.1 | 2220 | 75 |
| cern | 1024x768 | 618 | 752 | 0 | 0 | 0 | 2.8 | 0 | 0 | 98.9 | 768 | 52 |
| sqlite-docs | 1024x768 | 486 | 707 | 0 | 4 | 8 | 11.1 | 0.9 | 2.7 | 103.2 | 10863 | 399 |
| hackernews | 1024x768 | 341 | 701 | 0 | 13 | 6 | 6.9 | 0.8 | 1.1 | 104.3 | 1217 | 765 |
| example | 1024x768 | 467 | 650 | 0 | 0 | 0 | 5.9 | 0.2 | 0.2 | 100.6 | 812 | 22 |
| lite-cnn | 1024x768 | 209 | 354 | 0 | 7 | 4 | 3.9 | 0.6 | 0.7 | 103.5 | 3266 | 250 |

JSON with every field: `artifacts/perf/r13-before/report.json`.
