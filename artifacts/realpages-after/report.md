# Real-page compatibility sweep

Generated 2026-12-06T20:03:22.551Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| text-size-weight | 60 | 60,159,451 | wikipedia@1024, wikipedia@1440, hackernews@1024, hackernews@1440, lobsters@1024, lobsters@1440, govuk@1024, govuk@1440 … (+52) |
| missing-text | 54 | 8,866,724 | wikipedia@1024, wikipedia@1440, hackernews@1024, hackernews@1440, lobsters@1024, lobsters@1440, govuk@1024, govuk@1440 … (+46) |
| extra-text | 53 | 6,719,953 | wikipedia@1024, wikipedia@1440, hackernews@1024, hackernews@1440, lobsters@1024, lobsters@1440, govuk@1024, govuk@1440 … (+45) |
| wrong-image-icon | 47 | 1,350,521 | wikipedia@1024, wikipedia@1440, govuk@1024, govuk@1440, usagov@1024, usagov@1440, rust-book@1024, mdn-table@1024 … (+39) |
| block-offset | 25 | 937,247 | lobsters@1024, govuk@1024, govuk@1440, rust-book@1024, rust-book@1440, mdn-table@1024, mdn-table@1440, python-docs@1024 … (+17) |
| missing-content | 17 | 125,948 | wikipedia@1024, wikipedia@1440, govuk@1024, govuk@1440, usagov@1024, rust-book@1024, mdn-table@1024, mdn-table@1440 … (+9) |
| extra-content | 14 | 95,305 | wikipedia@1024, govuk@1024, usagov@1024, mdn-table@1024, mdn-table@1440, python-docs@1440, craigslist-sites@1024, craigslist-sites@1440 … (+6) |
| text-vertical-shift | 11 | 124,860 | govuk@1024, govuk@1440, python-docs@1440, rust-blog@1024, rust-blog@1440, bootstrap-docs@1024, bootstrap-docs@1440, debian@1440 … (+3) |
| colour-background | 2 | 492,411 | python-docs@1024, python-docs@1440 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| CNN Lite — front page | 1024x768 | 19.84 | 3227 | 3227 | 0 / 0 | 0 | 0 | text-size-weight (99%) | 0–3216px |  |
| CNN Lite — front page | 1440x900 | 14.04 | 3189 | 3189 | 0 / 0 | 0 | 0 | text-size-weight (100%) | 0–3168px |  |
| Wikipedia — Rust article | 1024x768 | 17.67 | 30227 | 29871 | 0 / 0 | 0 | 0 | text-size-weight (81%) | 0–30227px |  |
| Wikipedia — Rust article | 1440x900 | 12.63 | 32123 | 31057 | 0 / 0 | 0 | 0 | text-size-weight (80%) | 0–30888px |  |
| Hacker News — front page | 1024x768 | 10.55 | 1214 | 1229 | 0 / 0 | 0 | 0 | text-size-weight (97%) | 0–1200px |  |
| Hacker News — front page | 1440x900 | 7.58 | 1214 | 1229 | 0 / 0 | 0 | 0 | text-size-weight (97%) | 0–1200px |  |
| Lobsters — front page | 1024x768 | 16.58 | 1792 | 1800 | 0 / 0 | 0 | 0 | text-size-weight (93%) | 24–1704px |  |
| Lobsters — front page | 1440x900 | 11.79 | 1792 | 1800 | 0 / 0 | 0 | 0 | text-size-weight (93%) | 24–1704px |  |
| GOV.UK — home | 1024x768 | 8.4 | 4874 | 4856 | 0 / 0 | 0 | 0 | text-size-weight (44%) | 24–4800px |  |
| GOV.UK — home | 1440x900 | 6.04 | 4923 | 4905 | 0 / 0 | 0 | 0 | text-size-weight (41%) | 24–4848px |  |
| USA.gov — home | 1024x768 | 46.79 | 3837 | 3616 | 2 / 0 | 0 | 0 | missing-text (38%) | 192–3816px |  |
| USA.gov — home | 1440x900 | 46.18 | 3281 | 3080 | 2 / 0 | 0 | 0 | missing-text (39%) | 192–3264px |  |
| Rust Book — chapter (mdBook) | 1024x768 | 10.24 | 3512 | 3432 | 1 / 0 | 0 | 0 | text-size-weight (67%) | 0–3264px |  |
| Rust Book — chapter (mdBook) | 1440x900 | 8.21 | 3423 | 3327 | 1 / 0 | 0 | 0 | text-size-weight (73%) | 0–3264px |  |
| MDN — <table> element | 1024x768 | 9.39 | 26634 | 25482 | 0 / 0 | 0 | 0 | text-size-weight (59%) | 0–25464px |  |
| MDN — <table> element | 1440x900 | 7.3 | 26117 | 24944 | 0 / 0 | 0 | 0 | text-size-weight (60%) | 0–25728px |  |
| Python docs — datetime | 1024x768 | 13.14 | 55075 | 55208 | 0 / 0 | 0 | 0 | text-size-weight (79%) | 24–55080px |  |
| Python docs — datetime | 1440x900 | 10.03 | 52698 | 52693 | 0 / 0 | 0 | 0 | text-size-weight (76%) | 24–52632px |  |
| Dawn demo store — collection | 1024x768 | 4.52 | 2356 | 2525 | 1 / 0 | 0 | 0 | missing-text (74%) | 144–1656px |  |
| Dawn demo store — collection | 1440x900 | 3.81 | 2508 | 2701 | 1 / 0 | 0 | 0 | missing-text (82%) | 144–1800px |  |
| GitHub — sign in | 1024x768 | 1.86 | 768 | 768 | 0 / 0 | 0 | 0 | text-size-weight (45%) | 96–744px |  |
| GitHub — sign in | 1440x900 | 1.13 | 900 | 900 | 0 / 0 | 0 | 0 | text-size-weight (51%) | 96–888px |  |
| Bootstrap example — sign in | 1024x768 | 0.64 | 768 | 768 | 0 / 0 | 0 | 0 | text-size-weight (94%) | 168–768px |  |
| Bootstrap example — sign in | 1440x900 | 0.28 | 900 | 900 | 0 / 0 | 0 | 0 | text-size-weight (100%) | 240–888px |  |
| example.com | 1024x768 | 3.91 | 812 | 813 | 0 / 0 | 0 | 0 | text-size-weight (100%) | 144–792px |  |
| example.com | 1440x900 | 2.51 | 900 | 900 | 0 / 0 | 0 | 0 | text-size-weight (100%) | 168–816px |  |
| CERN — the first web page | 1024x768 | 10.04 | 768 | 768 | 0 / 0 | 0 | 0 | text-size-weight (91%) | 24–552px |  |
| CERN — the first web page | 1440x900 | 6.15 | 900 | 900 | 0 / 0 | 0 | 0 | text-size-weight (85%) | 24–504px |  |
| W3C CSS2 — property index | 1024x768 | 17.93 | 7919 | 7571 | 0 / 0 | 0 | 0 | text-size-weight (96%) | 0–7296px |  |
| W3C CSS2 — property index | 1440x900 | 20.11 | 5430 | 5589 | 0 / 0 | 0 | 0 | text-size-weight (96%) | 0–5136px |  |
| IANA — root zone database | 1024x768 | 8.08 | 59389 | 56429 | 0 / 0 | 0 | 0 | text-size-weight (86%) | 24–56424px |  |
| IANA — root zone database | 1440x900 | 5.88 | 59389 | 56407 | 0 / 0 | 0 | 0 | text-size-weight (89%) | 24–56400px |  |
| Void Hosting — dashboard | 1024x768 | 10.96 | 789 | 768 | 0 / 0 | 0 | 0 | text-size-weight (62%) | 24–576px |  |
| Void Hosting — dashboard | 1440x900 | 8.34 | 900 | 900 | 0 / 0 | 0 | 0 | text-size-weight (65%) | 48–600px |  |
| craigslist — site list | 1024x768 | 11.06 | 6344 | 6375 | 0 / 0 | 0 | 0 | text-size-weight (93%) | 24–6360px |  |
| craigslist — site list | 1440x900 | 8.84 | 6344 | 6375 | 0 / 0 | 0 | 0 | text-size-weight (89%) | 24–6360px |  |
| rust-lang.org — home | 1024x768 | 7.6 | 3743 | 3731 | 0 / 0 | 0 | 0 | text-size-weight (83%) | 0–3696px |  |
| rust-lang.org — home | 1440x900 | 5.35 | 3490 | 3478 | 0 / 0 | 0 | 0 | text-size-weight (86%) | 0–3456px |  |
| Rust blog — index | 1024x768 | 5.55 | 29478 | 29484 | 0 / 0 | 0 | 0 | text-size-weight (93%) | 0–29448px |  |
| Rust blog — index | 1440x900 | 3.9 | 29382 | 29388 | 0 / 0 | 0 | 0 | text-size-weight (92%) | 24–29352px |  |
| Bootstrap 5.3 — Getting started | 1024x768 | 7.19 | 5427 | 5424 | 0 / 0 | 0 | 0 | block-offset (49%) | 768–5184px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 6.1 | 4857 | 4854 | 0 / 0 | 0 | 0 | text-size-weight (60%) | 24–4704px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Tailwind CSS — installation | 1024x768 | 9.65 | 3379 | 3358 | 0 / 0 | 0 | 0 | text-size-weight (76%) | 0–3264px |  |
| Tailwind CSS — installation | 1440x900 | 9.21 | 2547 | 2498 | 0 / 0 | 0 | 0 | text-size-weight (75%) | 0–2280px |  |
| OpenBSD — FAQ | 1024x768 | 11.48 | 4871 | 4928 | 0 / 0 | 0 | 0 | text-size-weight (79%) | 24–4872px |  |
| OpenBSD — FAQ | 1440x900 | 9.03 | 4491 | 4548 | 0 / 0 | 0 | 0 | text-size-weight (79%) | 24–4488px |  |
| Paul Graham — essay | 1024x768 | 10.34 | 22733 | 22749 | 0 / 0 | 0 | 0 | text-size-weight (96%) | 96–22656px |  |
| Paul Graham — essay | 1440x900 | 7.36 | 22733 | 22749 | 0 / 0 | 0 | 0 | text-size-weight (96%) | 96–22656px |  |
| Debian — home | 1024x768 | 14.12 | 1958 | 1931 | 0 / 0 | 0 | 0 | text-size-weight (77%) | 0–1920px |  |
| Debian — home | 1440x900 | 16.38 | 2079 | 2038 | 0 / 0 | 0 | 0 | text-size-weight (81%) | 0–2016px |  |
| SQLite — datatypes | 1024x768 | 17.52 | 10574 | 10844 | 0 / 0 | 0 | 0 | text-size-weight (81%) | 0–10560px |  |
| SQLite — datatypes | 1440x900 | 14.22 | 9206 | 9426 | 0 / 0 | 0 | 0 | text-size-weight (79%) | 0–9192px |  |
| Markdown Guide — Basic Syntax | 1024x768 | 10.21 | 23203 | 23267 | 0 / 1 | 0 | 0 | text-size-weight (54%) | 0–23184px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 9.3 | 22186 | 22439 | 0 / 1 | 0 | 0 | text-size-weight (51%) | 0–22152px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 6.68 | 7023 | 7026 | 0 / 0 | 0 | 0 | text-size-weight (92%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 4.77 | 7023 | 7026 | 0 / 0 | 0 | 0 | text-size-weight (92%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 3.68 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-size-weight (86%) | 24–2208px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 2.62 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-size-weight (86%) | 24–2208px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 2.92 | 3456 | 3466 | 2 / 0 | 0 | 0 | text-size-weight (92%) | 0–1200px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Dawn demo store — product | 1440x900 | 3.3 | 3770 | 3781 | 2 / 0 | 0 | 0 | text-size-weight (72%) | 0–1152px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 11.31 | 11910 | 11910 | 0 / 1 | 0 | 0 | text-size-weight (78%) | 144–11904px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 10.95 | 7434 | 7434 | 0 / 1 | 0 | 0 | text-size-weight (90%) | 120–7416px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |

JSON with every error message, request failure, diff region and class band: `report.json`.
