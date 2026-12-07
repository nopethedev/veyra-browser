# Real-page compatibility sweep

Generated 2026-12-07T21:56:49.667Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| advance-width | 57 | 14,785,720 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+49) |
| text-rasterisation | 57 | 10,311,373 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1440, gridbyexample@1024 … (+49) |
| genuine-size-mismatch | 54 | 21,372,441 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+46) |
| missing-text | 52 | 9,480,362 | markdown-guide@1024, markdown-guide@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440 … (+44) |
| extra-text | 51 | 6,237,541 | markdown-guide@1024, markdown-guide@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440 … (+43) |
| line-wrap-breakpoint | 50 | 11,279,419 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, gridbyexample@1024, gridbyexample@1440 … (+42) |
| wrong-image-icon | 47 | 1,361,400 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, dawn-product@1024, dawn-product@1440 … (+39) |
| block-offset | 19 | 895,392 | markdown-guide@1024, markdown-guide@1440, danluu@1024, danluu@1440, bootstrap-docs@1024, bootstrap-docs@1440, govuk@1024, govuk@1440 … (+11) |
| extra-content | 17 | 67,084 | markdown-guide@1024, markdown-guide@1440, dawn-product@1024, dawn-product@1440, bootstrap-docs@1440, wikipedia@1440, govuk@1024, usagov@1024 … (+9) |
| missing-content | 15 | 108,674 | markdown-guide@1024, markdown-guide@1440, bootstrap-docs@1024, wikipedia@1024, wikipedia@1440, govuk@1024, govuk@1440, usagov@1024 … (+7) |
| text-vertical-shift | 8 | 58,911 | markdown-guide@1440, bootstrap-docs@1024, bootstrap-docs@1440, govuk@1024, govuk@1440, rust-book@1024, rust-book@1440, sqlite-docs@1024 |
| colour-background | 6 | 468,562 | lobsters@1024, lobsters@1440, python-docs@1024, python-docs@1440, rust-lang@1024, rust-lang@1440 |
| font-fallback | 2 | 54 | iana-root@1024, iana-root@1440 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| text-rasterisation | 21 | danluu@1024, danluu@1440, npr-text@1024, npr-text@1440, bootstrap-docs@1024, govuk@1024, govuk@1440, github-login@1024 … (+13) |
| advance-width | 16 | markdown-guide@1024, dawn-product@1024, dawn-product@1440, gridbyexample@1024, gridbyexample@1440, usagov@1024, usagov@1440, python-docs@1024 … (+8) |
| genuine-size-mismatch | 13 | markdown-guide@1440, bootstrap-docs@1440, hackernews@1024, hackernews@1440, rust-book@1024, rust-book@1440, mdn-table@1024, mdn-table@1440 … (+5) |
| line-wrap-breakpoint | 10 | wikipedia@1024, wikipedia@1440, lobsters@1024, lobsters@1440, cern@1024, cern@1440, openbsd-faq@1024, openbsd-faq@1440 … (+2) |
| font-fallback | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| Markdown Guide — Basic Syntax | 1024x768 | 7.83 | 23203 | 23156 | 0 / 1 | 0 | 0 | advance-width (22%) | 24–22248px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 8.75 | 22186 | 22328 | 0 / 1 | 0 | 0 | genuine-size-mismatch (26%) | 216–22128px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 6.68 | 7023 | 7026 | 0 / 0 | 0 | 0 | text-rasterisation (83%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 4.77 | 7023 | 7026 | 0 / 0 | 0 | 0 | text-rasterisation (83%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 3.68 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 2.62 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 4.98 | 3456 | 768 | 0 / 0 | 0 | 2 | missing-text (74%) | 0–1248px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Dawn demo store — product | 1440x900 | 4.16 | 3770 | 900 | 0 / 0 | 0 | 2 | missing-text (78%) | 0–1152px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 11.31 | 11910 | 11910 | 0 / 1 | 0 | 1 | advance-width (56%) | 144–11880px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 10.94 | 7434 | 7434 | 0 / 1 | 0 | 1 | advance-width (64%) | 144–7416px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1024x768 | 6.56 | 5427 | 5424 | 0 / 0 | 0 | 0 | block-offset (46%) | 1920–5184px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 5.57 | 4857 | 4854 | 0 / 0 | 0 | 0 | block-offset (31%) | 1752–4728px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1024x768 | 9.85 | 3246 | 3246 | 0 / 0 | 0 | 8 | advance-width (92%) | 96–3072px |  |
| CNN Lite — front page | 1440x900 | 7.13 | 3189 | 3189 | 0 / 0 | 0 | 8 | advance-width (93%) | 96–2976px |  |
| Wikipedia — Rust article | 1024x768 | 18.28 | 30841 | 29865 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (34%) | 120–29832px |  |
| Wikipedia — Rust article | 1440x900 | 12.04 | 31530 | 31051 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (37%) | 120–30864px |  |
| Hacker News — front page | 1024x768 | 8.95 | 1210 | 1229 | 0 / 0 | 0 | 0 | genuine-size-mismatch (43%) | 96–1104px |  |
| Hacker News — front page | 1440x900 | 6.44 | 1210 | 1229 | 0 / 0 | 0 | 0 | genuine-size-mismatch (43%) | 96–1104px |  |
| Lobsters — front page | 1024x768 | 15.32 | 1792 | 1794 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (47%) | 72–1680px |  |
| Lobsters — front page | 1440x900 | 10.9 | 1792 | 1794 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (47%) | 72–1680px |  |
| GOV.UK — home | 1024x768 | 8.26 | 4874 | 4856 | 0 / 0 | 0 | 0 | block-offset (32%) | 840–4560px |  |
| GOV.UK — home | 1440x900 | 5.92 | 4923 | 4905 | 0 / 0 | 0 | 0 | block-offset (34%) | 888–4608px |  |
| USA.gov — home | 1024x768 | 46.8 | 3837 | 3615 | 2 / 0 | 0 | 0 | missing-text (38%) | 192–3816px |  |
| USA.gov — home | 1440x900 | 46.19 | 3281 | 3080 | 2 / 0 | 0 | 0 | missing-text (39%) | 192–3264px |  |
| Rust Book — chapter (mdBook) | 1024x768 | 10.15 | 3512 | 3429 | 1 / 0 | 0 | 0 | genuine-size-mismatch (32%) | 0–3144px |  |
| Rust Book — chapter (mdBook) | 1440x900 | 8.15 | 3423 | 3324 | 1 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 0–3144px |  |
| MDN — <table> element | 1024x768 | 9.35 | 26634 | 25550 | 0 / 0 | 0 | 0 | missing-text (24%) | 504–26616px |  |
| MDN — <table> element | 1440x900 | 7.34 | 26117 | 25010 | 0 / 0 | 0 | 0 | missing-text (26%) | 624–26088px |  |
| Python docs — datetime | 1024x768 | 13.11 | 55075 | 55119 | 0 / 0 | 0 | 0 | advance-width (32%) | 24–54528px |  |
| Python docs — datetime | 1440x900 | 9.98 | 52698 | 52672 | 0 / 0 | 0 | 0 | genuine-size-mismatch (32%) | 48–52560px |  |
| Dawn demo store — collection | 1024x768 | 4.52 | 2356 | 2522 | 1 / 0 | 0 | 2 | missing-text (73%) | 144–1656px |  |
| Dawn demo store — collection | 1440x900 | 3.82 | 2508 | 2698 | 1 / 0 | 0 | 2 | missing-text (82%) | 144–1800px |  |
| GitHub — sign in | 1024x768 | 1.86 | 768 | 768 | 0 / 0 | 0 | 0 | missing-text (35%) | 48–768px |  |
| GitHub — sign in | 1440x900 | 1.13 | 900 | 900 | 0 / 0 | 0 | 0 | missing-text (29%) | 48–600px |  |
| Bootstrap example — sign in | 1024x768 | 0.39 | 768 | 768 | 0 / 0 | 0 | 0 | text-rasterisation (63%) | 168–768px |  |
| Bootstrap example — sign in | 1440x900 | 0.22 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (69%) | 240–888px |  |
| example.com | 1024x768 | 3.77 | 812 | 813 | 0 / 0 | 0 | 0 | text-rasterisation (46%) | 144–792px |  |
| example.com | 1440x900 | 2.42 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (57%) | 168–816px |  |
| CERN — the first web page | 1024x768 | 10.01 | 768 | 768 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (64%) | 72–528px |  |
| CERN — the first web page | 1440x900 | 6.13 | 900 | 900 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (49%) | 168–480px |  |
| W3C CSS2 — property index | 1024x768 | 18 | 7919 | 8122 | 0 / 0 | 0 | 0 | text-rasterisation (92%) | 0–7584px |  |
| W3C CSS2 — property index | 1440x900 | 20.32 | 5430 | 5494 | 0 / 0 | 0 | 0 | text-rasterisation (92%) | 0–5088px |  |
| IANA — root zone database | 1024x768 | 7.87 | 59389 | 59279 | 0 / 0 | 0 | 0 | genuine-size-mismatch (81%) | 144–59280px |  |
| IANA — root zone database | 1440x900 | 6.25 | 59389 | 59259 | 0 / 0 | 0 | 0 | genuine-size-mismatch (73%) | 144–59208px |  |
| Void Hosting — dashboard | 1024x768 | 10.82 | 789 | 768 | 0 / 0 | 0 | 1 | advance-width (42%) | 144–576px |  |
| Void Hosting — dashboard | 1440x900 | 8.34 | 900 | 900 | 0 / 0 | 0 | 1 | text-rasterisation (36%) | 48–552px |  |
| craigslist — site list | 1024x768 | 11.07 | 6344 | 6375 | 0 / 0 | 0 | 3 | advance-width (39%) | 24–6240px |  |
| craigslist — site list | 1440x900 | 8.84 | 6344 | 6375 | 0 / 0 | 0 | 3 | advance-width (36%) | 24–6240px |  |
| rust-lang.org — home | 1024x768 | 7.48 | 3743 | 3731 | 0 / 0 | 0 | 0 | advance-width (48%) | 96–3600px |  |
| rust-lang.org — home | 1440x900 | 5.42 | 3490 | 3478 | 0 / 0 | 0 | 0 | advance-width (48%) | 48–2880px |  |
| Rust blog — index | 1024x768 | 2.81 | 29478 | 29479 | 0 / 0 | 0 | 0 | text-rasterisation (94%) | 0–29352px |  |
| Rust blog — index | 1440x900 | 1.87 | 29382 | 29383 | 0 / 0 | 0 | 0 | text-rasterisation (94%) | 144–29256px |  |
| Tailwind CSS — installation | 1024x768 | 9.77 | 3379 | 3357 | 0 / 0 | 0 | 0 | text-rasterisation (38%) | 888–3024px |  |
| Tailwind CSS — installation | 1440x900 | 9.18 | 2547 | 2497 | 0 / 0 | 0 | 0 | text-rasterisation (30%) | 936–1704px |  |
| OpenBSD — FAQ | 1024x768 | 11.48 | 4871 | 4928 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (46%) | 120–4848px |  |
| OpenBSD — FAQ | 1440x900 | 9.03 | 4491 | 4548 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (46%) | 120–4464px |  |
| Paul Graham — essay | 1024x768 | 10.34 | 22733 | 22749 | 0 / 0 | 0 | 0 | text-rasterisation (37%) | 96–22656px |  |
| Paul Graham — essay | 1440x900 | 7.36 | 22733 | 22749 | 0 / 0 | 0 | 0 | text-rasterisation (37%) | 96–22656px |  |
| Debian — home | 1024x768 | 13.58 | 1958 | 1904 | 0 / 0 | 0 | 0 | advance-width (50%) | 0–1872px |  |
| Debian — home | 1440x900 | 15.54 | 2079 | 2019 | 0 / 0 | 0 | 0 | advance-width (60%) | 0–1608px |  |
| SQLite — datatypes | 1024x768 | 17.59 | 10593 | 10863 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (41%) | 96–10560px |  |
| SQLite — datatypes | 1440x900 | 14.28 | 9225 | 9445 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (33%) | 96–9072px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
