# Real-page compatibility sweep

Generated 2026-12-08T17:10:53.839Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| text-rasterisation | 58 | 10,021,871 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+50) |
| advance-width | 56 | 15,479,375 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+48) |
| genuine-size-mismatch | 52 | 18,986,976 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+44) |
| line-wrap-breakpoint | 50 | 6,574,693 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, gridbyexample@1024 … (+42) |
| extra-text | 49 | 5,521,018 | markdown-guide@1024, markdown-guide@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440 … (+41) |
| missing-text | 46 | 8,725,491 | markdown-guide@1024, markdown-guide@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440 … (+38) |
| wrong-image-icon | 44 | 1,236,255 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, gridbyexample@1024, gridbyexample@1440 … (+36) |
| block-offset | 22 | 951,562 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, bootstrap-docs@1024, bootstrap-docs@1440, govuk@1024, govuk@1440 … (+14) |
| extra-content | 18 | 120,967 | markdown-guide@1024, markdown-guide@1440, gridbyexample@1024, gridbyexample@1440, bootstrap-docs@1440, govuk@1024, usagov@1024, mdn-table@1024 … (+10) |
| missing-content | 15 | 182,856 | gridbyexample@1440, bootstrap-docs@1024, govuk@1024, govuk@1440, usagov@1024, usagov@1440, rust-book@1024, mdn-table@1024 … (+7) |
| colour-background | 6 | 434,541 | lobsters@1024, lobsters@1440, python-docs@1024, python-docs@1440, rust-lang@1024, rust-lang@1440 |
| text-vertical-shift | 4 | 48,525 | markdown-guide@1440, bootstrap-docs@1024, bootstrap-docs@1440, sqlite-docs@1024 |
| font-fallback | 2 | 54 | iana-root@1024, iana-root@1440 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| advance-width | 27 | markdown-guide@1024, danluu@1024, danluu@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440, hackernews@1024 … (+19) |
| text-rasterisation | 19 | markdown-guide@1440, npr-text@1024, npr-text@1440, bootstrap-docs@1024, govuk@1024, govuk@1440, dawn-collection@1440, github-login@1024 … (+11) |
| genuine-size-mismatch | 8 | bootstrap-docs@1440, rust-book@1024, rust-book@1440, python-docs@1024, python-docs@1440, cern@1024, iana-root@1024, iana-root@1440 |
| line-wrap-breakpoint | 4 | lobsters@1024, lobsters@1440, sqlite-docs@1024, sqlite-docs@1440 |
| font-fallback | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| Markdown Guide — Basic Syntax | 1024x768 | 5.91 | 23203 | 23203 | 0 / 1 | 0 | 0 | advance-width (25%) | 24–22464px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 5.09 | 22186 | 22207 | 0 / 1 | 0 | 0 | text-rasterisation (24%) | 240–21840px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 8.84 | 7023 | 7025 | 0 / 0 | 0 | 0 | advance-width (47%) | 24–6912px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 6.3 | 7023 | 7025 | 0 / 0 | 0 | 0 | advance-width (47%) | 24–6912px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 3.68 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 2.62 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 2.95 | 3456 | 3465 | 2 / 0 | 0 | 0 | advance-width (46%) | 192–1032px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Dawn demo store — product | 1440x900 | 3.34 | 3770 | 3780 | 2 / 0 | 0 | 0 | advance-width (50%) | 192–816px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 19.9 | 11910 | 11884 | 0 / 1 | 0 | 0 | advance-width (43%) | 120–11808px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 19.92 | 7434 | 7408 | 0 / 1 | 0 | 0 | advance-width (45%) | 120–7320px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1024x768 | 6.57 | 5427 | 5423 | 0 / 0 | 0 | 0 | block-offset (45%) | 1920–5184px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 5.53 | 4857 | 4853 | 0 / 0 | 0 | 0 | block-offset (31%) | 1752–4728px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1024x768 | 20.2 | 3266 | 3266 | 0 / 0 | 0 | 0 | advance-width (74%) | 96–3048px |  |
| CNN Lite — front page | 1440x900 | 14.29 | 3190 | 3190 | 0 / 0 | 0 | 0 | advance-width (92%) | 96–3024px |  |
| Hacker News — front page | 1024x768 | 9.59 | 1210 | 1217 | 0 / 0 | 0 | 0 | advance-width (49%) | 48–1104px |  |
| Hacker News — front page | 1440x900 | 6.89 | 1210 | 1217 | 0 / 0 | 0 | 0 | advance-width (48%) | 48–1104px |  |
| Lobsters — front page | 1024x768 | 15.87 | 1816 | 1869 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (56%) | 72–1536px |  |
| Lobsters — front page | 1440x900 | 11.29 | 1816 | 1869 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (56%) | 72–1536px |  |
| GOV.UK — home | 1024x768 | 9.11 | 4874 | 4855 | 0 / 0 | 0 | 0 | text-rasterisation (36%) | 24–4560px |  |
| GOV.UK — home | 1440x900 | 6.57 | 4923 | 4904 | 0 / 0 | 0 | 0 | text-rasterisation (31%) | 24–4608px |  |
| USA.gov — home | 1024x768 | 45.68 | 3829 | 3615 | 2 / 0 | 0 | 0 | missing-text (35%) | 192–3792px |  |
| USA.gov — home | 1440x900 | 44.74 | 3262 | 3079 | 2 / 0 | 0 | 0 | missing-text (33%) | 192–3240px |  |
| Rust Book — chapter (mdBook) | 1024x768 | 10.98 | 3512 | 3428 | 1 / 0 | 0 | 0 | genuine-size-mismatch (31%) | 0–3144px |  |
| Rust Book — chapter (mdBook) | 1440x900 | 8.76 | 3423 | 3323 | 1 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 0–3144px |  |
| MDN — <table> element | 1024x768 | 9.19 | 26802 | 25550 | 0 / 0 | 0 | 0 | missing-text (25%) | 504–26784px |  |
| MDN — <table> element | 1440x900 | 7.03 | 26288 | 25009 | 0 / 0 | 0 | 0 | missing-text (30%) | 744–26280px |  |
| Python docs — datetime | 1024x768 | 12.58 | 55075 | 55144 | 0 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 48–55080px |  |
| Python docs — datetime | 1440x900 | 10.07 | 52698 | 52672 | 0 / 0 | 0 | 0 | genuine-size-mismatch (32%) | 48–52560px |  |
| Dawn demo store — collection | 1024x768 | 4.54 | 2356 | 2510 | 1 / 0 | 0 | 0 | missing-text (67%) | 144–1656px |  |
| Dawn demo store — collection | 1440x900 | 3.83 | 2508 | 2686 | 1 / 0 | 0 | 0 | missing-text (85%) | 144–1800px |  |
| GitHub — sign in | 1024x768 | 1.77 | 768 | 768 | 0 / 0 | 0 | 0 | text-rasterisation (42%) | 96–744px |  |
| GitHub — sign in | 1440x900 | 1.07 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (48%) | 96–888px |  |
| Bootstrap example — sign in | 1024x768 | 0.39 | 768 | 768 | 0 / 0 | 0 | 0 | text-rasterisation (63%) | 168–768px |  |
| Bootstrap example — sign in | 1440x900 | 0.22 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (69%) | 240–888px |  |
| example.com | 1024x768 | 3.76 | 812 | 812 | 0 / 0 | 0 | 0 | text-rasterisation (46%) | 144–792px |  |
| example.com | 1440x900 | 2.41 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (57%) | 168–816px |  |
| CERN — the first web page | 1024x768 | 10.48 | 768 | 768 | 0 / 0 | 0 | 0 | genuine-size-mismatch (46%) | 24–552px |  |
| CERN — the first web page | 1440x900 | 6.43 | 900 | 900 | 0 / 0 | 0 | 0 | advance-width (31%) | 48–480px |  |
| W3C CSS2 — property index | 1024x768 | 18.04 | 7919 | 8058 | 0 / 0 | 0 | 0 | text-rasterisation (95%) | 0–7584px |  |
| W3C CSS2 — property index | 1440x900 | 20.12 | 5430 | 5474 | 0 / 0 | 0 | 0 | text-rasterisation (94%) | 0–5088px |  |
| IANA — root zone database | 1024x768 | 8.74 | 59389 | 59258 | 0 / 0 | 0 | 0 | genuine-size-mismatch (73%) | 144–59208px |  |
| IANA — root zone database | 1440x900 | 6.3 | 59389 | 59258 | 0 / 0 | 0 | 0 | genuine-size-mismatch (72%) | 144–59208px |  |
| Void Hosting — dashboard | 1024x768 | 10.94 | 789 | 768 | 0 / 0 | 0 | 0 | advance-width (42%) | 144–576px |  |
| Void Hosting — dashboard | 1440x900 | 8.33 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (36%) | 48–552px |  |
| craigslist — site list | 1024x768 | 11.28 | 6344 | 6374 | 0 / 0 | 0 | 0 | advance-width (38%) | 24–6240px |  |
| craigslist — site list | 1440x900 | 8.84 | 6344 | 6374 | 0 / 0 | 0 | 0 | advance-width (36%) | 24–6240px |  |
| rust-lang.org — home | 1024x768 | 19.47 | 3703 | 3731 | 0 / 0 | 0 | 0 | advance-width (19%) | 432–3672px |  |
| rust-lang.org — home | 1440x900 | 5.7 | 3490 | 3478 | 0 / 0 | 0 | 0 | advance-width (51%) | 240–2880px |  |
| Rust blog — index | 1024x768 | 3.91 | 29478 | 29478 | 0 / 0 | 0 | 0 | text-rasterisation (75%) | 24–29352px |  |
| Rust blog — index | 1440x900 | 3.15 | 29382 | 29382 | 0 / 0 | 0 | 0 | text-rasterisation (75%) | 24–29256px |  |
| Tailwind CSS — installation | 1024x768 | 9.96 | 3379 | 3357 | 0 / 0 | 0 | 0 | text-rasterisation (35%) | 936–3024px |  |
| Tailwind CSS — installation | 1440x900 | 9.34 | 2547 | 2497 | 0 / 0 | 0 | 0 | advance-width (28%) | 0–2160px |  |
| OpenBSD — FAQ | 1024x768 | 14.06 | 4890 | 4928 | 0 / 0 | 0 | 0 | advance-width (45%) | 0–4872px |  |
| OpenBSD — FAQ | 1440x900 | 11.09 | 4491 | 4548 | 0 / 0 | 0 | 0 | advance-width (45%) | 0–4464px |  |
| Paul Graham — essay | 1024x768 | 11.67 | 22703 | 22749 | 0 / 0 | 0 | 0 | advance-width (32%) | 144–22632px |  |
| Paul Graham — essay | 1440x900 | 8.3 | 22703 | 22749 | 0 / 0 | 0 | 0 | advance-width (32%) | 144–22632px |  |
| Debian — home | 1024x768 | 13.57 | 1958 | 1903 | 0 / 0 | 0 | 0 | advance-width (50%) | 0–1872px |  |
| Debian — home | 1440x900 | 15.52 | 2079 | 2019 | 0 / 0 | 0 | 0 | advance-width (60%) | 0–1608px |  |
| SQLite — datatypes | 1024x768 | 17.59 | 10593 | 10863 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (41%) | 96–10560px |  |
| SQLite — datatypes | 1440x900 | 14.29 | 9225 | 9444 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (33%) | 96–9072px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
