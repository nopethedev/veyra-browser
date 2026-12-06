# Real-page compatibility sweep

Generated 2026-12-06T11:37:47.717Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|
| Markdown Guide — Basic Syntax | 1024x768 | 11.63 | 23203 | 22748 | 0 / 1 | 0 | 0 | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 8.98 | 22186 | 21860 | 0 / 1 | 0 | 0 | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 10.91 | 7023 | 7026 | 0 / 0 | 0 | 0 | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 7.78 | 7023 | 7026 | 0 / 0 | 0 | 0 | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 8.32 | 2244 | 2222 | 0 / 0 | 0 | 0 | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 5.92 | 2244 | 2222 | 0 / 0 | 0 | 0 | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 2.73 | 3456 | 3466 | 3 / 0 | 0 | 0 | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Dawn demo store — product | 1440x900 | 3.18 | 3770 | 3781 | 3 / 0 | 0 | 0 | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 12.88 | 11910 | 11910 | 0 / 1 | 0 | 0 | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 12.94 | 7434 | 7434 | 0 / 1 | 0 | 0 | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1024x768 | 9.54 | 5427 | 5400 | 0 / 0 | 0 | 0 | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 8.42 | 4857 | 4830 | 0 / 0 | 0 | 0 | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1024x768 | 27.89 | 3228 | 3719 | 0 / 0 | 0 | 0 |  |
| CNN Lite — front page | 1440x900 | 26.32 | 3190 | 3875 | 0 / 0 | 0 | 0 |  |
| Wikipedia — Rust article | 1024x768 | 18.22 | 30841 | 30960 | 0 / 0 | 0 | 0 |  |
| Wikipedia — Rust article | 1440x900 | 11.95 | 31530 | 32187 | 0 / 1 | 0 | 0 |  |
| Hacker News — front page | 1024x768 | 11.82 | 1214 | 1007 | 0 / 0 | 0 | 0 |  |
| Hacker News — front page | 1440x900 | 8.51 | 1214 | 1007 | 0 / 0 | 0 | 0 |  |
| Lobsters — front page | 1024x768 | 15.33 | 1768 | 1777 | 0 / 0 | 0 | 0 |  |
| Lobsters — front page | 1440x900 | 10.9 | 1768 | 1777 | 0 / 0 | 0 | 0 |  |
| GOV.UK — home | 1024x768 | 17.53 | 4874 | 2410 | 0 / 0 | 0 | 0 |  |
| GOV.UK — home | 1440x900 | 15.94 | 4923 | 2459 | 0 / 0 | 0 | 0 |  |
| USA.gov — home | 1024x768 | — | 3829 | — | 0 / 0 | 0 | 0 |  |
| USA.gov — home | 1440x900 | — | 3262 | — | 0 / 0 | 0 | 0 |  |
| Rust Book — chapter (mdBook) | 1024x768 | 18.18 | 3512 | 3459 | 1 / 0 | 0 | 0 |  |
| Rust Book — chapter (mdBook) | 1440x900 | 14.02 | 3423 | 3370 | 1 / 0 | 0 | 0 |  |
| MDN — <table> element | 1024x768 | 9.27 | 26802 | 22936 | 1 / 0 | 0 | 0 |  |
| MDN — <table> element | 1440x900 | 7.13 | 26288 | 22932 | 1 / 0 | 0 | 0 |  |
| Python docs — datetime | 1024x768 | 14.41 | 55075 | 59382 | 0 / 0 | 0 | 0 |  |
| Python docs — datetime | 1440x900 | 12.03 | 52698 | 52439 | 0 / 0 | 0 | 0 |  |
| Dawn demo store — collection | 1024x768 | 4.25 | 2356 | 2536 | 2 / 0 | 0 | 0 |  |
| Dawn demo store — collection | 1440x900 | 3.63 | 2508 | 2712 | 2 / 0 | 0 | 0 |  |
| GitHub — sign in | 1024x768 | 3.38 | 768 | 768 | 0 / 0 | 0 | 0 |  |
| GitHub — sign in | 1440x900 | 2.05 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| Bootstrap example — sign in | 1024x768 | 5.08 | 768 | 768 | 0 / 0 | 0 | 0 |  |
| Bootstrap example — sign in | 1440x900 | 3.2 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| example.com | 1024x768 | 3.9 | 812 | 813 | 0 / 0 | 0 | 0 |  |
| example.com | 1440x900 | 2.51 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| CERN — the first web page | 1024x768 | 10.5 | 768 | 768 | 0 / 0 | 0 | 0 |  |
| CERN — the first web page | 1440x900 | 6.43 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| W3C CSS2 — property index | 1024x768 | 13.31 | 7919 | 7375 | 0 / 0 | 0 | 0 |  |
| W3C CSS2 — property index | 1440x900 | 14.55 | 5430 | 5297 | 0 / 0 | 0 | 0 |  |
| IANA — root zone database | 1024x768 | 4.2 | 59389 | 120671 | 0 / 0 | 0 | 0 |  |
| IANA — root zone database | 1440x900 | — | 59389 | 120648 | 0 / 0 | 0 | 0 |  |
| Void Hosting — dashboard | 1024x768 | 13.7 | 789 | 768 | 0 / 0 | 0 | 0 |  |
| Void Hosting — dashboard | 1440x900 | 9.83 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| craigslist — site list | 1024x768 | 9.19 | 6344 | 6633 | 0 / 0 | 0 | 0 |  |
| craigslist — site list | 1440x900 | 7.22 | 6344 | 6633 | 0 / 0 | 0 | 0 |  |
| rust-lang.org — home | 1024x768 | 53.78 | 3703 | 4082 | 0 / 0 | 0 | 0 |  |
| rust-lang.org — home | 1440x900 | 51.36 | 3490 | 3817 | 0 / 0 | 0 | 0 |  |
| Rust blog — index | 1024x768 | 10.31 | 29478 | 29491 | 0 / 0 | 0 | 0 |  |
| Rust blog — index | 1440x900 | 7.64 | 29382 | 29395 | 0 / 0 | 0 | 0 |  |
| Tailwind CSS — installation | 1024x768 | 18.31 | 3379 | 5265 | 0 / 0 | 0 | 0 |  |
| Tailwind CSS — installation | 1440x900 | 4.98 | 2547 | 5265 | 0 / 0 | 0 | 0 |  |
| OpenBSD — FAQ | 1024x768 | 16.69 | 4890 | 4843 | 0 / 0 | 0 | 0 |  |
| OpenBSD — FAQ | 1440x900 | 13.14 | 4491 | 4463 | 0 / 0 | 0 | 0 |  |
| Paul Graham — essay | 1024x768 | 12.24 | 22703 | 24677 | 0 / 0 | 0 | 0 |  |
| Paul Graham — essay | 1440x900 | 8.7 | 22703 | 24677 | 0 / 0 | 0 | 0 |  |
| Debian — home | 1024x768 | 25.1 | 1958 | 2426 | 0 / 0 | 0 | 0 |  |
| Debian — home | 1440x900 | 25.21 | 2079 | 2390 | 0 / 0 | 0 | 0 |  |
| SQLite — datatypes | 1024x768 | 17.29 | 10574 | 10778 | 0 / 0 | 0 | 0 |  |
| SQLite — datatypes | 1440x900 | 14.16 | 9206 | 9391 | 0 / 0 | 0 | 0 |  |

JSON with every error message, request failure and diff region: `report.json`.
