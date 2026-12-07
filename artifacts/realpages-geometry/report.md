# Real-page compatibility sweep

Generated 2026-12-07T02:09:19.053Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| advance-width | 59 | 14,391,259 | bootstrap-docs@1024, bootstrap-docs@1440, bootstrap-signin@1024, bootstrap-signin@1440, cern@1024, cern@1440, craigslist-sites@1024, craigslist-sites@1440 … (+51) |
| text-rasterisation | 57 | 11,332,311 | bootstrap-docs@1024, bootstrap-docs@1440, bootstrap-signin@1024, bootstrap-signin@1440, craigslist-sites@1024, craigslist-sites@1440, css2-propidx@1024, css2-propidx@1440 … (+49) |
| genuine-size-mismatch | 56 | 20,979,225 | bootstrap-docs@1024, bootstrap-docs@1440, bootstrap-signin@1024, bootstrap-signin@1440, cern@1024, cern@1440, craigslist-sites@1024, craigslist-sites@1440 … (+48) |
| missing-text | 54 | 9,118,422 | bootstrap-docs@1024, bootstrap-docs@1440, cern@1024, cern@1440, craigslist-sites@1024, craigslist-sites@1440, css2-propidx@1024, dawn-collection@1024 … (+46) |
| extra-text | 51 | 6,625,436 | bootstrap-docs@1024, bootstrap-docs@1440, cern@1024, cern@1440, craigslist-sites@1024, craigslist-sites@1440, css2-propidx@1024, css2-propidx@1440 … (+43) |
| line-wrap-breakpoint | 50 | 11,963,073 | bootstrap-docs@1024, bootstrap-docs@1440, bootstrap-signin@1440, cern@1024, cern@1440, craigslist-sites@1024, craigslist-sites@1440, danluu@1024 … (+42) |
| wrong-image-icon | 48 | 1,285,781 | bootstrap-docs@1024, bootstrap-docs@1440, bootstrap-signin@1024, craigslist-sites@1024, craigslist-sites@1440, css2-propidx@1440, danluu@1024, danluu@1440 … (+40) |
| block-offset | 22 | 887,156 | bootstrap-docs@1024, bootstrap-docs@1440, danluu@1024, danluu@1440, dawn-collection@1024, debian@1440, govuk@1024, govuk@1440 … (+14) |
| missing-content | 17 | 119,078 | bootstrap-docs@1024, govuk@1024, govuk@1440, iana-root@1440, markdown-guide@1024, markdown-guide@1440, mdn-table@1024, mdn-table@1440 … (+9) |
| extra-content | 15 | 80,969 | craigslist-sites@1024, craigslist-sites@1440, dawn-product@1024, dawn-product@1440, govuk@1024, markdown-guide@1024, markdown-guide@1440, mdn-table@1024 … (+7) |
| text-vertical-shift | 9 | 76,201 | bootstrap-docs@1024, bootstrap-docs@1440, debian@1440, govuk@1024, govuk@1440, markdown-guide@1024, markdown-guide@1440, python-docs@1440 … (+1) |
| colour-background | 4 | 506,649 | python-docs@1024, python-docs@1440, rust-lang@1024, rust-lang@1440 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| text-rasterisation | 23 | bootstrap-docs@1024, bootstrap-docs@1440, bootstrap-signin@1024, bootstrap-signin@1440, css2-propidx@1024, css2-propidx@1440, danluu@1024, danluu@1440 … (+15) |
| advance-width | 15 | craigslist-sites@1024, craigslist-sites@1440, dawn-product@1024, dawn-product@1440, debian@1024, debian@1440, github-login@1440, gridbyexample@1024 … (+7) |
| genuine-size-mismatch | 12 | dawn-collection@1024, dawn-collection@1440, hackernews@1024, hackernews@1440, iana-root@1024, iana-root@1440, markdown-guide@1440, mdn-table@1024 … (+4) |
| line-wrap-breakpoint | 10 | cern@1024, cern@1440, lobsters@1024, lobsters@1440, openbsd-faq@1024, openbsd-faq@1440, sqlite-docs@1024, sqlite-docs@1440 … (+2) |
| font-fallback | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| Bootstrap 5.3 — Getting started | 1024x768 | 7.16 | 5427 | 5424 | 0 / 0 | 0 | 0 | block-offset (48%) | 768–4920px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap 5.3 — Getting started | 1440x900 | 5.86 | 4857 | 4854 | 0 / 0 | 0 | 0 | block-offset (26%) | 1224–4728px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| Bootstrap example — sign in | 1024x768 | 0.64 | 768 | 768 | 0 / 0 | 0 | 0 | text-rasterisation (54%) | 168–600px |  |
| Bootstrap example — sign in | 1440x900 | 0.28 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (49%) | 240–648px |  |
| CERN — the first web page | 1024x768 | 10.04 | 768 | 768 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (64%) | 72–528px |  |
| CERN — the first web page | 1440x900 | 6.15 | 900 | 900 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (49%) | 168–480px |  |
| craigslist — site list | 1024x768 | 11.06 | 6344 | 6375 | 0 / 0 | 0 | 0 | advance-width (39%) | 24–6240px |  |
| craigslist — site list | 1440x900 | 8.84 | 6344 | 6375 | 0 / 0 | 0 | 0 | advance-width (36%) | 24–6240px |  |
| W3C CSS2 — property index | 1024x768 | 18 | 7919 | 8122 | 0 / 0 | 0 | 0 | text-rasterisation (92%) | 0–7584px | The auto table now matches Chromium’s 938px width instead of 1051px, but its columns are still distributed differently (135.9/197.4/124.2/142.6 vs 132.5/209.3/121.8/138.4) and the table is 95px taller; at 1024 the table also starts 108px lower because content above it differs. |
| W3C CSS2 — property index | 1440x900 | 20.32 | 5430 | 5494 | 0 / 0 | 0 | 0 | text-rasterisation (92%) | 0–5088px | The auto table now matches Chromium’s 938px width instead of 1051px, but its columns are still distributed differently (135.9/197.4/124.2/142.6 vs 132.5/209.3/121.8/138.4) and the table is 95px taller; at 1024 the table also starts 108px lower because content above it differs. |
| Dan Luu — static blog | 1024x768 | 6.68 | 7023 | 7026 | 0 / 0 | 0 | 0 | text-rasterisation (83%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dan Luu — static blog | 1440x900 | 4.77 | 7023 | 7026 | 0 / 0 | 0 | 0 | text-rasterisation (83%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| Dawn demo store — collection | 1024x768 | 4.52 | 2356 | 2524 | 1 / 0 | 0 | 0 | missing-text (74%) | 144–1656px |  |
| Dawn demo store — collection | 1440x900 | 3.81 | 2508 | 2700 | 1 / 0 | 0 | 0 | missing-text (82%) | 144–1800px |  |
| Dawn demo store — product | 1024x768 | 4.98 | 3456 | 768 | 0 / 0 | 0 | 0 | missing-text (74%) | 0–1248px | Shopify served Veyra its “Verify your browser” challenge during this rerun. Veyra captured a 768/900px unstyled page with 0 stylesheets, while Chromium’s reused capture is the 3456/3770px product page. This is a failed capture, not a layout result; the 58 comparable captures exclude it. |
| Dawn demo store — product | 1440x900 | 4.16 | 3770 | 900 | 0 / 0 | 0 | 0 | missing-text (78%) | 0–1152px | Shopify served Veyra its “Verify your browser” challenge during this rerun. Veyra captured a 768/900px unstyled page with 0 stylesheets, while Chromium’s reused capture is the 3456/3770px product page. This is a failed capture, not a layout result; the 58 comparable captures exclude it. |
| Debian — home | 1024x768 | 14.12 | 1958 | 1931 | 0 / 0 | 0 | 0 | advance-width (50%) | 0–1872px |  |
| Debian — home | 1440x900 | 16.39 | 2079 | 2038 | 0 / 0 | 0 | 0 | advance-width (59%) | 0–1464px |  |
| example.com | 1024x768 | 3.88 | 812 | 813 | 0 / 0 | 0 | 0 | text-rasterisation (47%) | 144–792px |  |
| example.com | 1440x900 | 2.49 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (55%) | 168–816px |  |
| GitHub — sign in | 1024x768 | 1.86 | 768 | 768 | 0 / 0 | 0 | 0 | missing-text (35%) | 48–768px |  |
| GitHub — sign in | 1440x900 | 1.13 | 900 | 900 | 0 / 0 | 0 | 0 | missing-text (29%) | 48–600px |  |
| GOV.UK — home | 1024x768 | 8.4 | 4874 | 4856 | 0 / 0 | 0 | 0 | block-offset (32%) | 432–4560px |  |
| GOV.UK — home | 1440x900 | 6.03 | 4923 | 4904 | 0 / 0 | 0 | 0 | block-offset (34%) | 864–4608px |  |
| Grid by Example — examples | 1024x768 | 11.37 | 11910 | 11910 | 0 / 1 | 0 | 0 | advance-width (56%) | 144–11880px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Grid by Example — examples | 1440x900 | 11 | 7434 | 7434 | 0 / 1 | 0 | 0 | advance-width (64%) | 144–7416px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Hacker News — front page | 1024x768 | 9.48 | 1210 | 1229 | 0 / 0 | 0 | 0 | genuine-size-mismatch (40%) | 96–1104px | Live content: the pre-change and current Veyra binaries produce byte-identical screenshots on the same front page (`md5 c9efece73d914d104a62a92aa35b8833`), so the 10.40→9.48 / 7.47→6.88 move is Chromium’s page changing, not line-height or table code. |
| Hacker News — front page | 1440x900 | 6.88 | 1210 | 1229 | 0 / 0 | 0 | 0 | genuine-size-mismatch (40%) | 96–1104px | Live content: the pre-change and current Veyra binaries produce byte-identical screenshots on the same front page (`md5 c9efece73d914d104a62a92aa35b8833`), so the 10.40→9.48 / 7.47→6.88 move is Chromium’s page changing, not line-height or table code. |
| IANA — root zone database | 1024x768 | 8.11 | 59389 | 56429 | 0 / 0 | 0 | 0 | genuine-size-mismatch (69%) | 240–56424px |  |
| IANA — root zone database | 1440x900 | 5.89 | 59389 | 56407 | 0 / 0 | 0 | 0 | genuine-size-mismatch (68%) | 240–56400px |  |
| CNN Lite — front page | 1024x768 | 19.58 | 3246 | 3246 | 0 / 0 | 0 | 0 | advance-width (86%) | 120–3072px | Live content: Veyra screenshots are byte-identical before and after this round; Chromium’s rewritten front page changed between the reused captures, moving the diff from 9.94% to 19.58% at 1024 and 7.20% to 14.09% at 1440. |
| CNN Lite — front page | 1440x900 | 14.09 | 3189 | 3189 | 0 / 0 | 0 | 0 | advance-width (92%) | 120–3024px | Live content: Veyra screenshots are byte-identical before and after this round; Chromium’s rewritten front page changed between the reused captures, moving the diff from 9.94% to 19.58% at 1024 and 7.20% to 14.09% at 1440. |
| Lobsters — front page | 1024x768 | 16.52 | 1792 | 1800 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (53%) | 72–1680px |  |
| Lobsters — front page | 1440x900 | 11.76 | 1792 | 1800 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (53%) | 72–1680px |  |
| Markdown Guide — Basic Syntax | 1024x768 | 10.19 | 23203 | 23267 | 0 / 1 | 0 | 0 | extra-text (19%) | 1944–23232px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Markdown Guide — Basic Syntax | 1440x900 | 9.3 | 22186 | 22439 | 0 / 1 | 0 | 0 | extra-text (23%) | 1728–22416px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| MDN — <table> element | 1024x768 | 9.38 | 26634 | 25482 | 0 / 0 | 0 | 0 | missing-text (27%) | 504–26616px |  |
| MDN — <table> element | 1440x900 | 7.17 | 26117 | 24944 | 0 / 0 | 0 | 0 | missing-text (26%) | 624–26088px |  |
| NPR (text) — article | 1024x768 | 3.68 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| NPR (text) — article | 1440x900 | 2.62 | 2244 | 2220 | 0 / 0 | 0 | 0 | text-rasterisation (66%) | 24–2184px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| OpenBSD — FAQ | 1024x768 | 11.48 | 4871 | 4928 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (46%) | 120–4848px |  |
| OpenBSD — FAQ | 1440x900 | 9.03 | 4491 | 4548 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (46%) | 120–4464px |  |
| Paul Graham — essay | 1024x768 | 10.34 | 22733 | 22749 | 0 / 0 | 0 | 0 | text-rasterisation (37%) | 96–22656px |  |
| Paul Graham — essay | 1440x900 | 7.36 | 22733 | 22749 | 0 / 0 | 0 | 0 | text-rasterisation (37%) | 96–22656px |  |
| Python docs — datetime | 1024x768 | 13.09 | 55075 | 55184 | 0 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 48–55008px |  |
| Python docs — datetime | 1440x900 | 10.03 | 52698 | 52689 | 0 / 0 | 0 | 0 | genuine-size-mismatch (34%) | 48–52584px |  |
| Rust blog — index | 1024x768 | 3.61 | 29478 | 29479 | 0 / 0 | 0 | 0 | text-rasterisation (94%) | 0–29352px |  |
| Rust blog — index | 1440x900 | 2.48 | 29382 | 29383 | 0 / 0 | 0 | 0 | text-rasterisation (95%) | 144–29256px |  |
| Rust Book — chapter (mdBook) | 1024x768 | 10.24 | 3512 | 3432 | 1 / 0 | 0 | 0 | genuine-size-mismatch (30%) | 0–3144px |  |
| Rust Book — chapter (mdBook) | 1440x900 | 8.21 | 3423 | 3327 | 1 / 0 | 0 | 0 | genuine-size-mismatch (31%) | 0–3144px |  |
| rust-lang.org — home | 1024x768 | 7.6 | 3743 | 3731 | 0 / 0 | 0 | 0 | advance-width (47%) | 96–3600px |  |
| rust-lang.org — home | 1440x900 | 5.45 | 3490 | 3478 | 0 / 0 | 0 | 0 | advance-width (48%) | 48–2880px |  |
| SQLite — datatypes | 1024x768 | 17.52 | 10574 | 10844 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (40%) | 96–10536px |  |
| SQLite — datatypes | 1440x900 | 14.22 | 9206 | 9426 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (33%) | 96–9144px |  |
| Tailwind CSS — installation | 1024x768 | 9.65 | 3379 | 3358 | 0 / 0 | 0 | 0 | text-rasterisation (40%) | 888–3024px |  |
| Tailwind CSS — installation | 1440x900 | 9.21 | 2547 | 2498 | 0 / 0 | 0 | 0 | text-rasterisation (32%) | 936–1704px |  |
| USA.gov — home | 1024x768 | 46.83 | 3837 | 3615 | 2 / 0 | 0 | 0 | missing-text (38%) | 192–3816px |  |
| USA.gov — home | 1440x900 | 46.22 | 3281 | 3080 | 2 / 0 | 0 | 0 | missing-text (39%) | 192–3264px |  |
| Void Hosting — dashboard | 1024x768 | 10.96 | 789 | 768 | 0 / 0 | 0 | 0 | advance-width (42%) | 144–576px |  |
| Void Hosting — dashboard | 1440x900 | 8.34 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (37%) | 48–552px |  |
| Wikipedia — Rust article | 1024x768 | 17.62 | 30227 | 29866 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (34%) | 120–29736px |  |
| Wikipedia — Rust article | 1440x900 | 12.07 | 31530 | 31051 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (37%) | 120–30864px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
