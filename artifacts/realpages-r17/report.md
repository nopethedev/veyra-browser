# Real-page compatibility sweep

Generated 2026-12-10T13:42:05.196Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| text-rasterisation | 58 | 10,549,000 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+50) |
| advance-width | 54 | 15,051,587 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+46) |
| genuine-size-mismatch | 50 | 18,141,898 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440 … (+42) |
| line-wrap-breakpoint | 50 | 6,308,025 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+42) |
| extra-text | 47 | 5,332,618 | markdown-guide@1024, markdown-guide@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440, bootstrap-docs@1024, bootstrap-docs@1440 … (+39) |
| missing-text | 44 | 8,427,571 | markdown-guide@1024, markdown-guide@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440, bootstrap-docs@1024, bootstrap-docs@1440 … (+36) |
| wrong-image-icon | 43 | 1,091,210 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, gridbyexample@1024, gridbyexample@1440 … (+35) |
| block-offset | 20 | 846,790 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, bootstrap-docs@1024, bootstrap-docs@1440, govuk@1024, govuk@1440 … (+12) |
| extra-content | 17 | 120,349 | markdown-guide@1024, markdown-guide@1440, gridbyexample@1024, gridbyexample@1440, bootstrap-docs@1440, govuk@1024, usagov@1024, mdn-table@1024 … (+9) |
| missing-content | 15 | 198,269 | gridbyexample@1440, bootstrap-docs@1024, govuk@1024, govuk@1440, usagov@1024, usagov@1440, rust-book@1024, mdn-table@1024 … (+7) |
| colour-background | 6 | 433,790 | bootstrap-docs@1024, bootstrap-docs@1440, python-docs@1024, python-docs@1440, rust-lang@1024, rust-lang@1440 |
| text-vertical-shift | 5 | 59,042 | markdown-guide@1440, bootstrap-docs@1024, bootstrap-docs@1440, sqlite-docs@1024, sqlite-docs@1440 |
| font-fallback | 2 | 54 | iana-root@1024, iana-root@1440 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| text-rasterisation | 24 | markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, bootstrap-docs@1024, govuk@1024 … (+16) |
| advance-width | 19 | markdown-guide@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440, usagov@1024, mdn-table@1024, mdn-table@1440, dawn-collection@1024 … (+11) |
| genuine-size-mismatch | 10 | bootstrap-docs@1440, hackernews@1024, hackernews@1440, rust-book@1024, rust-book@1440, python-docs@1024, python-docs@1440, cern@1024 … (+2) |
| line-wrap-breakpoint | 5 | lobsters@1024, lobsters@1440, dawn-collection@1440, sqlite-docs@1024, sqlite-docs@1440 |
| font-fallback | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| Markdown Guide — Basic Syntax | 1024x768 | 5.9 | 23203 | 23203 | 0 / 1 | 0 | 0 | advance-width (25%) | 0–22464px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 5.08 | 22186 | 22207 | 0 / 1 | 0 | 0 | text-rasterisation (24%) | 240–21840px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 8.83 | 7023 | 7025 | 0 / 0 | 0 | 0 | text-rasterisation (47%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 6.29 | 7023 | 7025 | 0 / 0 | 0 | 0 | text-rasterisation (47%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 2.73 | 2244 | 2244 | 0 / 0 | 0 | 0 | text-rasterisation (87%) | 24–2232px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 1.94 | 2244 | 2244 | 0 / 0 | 0 | 0 | text-rasterisation (87%) | 24–2232px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 2.95 | 3456 | 3465 | 2 / 0 | 0 | 0 | text-rasterisation (45%) | 72–1152px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Dawn demo store — product | 1440x900 | 2.23 | 3770 | 3780 | 2 / 0 | 0 | 0 | advance-width (66%) | 192–816px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 19.9 | 11910 | 11884 | 0 / 1 | 0 | 0 | advance-width (43%) | 120–11808px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 19.92 | 7434 | 7408 | 0 / 1 | 0 | 0 | advance-width (45%) | 120–7320px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1024x768 | 5.74 | 5427 | 5423 | 0 / 0 | 0 | 0 | block-offset (54%) | 1920–5184px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 4.8 | 4857 | 4853 | 0 / 0 | 0 | 0 | block-offset (34%) | 1752–4728px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1024x768 | 20.94 | 3266 | 3266 | 0 / 0 | 0 | 0 | advance-width (51%) | 0–3096px |  |
| CNN Lite — front page | 1440x900 | 14.4 | 3190 | 3190 | 0 / 0 | 0 | 0 | advance-width (92%) | 0–3024px |  |
| Hacker News — front page | 1024x768 | 10.58 | 1210 | 1214 | 0 / 0 | 0 | 0 | genuine-size-mismatch (54%) | 96–1200px |  |
| Hacker News — front page | 1440x900 | 7.6 | 1210 | 1214 | 0 / 0 | 0 | 0 | genuine-size-mismatch (55%) | 96–1200px |  |
| Lobsters — front page | 1024x768 | 15.14 | 1816 | 1792 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (47%) | 72–1584px |  |
| Lobsters — front page | 1440x900 | 10.77 | 1816 | 1792 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (47%) | 72–1584px |  |
| GOV.UK — home | 1024x768 | 8.92 | 4874 | 4855 | 0 / 0 | 0 | 0 | text-rasterisation (34%) | 24–4560px |  |
| GOV.UK — home | 1440x900 | 6.43 | 4923 | 4904 | 0 / 0 | 0 | 0 | text-rasterisation (30%) | 24–4608px |  |
| USA.gov — home | 1024x768 | 43.99 | 3829 | 3684 | 2 / 0 | 0 | 0 | missing-text (33%) | 192–3792px |  |
| USA.gov — home | 1440x900 | 40.77 | 3262 | 3149 | 2 / 0 | 0 | 0 | missing-text (34%) | 192–3240px |  |
| Rust Book — chapter (mdBook) | 1024x768 | 10.99 | 3512 | 3428 | 1 / 0 | 0 | 0 | genuine-size-mismatch (31%) | 0–3144px |  |
| Rust Book — chapter (mdBook) | 1440x900 | 8.76 | 3423 | 3323 | 1 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 0–3144px |  |
| MDN — <table> element | 1024x768 | 9.1 | 26802 | 25550 | 0 / 0 | 0 | 0 | missing-text (25%) | 504–26784px |  |
| MDN — <table> element | 1440x900 | 7.12 | 26288 | 25009 | 0 / 0 | 0 | 0 | missing-text (26%) | 744–26280px |  |
| Python docs — datetime | 1024x768 | 12.57 | 55075 | 55144 | 0 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 48–55080px |  |
| Python docs — datetime | 1440x900 | 10.07 | 52698 | 52672 | 0 / 0 | 0 | 0 | genuine-size-mismatch (32%) | 48–52560px |  |
| Dawn demo store — collection | 1024x768 | 4.54 | 2356 | 2510 | 1 / 0 | 0 | 0 | missing-text (67%) | 144–1656px |  |
| Dawn demo store — collection | 1440x900 | 3.83 | 2508 | 2686 | 1 / 0 | 0 | 0 | missing-text (85%) | 144–1800px |  |
| GitHub — sign in | 1024x768 | 1.66 | 768 | 768 | 0 / 0 | 0 | 0 | missing-text (40%) | 48–768px |  |
| GitHub — sign in | 1440x900 | 1.01 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (45%) | 96–888px |  |
| Bootstrap example — sign in | 1024x768 | 0.33 | 768 | 768 | 0 / 0 | 0 | 0 | text-rasterisation (55%) | 168–768px |  |
| Bootstrap example — sign in | 1440x900 | 0.21 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (69%) | 240–888px |  |
| example.com | 1024x768 | 3.82 | 812 | 812 | 0 / 0 | 0 | 0 | text-rasterisation (40%) | 144–792px |  |
| example.com | 1440x900 | 2.45 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (49%) | 168–816px |  |
| CERN — the first web page | 1024x768 | 10.48 | 768 | 768 | 0 / 0 | 0 | 0 | genuine-size-mismatch (46%) | 24–552px |  |
| CERN — the first web page | 1440x900 | 6.43 | 900 | 900 | 0 / 0 | 0 | 0 | advance-width (31%) | 48–480px |  |
| W3C CSS2 — property index | 1024x768 | 18.01 | 7919 | 8058 | 0 / 0 | 0 | 0 | text-rasterisation (95%) | 0–7584px |  |
| W3C CSS2 — property index | 1440x900 | 19.98 | 5430 | 5493 | 0 / 0 | 0 | 0 | text-rasterisation (94%) | 0–5088px |  |
| IANA — root zone database | 1024x768 | 8.74 | 59389 | 59258 | 0 / 0 | 0 | 0 | genuine-size-mismatch (73%) | 144–59208px |  |
| IANA — root zone database | 1440x900 | 6.3 | 59389 | 59258 | 0 / 0 | 0 | 0 | genuine-size-mismatch (72%) | 144–59208px |  |
| Void Hosting — dashboard | 1024x768 | 10.93 | 789 | 768 | 0 / 0 | 0 | 0 | advance-width (42%) | 144–576px |  |
| Void Hosting — dashboard | 1440x900 | 8.34 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (36%) | 48–552px |  |
| craigslist — site list | 1024x768 | 11.28 | 6344 | 6374 | 0 / 0 | 0 | 0 | advance-width (38%) | 24–6240px |  |
| craigslist — site list | 1440x900 | 8.85 | 6344 | 6374 | 0 / 0 | 0 | 0 | advance-width (36%) | 24–6240px |  |
| rust-lang.org — home | 1024x768 | 19.6 | 3703 | 3731 | 0 / 0 | 0 | 0 | advance-width (21%) | 120–3672px |  |
| rust-lang.org — home | 1440x900 | 5.86 | 3490 | 3478 | 0 / 0 | 0 | 0 | advance-width (59%) | 240–2880px |  |
| Rust blog — index | 1024x768 | 3.91 | 29478 | 29478 | 0 / 0 | 0 | 0 | text-rasterisation (75%) | 24–29352px |  |
| Rust blog — index | 1440x900 | 3.15 | 29382 | 29382 | 0 / 0 | 0 | 0 | text-rasterisation (75%) | 24–29256px |  |
| Tailwind CSS — installation | 1024x768 | 9.94 | 3379 | 3357 | 0 / 0 | 0 | 0 | text-rasterisation (35%) | 936–3024px |  |
| Tailwind CSS — installation | 1440x900 | 9.33 | 2547 | 2497 | 0 / 0 | 0 | 0 | advance-width (29%) | 0–2160px |  |
| OpenBSD — FAQ | 1024x768 | 14.15 | 4890 | 4928 | 0 / 0 | 0 | 0 | advance-width (46%) | 0–4872px |  |
| OpenBSD — FAQ | 1440x900 | 11.18 | 4491 | 4548 | 0 / 0 | 0 | 0 | advance-width (48%) | 0–4464px |  |
| Paul Graham — essay | 1024x768 | 9.3 | 22703 | 22733 | 0 / 0 | 0 | 0 | text-rasterisation (44%) | 96–21984px |  |
| Paul Graham — essay | 1440x900 | 6.61 | 22703 | 22733 | 0 / 0 | 0 | 0 | text-rasterisation (44%) | 96–21984px |  |
| Debian — home | 1024x768 | 10.57 | 1958 | 1903 | 0 / 0 | 0 | 0 | advance-width (37%) | 0–1872px |  |
| Debian — home | 1440x900 | 13.43 | 2079 | 2019 | 0 / 0 | 0 | 0 | advance-width (61%) | 0–1608px |  |
| SQLite — datatypes | 1024x768 | 17.59 | 10593 | 10863 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (41%) | 96–10560px |  |
| SQLite — datatypes | 1440x900 | 14.28 | 9225 | 9444 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (33%) | 96–9072px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
