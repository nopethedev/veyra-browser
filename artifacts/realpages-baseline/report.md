# Real-page compatibility sweep

Generated 2026-12-06T16:08:40.572Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|
| Markdown Guide — Basic Syntax | 1024x768 | 10.22 | 23203 | 23267 | 0 / 1 | 0 | 0 | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 9.3 | 22186 | 22439 | 0 / 1 | 0 | 0 | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 6.68 | 7023 | 7026 | 0 / 0 | 0 | 0 | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 4.77 | 7023 | 7026 | 0 / 0 | 0 | 0 | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 3.68 | 2244 | 2220 | 0 / 0 | 0 | 0 | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 2.62 | 2244 | 2220 | 0 / 0 | 0 | 0 | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 2.74 | 3456 | 3466 | 2 / 0 | 0 | 2 | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Dawn demo store — product | 1440x900 | 3.18 | 3770 | 3781 | 2 / 0 | 0 | 2 | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 11.32 | 11910 | 11910 | 0 / 1 | 0 | 1 | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 10.96 | 7434 | 7434 | 0 / 1 | 0 | 1 | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1024x768 | 7.19 | 5427 | 5424 | 0 / 0 | 0 | 0 | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 5.82 | 4857 | 4854 | 0 / 0 | 0 | 0 | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1024x768 | 9.9 | 3227 | 3227 | 0 / 0 | 0 | 8 |  |
| CNN Lite — front page | 1440x900 | 7.13 | 3189 | 3189 | 0 / 0 | 0 | 8 |  |
| Wikipedia — Rust article | 1024x768 | 14.35 | 30227 | 37457 | 0 / 0 | 0 | 0 |  |
| Wikipedia — Rust article | 1440x900 | 10.55 | 32123 | 39132 | 0 / 0 | 0 | 0 |  |
| Hacker News — front page | 1024x768 | 9.75 | 1214 | 1233 | 0 / 0 | 0 | 0 |  |
| Hacker News — front page | 1440x900 | 7.01 | 1214 | 1233 | 0 / 0 | 0 | 0 |  |
| Lobsters — front page | 1024x768 | 15.85 | 1792 | 1796 | 0 / 0 | 0 | 0 |  |
| Lobsters — front page | 1440x900 | 11.27 | 1792 | 1796 | 0 / 0 | 0 | 0 |  |
| GOV.UK — home | 1024x768 | 8.41 | 4874 | 4856 | 0 / 0 | 0 | 0 |  |
| GOV.UK — home | 1440x900 | 6.04 | 4923 | 4905 | 0 / 0 | 0 | 0 |  |
| USA.gov — home | 1024x768 | 46.79 | 3837 | 3616 | 2 / 0 | 0 | 0 |  |
| USA.gov — home | 1440x900 | 46.18 | 3281 | 3080 | 2 / 0 | 0 | 0 |  |
| Rust Book — chapter (mdBook) | 1024x768 | 9.78 | 3512 | 3429 | 1 / 0 | 0 | 0 |  |
| Rust Book — chapter (mdBook) | 1440x900 | 7.87 | 3423 | 3340 | 1 / 0 | 0 | 0 |  |
| MDN — <table> element | 1024x768 | 9.4 | 26634 | 23236 | 0 / 0 | 0 | 0 |  |
| MDN — <table> element | 1440x900 | 7.06 | 26117 | 23232 | 0 / 0 | 0 | 0 |  |
| Python docs — datetime | 1024x768 | 14.2 | 55075 | 60320 | 0 / 0 | 0 | 0 |  |
| Python docs — datetime | 1440x900 | 11.61 | 52698 | 53377 | 0 / 0 | 0 | 0 |  |
| Dawn demo store — collection | 1024x768 | 4.23 | 2356 | 2536 | 1 / 0 | 0 | 2 |  |
| Dawn demo store — collection | 1440x900 | 3.63 | 2508 | 2712 | 1 / 0 | 0 | 2 |  |
| GitHub — sign in | 1024x768 | 1.86 | 768 | 768 | 0 / 0 | 0 | 0 |  |
| GitHub — sign in | 1440x900 | 1.13 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| Bootstrap example — sign in | 1024x768 | 0.64 | 768 | 768 | 0 / 0 | 0 | 0 |  |
| Bootstrap example — sign in | 1440x900 | 0.28 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| example.com | 1024x768 | 3.91 | 812 | 813 | 0 / 0 | 0 | 0 |  |
| example.com | 1440x900 | 2.51 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| CERN — the first web page | 1024x768 | 10.04 | 768 | 768 | 0 / 0 | 0 | 0 |  |
| CERN — the first web page | 1440x900 | 6.15 | 900 | 900 | 0 / 0 | 0 | 0 |  |
| W3C CSS2 — property index | 1024x768 | 17.93 | 7919 | 7571 | 0 / 0 | 0 | 0 |  |
| W3C CSS2 — property index | 1440x900 | 20.11 | 5430 | 5589 | 0 / 0 | 0 | 0 |  |
| IANA — root zone database | 1024x768 | 8.08 | 59389 | 56429 | 0 / 0 | 0 | 0 |  |
| IANA — root zone database | 1440x900 | 5.88 | 59389 | 56407 | 0 / 0 | 0 | 0 |  |
| Void Hosting — dashboard | 1024x768 | 11.05 | 789 | 768 | 0 / 0 | 0 | 1 |  |
| Void Hosting — dashboard | 1440x900 | 8.37 | 900 | 900 | 0 / 0 | 0 | 1 |  |
| craigslist — site list | 1024x768 | 11.06 | 6344 | 6375 | 0 / 0 | 0 | 3 |  |
| craigslist — site list | 1440x900 | 8.84 | 6344 | 6375 | 0 / 0 | 0 | 3 |  |
| rust-lang.org — home | 1024x768 | 7.58 | 3743 | 3731 | 0 / 0 | 0 | 0 |  |
| rust-lang.org — home | 1440x900 | 5.33 | 3490 | 3478 | 0 / 0 | 0 | 0 |  |
| Rust blog — index | 1024x768 | 5.56 | 29478 | 29484 | 0 / 0 | 0 | 0 |  |
| Rust blog — index | 1440x900 | 3.91 | 29382 | 29388 | 0 / 0 | 0 | 0 |  |
| Tailwind CSS — installation | 1024x768 | 9.64 | 3379 | 3358 | 0 / 0 | 0 | 0 |  |
| Tailwind CSS — installation | 1440x900 | 9.21 | 2547 | 2498 | 0 / 0 | 0 | 0 |  |
| OpenBSD — FAQ | 1024x768 | 11.98 | 4871 | 4957 | 0 / 0 | 0 | 0 |  |
| OpenBSD — FAQ | 1440x900 | 9.37 | 4491 | 4577 | 0 / 0 | 0 | 0 |  |
| Paul Graham — essay | 1024x768 | 10.34 | 22733 | 22749 | 0 / 0 | 0 | 0 |  |
| Paul Graham — essay | 1440x900 | 7.36 | 22733 | 22749 | 0 / 0 | 0 | 0 |  |
| Debian — home | 1024x768 | 29.78 | 1958 | 2060 | 0 / 0 | 0 | 0 |  |
| Debian — home | 1440x900 | 27.79 | 2079 | 2166 | 0 / 0 | 0 | 0 |  |
| SQLite — datatypes | 1024x768 | 17.5 | 10574 | 11002 | 0 / 0 | 0 | 0 |  |
| SQLite — datatypes | 1440x900 | 14.24 | 9206 | 9584 | 0 / 0 | 0 | 0 |  |

JSON with every error message, request failure and diff region: `report.json`.
