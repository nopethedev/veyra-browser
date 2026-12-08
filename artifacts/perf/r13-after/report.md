# Veyra performance sweep

Generated 2026-12-08T17:06:16.551Z from build `b61977b-dirty`. One fresh Veyra process per page through examples/perf_page. fetch_ms = navigation to document bytes; dcl_ms = bytes to DOMContentLoaded (engine); parse_ms = HTML tokenizer/tree builder; style_ms and layout_ms are cumulative across rebuilds; first_paint_ms = full viewport rasterisation; frame_* = per-frame timers + one 120 px wheel notch + repaint while bouncing top<->bottom, 48 frames. Scroll jank is frame_p95_ms.

Settings: wait 6000 ms, 48 scroll frames, 1 run(s) per page (minimum kept), page set `wide`.

| viewport | pages | median DCL | median parse | median style+layout | median first paint | median frame p95 | median peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1024x768 | 30 | 1101 ms | 0 ms | 132.5 ms | 8 ms | 2 ms | 133.2 MB |

| page | viewport | fetch | DCL | parse | style | layout | first paint | frame p50 | frame p95 | peak RSS | document | elements |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| mdn-table | 1024x768 | 319 | 3992 | 4 | 1010 | 45 | 6.9 | 3.6 | 12.9 | 294.4 | 25550 | 2145 |
| voidhosting | 1024x768 | 1176 | 2713 | 0 | 692 | 1 | 45.9 | 0 | 0 | 118.1 | 768 | 94 |
| dawn-product | 1024x768 | 510 | 2668 | 3 | 1826 | 220 | 59.1 | 178 | 224.9 | 382.2 | 3465 | 1260 |
| github-login | 1024x768 | 585 | 2340 | 0 | 149 | 0 | 3.4 | 0.2 | 0.3 | 328 | 768 | 257 |
| gridbyexample | 1024x768 | 629 | 2119 | 0 | 525 | 8 | 14 | 0.6 | 5.3 | 138.7 | 11884 | 575 |
| dawn-collection | 1024x768 | 464 | 2084 | 3 | 423 | 345 | 19.5 | 101.8 | 189.3 | 234.2 | 2510 | 1926 |
| markdown-guide | 1024x768 | 380 | 1820 | 1 | 39 | 20 | 20.1 | 12.8 | 16.2 | 362.4 | 23203 | 1359 |
| craigslist-sites | 1024x768 | 702 | 1736 | 1 | 54 | 82 | 44.4 | 0.9 | 1.5 | 253.8 | 6374 | 2047 |
| rust-lang | 1024x768 | 993 | 1528 | 0 | 949 | 5 | 3.4 | 0.8 | 1.8 | 130.6 | 3664 | 242 |
| python-docs | 1024x768 | 360 | 1494 | 11 | 85 | 59 | 15.9 | 4.1 | 4.9 | 149.8 | 55144 | 10641 |
| debian | 1024x768 | 568 | 1260 | 0 | 6 | 2 | 24.7 | 1.8 | 8.1 | 133.5 | 1903 | 267 |
| paulgraham | 1024x768 | 497 | 1200 | 0 | 4 | 28 | 5.5 | 1.5 | 12.5 | 111.6 | 22749 | 821 |
| iana-root | 1024x768 | 559 | 1154 | 19 | 1678 | 287 | 35.7 | 16.1 | 19.4 | 352.8 | 60854 | 25455 |
| tailwind-docs | 1024x768 | 453 | 1136 | 2 | 621 | 26 | 8.9 | 2.3 | 4.7 | 202.7 | 3357 | 1056 |
| danluu | 1024x768 | 583 | 1108 | 0 | 3 | 4 | 4.6 | 0.7 | 1.8 | 104.7 | 7025 | 638 |
| bootstrap-docs | 1024x768 | 383 | 1094 | 1 | 64 | 65 | 24.3 | 1.7 | 2.3 | 143.6 | 5423 | 1092 |
| usagov | 1024x768 | 418 | 1041 | 0 | 2341 | 13 | 40 | 2.1 | 7.4 | 374.5 | 3684 | 457 |
| rust-book | 1024x768 | 374 | 993 | 0 | 424 | 4 | 73 | 89.5 | 121.3 | 160.2 | 3428 | 784 |
| openbsd-faq | 1024x768 | 674 | 984 | 0 | 2 | 7 | 4.8 | 0.8 | 1 | 101.1 | 4928 | 240 |
| hackernews | 1024x768 | 599 | 946 | 0 | 8 | 3 | 6.6 | 0.9 | 1.1 | 104.7 | 1217 | 762 |
| npr-text | 1024x768 | 764 | 900 | 0 | 0 | 1 | 4.2 | 0.7 | 0.8 | 100.3 | 2220 | 75 |
| govuk | 1024x768 | 353 | 855 | 1 | 123 | 14 | 5.8 | 0.7 | 2.1 | 132.9 | 4855 | 617 |
| rust-blog | 1024x768 | 401 | 838 | 1 | 522 | 20 | 8.4 | 1.2 | 1.5 | 129.1 | 29459 | 1787 |
| sqlite-docs | 1024x768 | 594 | 822 | 0 | 5 | 7 | 6.3 | 0.8 | 1.2 | 103.3 | 10863 | 399 |
| bootstrap-signin | 1024x768 | 352 | 792 | 0 | 12 | 0 | 2 | 0 | 0 | 142.9 | 768 | 71 |
| lobsters | 1024x768 | 368 | 681 | 0 | 13 | 6 | 7.6 | 0.8 | 1 | 104.9 | 1822 | 841 |
| cern | 1024x768 | 504 | 653 | 0 | 1 | 0 | 3.1 | 0 | 0 | 99.1 | 768 | 52 |
| css2-propidx | 1024x768 | 345 | 579 | 1 | 16 | 9 | 17 | 9.4 | 13.8 | 106.7 | 8058 | 1620 |
| example | 1024x768 | 379 | 560 | 0 | 0 | 0 | 6.9 | 0.2 | 0.3 | 100.5 | 812 | 22 |
| lite-cnn | 1024x768 | 218 | 365 | 1 | 5 | 3 | 5.7 | 0.9 | 1.1 | 103.3 | 3266 | 250 |

JSON with every field: `artifacts/perf/r13-after/report.json`.
