# Veyra performance sweep

Generated 2026-12-08T14:28:33.862Z from build `a5c1895-dirty`. One fresh Veyra process per page through examples/perf_page. fetch_ms = navigation to document bytes; dcl_ms = bytes to DOMContentLoaded (engine); parse_ms = HTML tokenizer/tree builder; style_ms and layout_ms are cumulative across rebuilds; first_paint_ms = full viewport rasterisation; frame_* = per-frame timers + one 120 px wheel notch + repaint while bouncing top<->bottom, 48 frames. Scroll jank is frame_p95_ms.

Settings: wait 6000 ms, 48 scroll frames, 1 run(s) per page (minimum kept), page set `wide`.

| viewport | pages | median DCL | median parse | median style+layout | median first paint | median frame p95 | median peak RSS |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1024x768 | 30 | 1411 ms | 0 ms | 126 ms | 29.7 ms | 1.9 ms | 128.4 MB |

| page | viewport | fetch | DCL | parse | style | layout | first paint | frame p50 | frame p95 | peak RSS | document | elements |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| mdn-table | 1024x768 | 233 | 6450 | 3 | 1008 | 45 | 1238.2 | 3.1 | 4.2 | 292.1 | 25550 | 2145 |
| gridbyexample | 1024x768 | 722 | 6411 | 0 | 692 | 7 | 2263.3 | 2.5 | 2664.7 | 270.1 | 11884 | 575 |
| dawn-product | 1024x768 | 462 | 4995 | 2 | 116 | 118 | 852.9 | 1865 | 2591.4 | 368.7 | 3465 | 1260 |
| dawn-collection | 1024x768 | 643 | 4807 | 3 | 151 | 283 | 963.8 | 93.4 | 137.5 | 231.5 | 2510 | 1926 |
| debian | 1024x768 | 463 | 3798 | 0 | 10 | 5 | 688.3 | 2 | 7.7 | 127 | 1903 | 267 |
| markdown-guide | 1024x768 | 394 | 3726 | 1 | 35 | 139 | 18.3 | 13.6 | 33 | 362.9 | 23203 | 1359 |
| voidhosting | 1024x768 | 1185 | 2888 | 0 | 414 | 0 | 41.1 | 0 | 0 | 117.5 | 768 | 94 |
| github-login | 1024x768 | 450 | 2065 | 0 | 134 | 0 | 2.8 | 0.1 | 0.2 | 325.4 | 768 | 257 |
| bootstrap-docs | 1024x768 | 308 | 1851 | 1 | 15 | 49 | 15.9 | 1.3 | 1.6 | 142.7 | 5423 | 1092 |
| python-docs | 1024x768 | 372 | 1808 | 10 | 71 | 47 | 11.5 | 4.8 | 5.5 | 148.3 | 55144 | 10641 |
| rust-lang | 1024x768 | 839 | 1790 | 0 | 699 | 4 | 4.3 | 0.7 | 2.1 | 123.4 | 3731 | 242 |
| paulgraham | 1024x768 | 552 | 1654 | 0 | 3 | 23 | 95.2 | 8.8 | 9.7 | 111 | 22749 | 821 |
| usagov | 1024x768 | 340 | 1590 | 0 | 2443 | 26 | 141.6 | 1.8 | 8.1 | 1119.8 | 3615 | 466 |
| iana-root | 1024x768 | 412 | 1570 | 27 | 1250 | 249 | 94.7 | 15.9 | 18.6 | 434.9 | 59258 | 23240 |
| tailwind-docs | 1024x768 | 547 | 1564 | 2 | 629 | 25 | 6 | 1.9 | 3.4 | 201.5 | 3357 | 1056 |
| rust-book | 1024x768 | 350 | 1258 | 0 | 464 | 3 | 65.8 | 66.3 | 73.5 | 158.6 | 3428 | 784 |
| openbsd-faq | 1024x768 | 897 | 1202 | 0 | 2 | 3 | 4.1 | 0.6 | 0.8 | 100.5 | 4928 | 240 |
| bootstrap-signin | 1024x768 | 519 | 1035 | 0 | 7 | 0 | 2.2 | 0 | 0 | 129.7 | 768 | 71 |
| rust-blog | 1024x768 | 354 | 1033 | 1 | 689 | 19 | 5.6 | 1.3 | 1.5 | 124.4 | 29478 | 1787 |
| danluu | 1024x768 | 477 | 955 | 0 | 3 | 4 | 4.5 | 0.4 | 0.6 | 104.2 | 7025 | 638 |
| hackernews | 1024x768 | 309 | 907 | 0 | 8 | 3 | 101.3 | 0.8 | 0.9 | 105 | 1217 | 762 |
| craigslist-sites | 1024x768 | 358 | 901 | 1 | 53 | 101 | 1365.9 | 1.2 | 49.7 | 262 | 6374 | 2047 |
| govuk | 1024x768 | 350 | 817 | 0 | 126 | 8 | 117.8 | 0.6 | 1.1 | 132.1 | 4855 | 617 |
| sqlite-docs | 1024x768 | 461 | 756 | 0 | 4 | 7 | 6.7 | 0.8 | 1.2 | 102.8 | 10863 | 399 |
| npr-text | 1024x768 | 593 | 737 | 0 | 0 | 2 | 3.5 | 0.5 | 0.6 | 100 | 2220 | 75 |
| lobsters | 1024x768 | 440 | 698 | 1 | 12 | 5 | 679.3 | 0.9 | 1.3 | 105.7 | 1817 | 834 |
| cern | 1024x768 | 515 | 672 | 0 | 0 | 0 | 3 | 0 | 0 | 98.9 | 768 | 52 |
| css2-propidx | 1024x768 | 369 | 597 | 0 | 14 | 8 | 62.4 | 9.1 | 10.3 | 106 | 8058 | 1620 |
| lite-cnn | 1024x768 | 450 | 585 | 0 | 5 | 3 | 4.9 | 0.6 | 0.7 | 103.1 | 3266 | 250 |
| example | 1024x768 | 355 | 536 | 0 | 0 | 0 | 6.4 | 0.2 | 0.3 | 100.1 | 812 | 22 |

JSON with every field: `artifacts/perf/r13-base/report.json`.
