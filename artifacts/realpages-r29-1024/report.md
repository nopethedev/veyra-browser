# Real-page compatibility sweep

Generated 2026-12-14T11:16:49.486Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| text-rasterisation | 29 | 5,008,683 | markdown-guide@1024, danluu@1024, npr-text@1024, dawn-product@1024, gridbyexample@1024, bootstrap-docs@1024, wikipedia@1024, hackernews@1024 … (+21) |
| advance-width | 28 | 6,769,020 | markdown-guide@1024, danluu@1024, npr-text@1024, dawn-product@1024, gridbyexample@1024, bootstrap-docs@1024, wikipedia@1024, hackernews@1024 … (+20) |
| line-wrap-breakpoint | 26 | 5,258,795 | markdown-guide@1024, danluu@1024, npr-text@1024, dawn-product@1024, gridbyexample@1024, bootstrap-docs@1024, wikipedia@1024, hackernews@1024 … (+18) |
| genuine-size-mismatch | 25 | 10,457,341 | markdown-guide@1024, danluu@1024, dawn-product@1024, gridbyexample@1024, bootstrap-docs@1024, wikipedia@1024, hackernews@1024, lobsters@1024 … (+17) |
| missing-text | 23 | 3,714,744 | markdown-guide@1024, dawn-product@1024, gridbyexample@1024, bootstrap-docs@1024, wikipedia@1024, lobsters@1024, govuk@1024, usagov@1024 … (+15) |
| extra-text | 23 | 3,079,703 | markdown-guide@1024, dawn-product@1024, gridbyexample@1024, bootstrap-docs@1024, wikipedia@1024, lobsters@1024, govuk@1024, usagov@1024 … (+15) |
| wrong-image-icon | 23 | 446,461 | markdown-guide@1024, danluu@1024, npr-text@1024, gridbyexample@1024, bootstrap-docs@1024, wikipedia@1024, govuk@1024, usagov@1024 … (+15) |
| block-offset | 10 | 443,032 | markdown-guide@1024, danluu@1024, bootstrap-docs@1024, govuk@1024, rust-book@1024, mdn-table@1024, python-docs@1024, voidhosting@1024 … (+2) |
| extra-content | 9 | 63,665 | markdown-guide@1024, gridbyexample@1024, wikipedia@1024, govuk@1024, usagov@1024, python-docs@1024, craigslist-sites@1024, tailwind-docs@1024 … (+1) |
| missing-content | 9 | 45,462 | bootstrap-docs@1024, wikipedia@1024, govuk@1024, usagov@1024, rust-book@1024, mdn-table@1024, dawn-collection@1024, tailwind-docs@1024 … (+1) |
| colour-background | 4 | 164,802 | bootstrap-docs@1024, lobsters@1024, python-docs@1024, rust-lang@1024 |
| text-vertical-shift | 4 | 42,939 | bootstrap-docs@1024, govuk@1024, rust-book@1024, sqlite-docs@1024 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| text-rasterisation | 14 | danluu@1024, npr-text@1024, bootstrap-docs@1024, hackernews@1024, govuk@1024, github-login@1024, bootstrap-signin@1024, example@1024 … (+6) |
| advance-width | 7 | markdown-guide@1024, dawn-product@1024, gridbyexample@1024, usagov@1024, dawn-collection@1024, craigslist-sites@1024, debian@1024 |
| line-wrap-breakpoint | 5 | wikipedia@1024, lobsters@1024, cern@1024, openbsd-faq@1024, sqlite-docs@1024 |
| genuine-size-mismatch | 4 | rust-book@1024, mdn-table@1024, python-docs@1024, iana-root@1024 |
| font-fallback | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| Markdown Guide — Basic Syntax | 1024x768 | 5.96 | 23203 | 23203 | 0 / 1 | 0 | 0 | advance-width (25%) | 0–22464px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1024x768 | 6.52 | 7023 | 7025 | 0 / 0 | 0 | 0 | text-rasterisation (82%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1024x768 | 2.73 | 2244 | 2244 | 0 / 0 | 0 | 0 | text-rasterisation (87%) | 24–2232px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1024x768 | 2.95 | 3456 | 3465 | 2 / 0 | 0 | 2 | advance-width (46%) | 192–1032px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1024x768 | 19.61 | 11910 | 11884 | 0 / 1 | 0 | 1 | advance-width (38%) | 120–11808px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1024x768 | 5.41 | 5427 | 5423 | 0 / 0 | 0 | 0 | block-offset (57%) | 1920–5184px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1024x768 | 9.05 | 3323 | 3323 | 0 / 0 | 0 | 8 | advance-width (86%) | 120–3144px |  |
| Wikipedia — Rust article | 1024x768 | 18.16 | 30901 | 29760 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (31%) | 120–29640px |  |
| Hacker News — front page | 1024x768 | 5.42 | 1244 | 1244 | 0 / 0 | 0 | 0 | text-rasterisation (36%) | 0–1224px |  |
| Lobsters — front page | 1024x768 | 15.22 | 1815 | 1815 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (45%) | 72–1704px |  |
| GOV.UK — home | 1024x768 | 8.04 | 4874 | 4855 | 0 / 0 | 0 | 0 | block-offset (33%) | 840–4560px |  |
| USA.gov — home | 1024x768 | 45.03 | 3907 | 3755 | 2 / 0 | 0 | 0 | missing-text (30%) | 264–3888px |  |
| Rust Book — chapter (mdBook) | 1024x768 | 9.96 | 3512 | 3428 | 0 / 0 | 0 | 0 | genuine-size-mismatch (32%) | 0–3144px |  |
| MDN — <table> element | 1024x768 | 9.27 | 26634 | 25550 | 0 / 0 | 0 | 0 | missing-text (25%) | 0–26616px |  |
| Python docs — datetime | 1024x768 | 12.57 | 55075 | 55144 | 0 / 0 | 0 | 0 | genuine-size-mismatch (33%) | 48–55080px |  |
| Dawn demo store — collection | 1024x768 | 5.7 | 2356 | 2443 | 1 / 0 | 0 | 2 | advance-width (55%) | 336–816px |  |
| GitHub — sign in | 1024x768 | 1.66 | 768 | 768 | 0 / 0 | 0 | 0 | missing-text (40%) | 48–768px |  |
| Bootstrap example — sign in | 1024x768 | 0.33 | 768 | 768 | 0 / 0 | 0 | 0 | text-rasterisation (55%) | 168–768px |  |
| example.com | 1024x768 | 3.83 | 812 | 812 | 0 / 0 | 0 | 0 | text-rasterisation (40%) | 144–792px |  |
| CERN — the first web page | 1024x768 | 10.01 | 768 | 768 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (64%) | 72–528px |  |
| W3C CSS2 — property index | 1024x768 | 17.88 | 7919 | 8058 | 0 / 0 | 0 | 0 | text-rasterisation (96%) | 0–7584px |  |
| IANA — root zone database | 1024x768 | 8.16 | 59389 | 59277 | 0 / 0 | 0 | 0 | genuine-size-mismatch (84%) | 144–59256px |  |
| Void Hosting — dashboard | 1024x768 | 6.83 | 789 | 768 | 0 / 0 | 0 | 1 | text-rasterisation (59%) | 24–576px |  |
| craigslist — site list | 1024x768 | 11.06 | 6344 | 6374 | 0 / 0 | 0 | 3 | advance-width (39%) | 24–6240px |  |
| rust-lang.org — home | 1024x768 | 6.92 | 3743 | 3731 | 0 / 0 | 0 | 0 | text-rasterisation (39%) | 0–3528px |  |
| Rust blog — index | 1024x768 | 2.78 | 29478 | 29478 | 0 / 0 | 0 | 0 | text-rasterisation (96%) | 0–29448px |  |
| Tailwind CSS — installation | 1024x768 | 9.76 | 3379 | 3357 | 0 / 0 | 0 | 0 | text-rasterisation (38%) | 888–3024px |  |
| OpenBSD — FAQ | 1024x768 | 11.17 | 4871 | 4928 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (47%) | 120–4848px |  |
| Paul Graham — essay | 1024x768 | 3.5 | 22733 | 22733 | 0 / 0 | 0 | 0 | text-rasterisation (96%) | 96–22680px |  |
| Debian — home | 1024x768 | 10.37 | 1958 | 1903 | 0 / 0 | 0 | 0 | advance-width (39%) | 0–1872px |  |
| SQLite — datatypes | 1024x768 | 17.59 | 10593 | 10863 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (41%) | 96–10560px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
