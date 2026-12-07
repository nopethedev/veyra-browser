# Real-page compatibility sweep

Generated 2026-12-07T06:28:15.052Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| text-rasterisation | 60 | 10,186,391 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+52) |
| advance-width | 59 | 17,736,291 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+51) |
| genuine-size-mismatch | 54 | 21,993,994 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+46) |
| line-wrap-breakpoint | 51 | 10,599,116 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+43) |
| missing-text | 51 | 8,656,839 | markdown-guide@1024, markdown-guide@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440 … (+43) |
| extra-text | 51 | 6,392,866 | markdown-guide@1024, markdown-guide@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440 … (+43) |
| wrong-image-icon | 45 | 1,319,311 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, gridbyexample@1024, gridbyexample@1440 … (+37) |
| block-offset | 23 | 716,457 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, bootstrap-docs@1024, bootstrap-docs@1440, govuk@1024, govuk@1440 … (+15) |
| missing-content | 16 | 168,306 | markdown-guide@1024, markdown-guide@1440, bootstrap-docs@1024, wikipedia@1024, wikipedia@1440, govuk@1024, govuk@1440, usagov@1024 … (+8) |
| extra-content | 16 | 85,945 | markdown-guide@1024, markdown-guide@1440, bootstrap-docs@1440, wikipedia@1440, govuk@1024, usagov@1024, mdn-table@1024, mdn-table@1440 … (+8) |
| text-vertical-shift | 5 | 40,955 | markdown-guide@1440, bootstrap-docs@1024, bootstrap-docs@1440, debian@1440, sqlite-docs@1024 |
| colour-background | 4 | 461,953 | python-docs@1024, python-docs@1440, rust-lang@1024, rust-lang@1440 |
| font-fallback | 2 | 54 | iana-root@1024, iana-root@1440 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| advance-width | 28 | markdown-guide@1024, danluu@1024, danluu@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440, hackernews@1024 … (+20) |
| text-rasterisation | 16 | npr-text@1024, npr-text@1440, bootstrap-docs@1024, govuk@1024, govuk@1440, github-login@1024, bootstrap-signin@1024, bootstrap-signin@1440 … (+8) |
| genuine-size-mismatch | 10 | markdown-guide@1440, bootstrap-docs@1440, rust-book@1024, rust-book@1440, python-docs@1440, dawn-collection@1024, dawn-collection@1440, cern@1024 … (+2) |
| line-wrap-breakpoint | 6 | wikipedia@1024, wikipedia@1440, lobsters@1024, lobsters@1440, sqlite-docs@1024, sqlite-docs@1440 |
| font-fallback | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| Markdown Guide — Basic Syntax | 1024x768 | 7.76 | 23203 | 23156 | 0 / 1 | 0 | 1 | advance-width (22%) | 24–22248px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 8.7 | 22186 | 22328 | 0 / 1 | 0 | 1 | genuine-size-mismatch (26%) | 216–22128px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 8.84 | 7023 | 7026 | 0 / 0 | 0 | 0 | advance-width (47%) | 24–6912px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 6.3 | 7023 | 7026 | 0 / 0 | 0 | 0 | advance-width (47%) | 24–6912px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 3.68 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 2.62 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 2.95 | 3456 | 3466 | 2 / 0 | 0 | 2 | advance-width (49%) | 192–1032px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Dawn demo store — product | 1440x900 | 3.34 | 3770 | 3780 | 2 / 0 | 0 | 2 | advance-width (48%) | 192–864px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 12.89 | 11910 | 11910 | 0 / 1 | 0 | 1 | advance-width (67%) | 144–11880px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 12.95 | 7434 | 7434 | 0 / 1 | 0 | 1 | advance-width (71%) | 144–7416px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1024x768 | 6.64 | 5427 | 5424 | 0 / 0 | 0 | 0 | block-offset (45%) | 1920–5184px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 5.58 | 4857 | 4854 | 0 / 0 | 0 | 0 | block-offset (31%) | 1752–4728px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1024x768 | 9.89 | 3247 | 3247 | 0 / 0 | 0 | 8 | advance-width (92%) | 120–3072px |  |
| CNN Lite — front page | 1440x900 | 7.16 | 3190 | 3190 | 0 / 0 | 0 | 8 | advance-width (91%) | 120–2976px |  |
| Wikipedia — Rust article | 1024x768 | 17.42 | 30227 | 29865 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (33%) | 120–29688px |  |
| Wikipedia — Rust article | 1440x900 | 12.04 | 31530 | 31051 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (37%) | 120–30864px |  |
| Hacker News — front page | 1024x768 | 8.65 | 1214 | 1233 | 0 / 0 | 0 | 0 | advance-width (36%) | 48–1008px |  |
| Hacker News — front page | 1440x900 | 6.22 | 1214 | 1233 | 0 / 0 | 0 | 0 | advance-width (38%) | 48–1008px |  |
| Lobsters — front page | 1024x768 | 16.19 | 1792 | 1798 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (55%) | 72–1680px |  |
| Lobsters — front page | 1440x900 | 11.52 | 1792 | 1798 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (55%) | 72–1680px |  |
| GOV.UK — home | 1024x768 | 9.13 | 4874 | 4856 | 0 / 0 | 0 | 0 | text-rasterisation (35%) | 24–4560px |  |
| GOV.UK — home | 1440x900 | 6.58 | 4923 | 4905 | 0 / 0 | 0 | 0 | text-rasterisation (30%) | 24–4608px |  |
| USA.gov — home | 1024x768 | 43.49 | 3759 | 3615 | 2 / 0 | 0 | 0 | missing-text (36%) | 192–3744px |  |
| USA.gov — home | 1440x900 | 44.37 | 3262 | 3080 | 2 / 0 | 0 | 0 | missing-text (38%) | 192–3240px |  |
| Rust Book — chapter (mdBook) | 1024x768 | 11.1 | 3512 | 3429 | 1 / 0 | 0 | 0 | genuine-size-mismatch (31%) | 0–3144px |  |
| Rust Book — chapter (mdBook) | 1440x900 | 8.85 | 3423 | 3324 | 1 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 0–3144px |  |
| MDN — <table> element | 1024x768 | 9.03 | 26802 | 25550 | 0 / 0 | 0 | 0 | missing-text (26%) | 0–26784px |  |
| MDN — <table> element | 1440x900 | 7.02 | 26288 | 25010 | 0 / 0 | 0 | 0 | missing-text (27%) | 744–26280px |  |
| Python docs — datetime | 1024x768 | 13.11 | 55075 | 55119 | 0 / 0 | 0 | 0 | advance-width (32%) | 24–54528px |  |
| Python docs — datetime | 1440x900 | 9.98 | 52698 | 52672 | 0 / 0 | 0 | 0 | genuine-size-mismatch (32%) | 48–52560px |  |
| Dawn demo store — collection | 1024x768 | 4.53 | 2356 | 2522 | 1 / 0 | 0 | 2 | missing-text (73%) | 144–1656px |  |
| Dawn demo store — collection | 1440x900 | 3.82 | 2508 | 2698 | 1 / 0 | 0 | 2 | missing-text (82%) | 144–1800px |  |
| GitHub — sign in | 1024x768 | 1.86 | 768 | 768 | 0 / 0 | 0 | 0 | missing-text (35%) | 48–768px |  |
| GitHub — sign in | 1440x900 | 1.13 | 900 | 900 | 0 / 0 | 0 | 0 | missing-text (29%) | 48–600px |  |
| Bootstrap example — sign in | 1024x768 | 0.49 | 768 | 768 | 0 / 0 | 0 | 0 | text-rasterisation (44%) | 168–576px |  |
| Bootstrap example — sign in | 1440x900 | 0.28 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (47%) | 240–648px |  |
| example.com | 1024x768 | 3.76 | 812 | 813 | 0 / 0 | 0 | 0 | text-rasterisation (46%) | 144–792px |  |
| example.com | 1440x900 | 2.41 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (57%) | 168–816px |  |
| CERN — the first web page | 1024x768 | 10.48 | 768 | 768 | 0 / 0 | 0 | 0 | genuine-size-mismatch (46%) | 24–552px |  |
| CERN — the first web page | 1440x900 | 6.43 | 900 | 900 | 0 / 0 | 0 | 0 | advance-width (31%) | 48–480px |  |
| W3C CSS2 — property index | 1024x768 | 18 | 7919 | 8122 | 0 / 0 | 0 | 0 | text-rasterisation (92%) | 0–7584px |  |
| W3C CSS2 — property index | 1440x900 | 20.32 | 5430 | 5494 | 0 / 0 | 0 | 0 | text-rasterisation (92%) | 0–5088px |  |
| IANA — root zone database | 1024x768 | 8.23 | 59389 | 59301 | 0 / 0 | 0 | 0 | genuine-size-mismatch (78%) | 144–59304px |  |
| IANA — root zone database | 1440x900 | 5.67 | 59389 | 59279 | 0 / 0 | 0 | 0 | genuine-size-mismatch (79%) | 144–59280px |  |
| Void Hosting — dashboard | 1024x768 | 10.94 | 789 | 768 | 0 / 0 | 0 | 1 | advance-width (42%) | 144–576px |  |
| Void Hosting — dashboard | 1440x900 | 8.33 | 900 | 900 | 0 / 0 | 0 | 1 | text-rasterisation (36%) | 48–552px |  |
| craigslist — site list | 1024x768 | 11.07 | 6344 | 6375 | 0 / 0 | 0 | 0 | advance-width (39%) | 24–6240px |  |
| craigslist — site list | 1440x900 | 8.84 | 6344 | 6375 | 0 / 0 | 0 | 0 | advance-width (36%) | 24–6240px |  |
| rust-lang.org — home | 1024x768 | 19.48 | 3703 | 3731 | 0 / 0 | 0 | 0 | advance-width (19%) | 216–3672px |  |
| rust-lang.org — home | 1440x900 | 5.75 | 3490 | 3478 | 0 / 0 | 0 | 0 | advance-width (52%) | 48–2880px |  |
| Rust blog — index | 1024x768 | 3.92 | 29478 | 29479 | 0 / 0 | 0 | 0 | text-rasterisation (75%) | 24–29352px |  |
| Rust blog — index | 1440x900 | 3.16 | 29382 | 29383 | 0 / 0 | 0 | 0 | text-rasterisation (75%) | 144–29256px |  |
| Tailwind CSS — installation | 1024x768 | 9.96 | 3379 | 3357 | 0 / 0 | 0 | 0 | text-rasterisation (35%) | 936–3024px |  |
| Tailwind CSS — installation | 1440x900 | 9.34 | 2547 | 2497 | 0 / 0 | 0 | 0 | advance-width (28%) | 0–2160px |  |
| OpenBSD — FAQ | 1024x768 | 14.07 | 4890 | 4928 | 0 / 0 | 0 | 0 | advance-width (45%) | 0–4872px |  |
| OpenBSD — FAQ | 1440x900 | 11.09 | 4491 | 4548 | 0 / 0 | 0 | 0 | advance-width (46%) | 0–4464px |  |
| Paul Graham — essay | 1024x768 | 11.67 | 22703 | 22749 | 0 / 0 | 0 | 0 | advance-width (32%) | 144–22632px |  |
| Paul Graham — essay | 1440x900 | 8.3 | 22703 | 22749 | 0 / 0 | 0 | 0 | advance-width (32%) | 144–22632px |  |
| Debian — home | 1024x768 | 14.08 | 1958 | 1931 | 0 / 0 | 0 | 0 | advance-width (49%) | 0–1848px |  |
| Debian — home | 1440x900 | 16.34 | 2079 | 2039 | 0 / 0 | 0 | 0 | advance-width (60%) | 0–1584px |  |
| SQLite — datatypes | 1024x768 | 17.53 | 10574 | 10844 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (40%) | 96–10536px |  |
| SQLite — datatypes | 1440x900 | 14.23 | 9206 | 9426 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (33%) | 96–9144px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
