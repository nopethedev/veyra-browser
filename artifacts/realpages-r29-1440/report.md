# Real-page compatibility sweep

Generated 2026-12-14T11:27:53.026Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| text-rasterisation | 29 | 5,156,945 | markdown-guide@1440, danluu@1440, npr-text@1440, dawn-product@1440, gridbyexample@1440, bootstrap-docs@1440, wikipedia@1440, hackernews@1440 … (+21) |
| advance-width | 27 | 6,629,799 | markdown-guide@1440, danluu@1440, npr-text@1440, dawn-product@1440, gridbyexample@1440, bootstrap-docs@1440, wikipedia@1440, lobsters@1440 … (+19) |
| line-wrap-breakpoint | 27 | 5,248,387 | markdown-guide@1440, danluu@1440, npr-text@1440, dawn-product@1440, gridbyexample@1440, bootstrap-docs@1440, wikipedia@1440, hackernews@1440 … (+19) |
| genuine-size-mismatch | 25 | 10,362,049 | markdown-guide@1440, danluu@1440, dawn-product@1440, gridbyexample@1440, bootstrap-docs@1440, wikipedia@1440, hackernews@1440, lobsters@1440 … (+17) |
| extra-text | 23 | 2,970,651 | markdown-guide@1440, dawn-product@1440, gridbyexample@1440, bootstrap-docs@1440, wikipedia@1440, lobsters@1440, govuk@1440, usagov@1440 … (+15) |
| wrong-image-icon | 23 | 698,409 | markdown-guide@1440, danluu@1440, npr-text@1440, gridbyexample@1440, bootstrap-docs@1440, wikipedia@1440, govuk@1440, usagov@1440 … (+15) |
| missing-text | 22 | 3,859,739 | markdown-guide@1440, dawn-product@1440, gridbyexample@1440, bootstrap-docs@1440, wikipedia@1440, lobsters@1440, govuk@1440, usagov@1440 … (+14) |
| block-offset | 8 | 648,817 | markdown-guide@1440, danluu@1440, bootstrap-docs@1440, govuk@1440, rust-book@1440, mdn-table@1440, openbsd-faq@1440, sqlite-docs@1440 |
| extra-content | 8 | 108,169 | markdown-guide@1440, gridbyexample@1440, bootstrap-docs@1440, usagov@1440, mdn-table@1440, python-docs@1440, craigslist-sites@1440, tailwind-docs@1440 |
| missing-content | 6 | 42,504 | gridbyexample@1440, wikipedia@1440, govuk@1440, mdn-table@1440, voidhosting@1440, tailwind-docs@1440 |
| text-vertical-shift | 5 | 42,682 | markdown-guide@1440, bootstrap-docs@1440, govuk@1440, rust-book@1440, sqlite-docs@1440 |
| colour-background | 4 | 283,125 | bootstrap-docs@1440, lobsters@1440, python-docs@1440, rust-lang@1440 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| text-rasterisation | 13 | markdown-guide@1440, danluu@1440, npr-text@1440, hackernews@1440, govuk@1440, github-login@1440, bootstrap-signin@1440, example@1440 … (+5) |
| advance-width | 7 | dawn-product@1440, gridbyexample@1440, usagov@1440, dawn-collection@1440, craigslist-sites@1440, rust-lang@1440, debian@1440 |
| genuine-size-mismatch | 5 | bootstrap-docs@1440, rust-book@1440, mdn-table@1440, python-docs@1440, iana-root@1440 |
| line-wrap-breakpoint | 5 | wikipedia@1440, lobsters@1440, cern@1440, openbsd-faq@1440, sqlite-docs@1440 |
| font-fallback | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| Markdown Guide — Basic Syntax | 1440x900 | 5.13 | 22186 | 22207 | 0 / 1 | 0 | 0 | text-rasterisation (23%) | 0–21840px | Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff. The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure. |
| Dan Luu — static blog | 1440x900 | 4.66 | 7023 | 7025 | 0 / 0 | 0 | 0 | text-rasterisation (82%) | 0–7008px | `line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px. One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure. |
| NPR (text) — article | 1440x900 | 1.94 | 2244 | 2244 | 0 / 0 | 0 | 0 | text-rasterisation (87%) | 24–2232px | Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px. Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs. |
| Dawn demo store — product | 1440x900 | 2.23 | 3770 | 3780 | 2 / 0 | 0 | 2 | advance-width (63%) | 192–816px | The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium. The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium. Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels. |
| Grid by Example — examples | 1440x900 | 19.29 | 7434 | 7408 | 0 / 1 | 0 | 1 | advance-width (42%) | 120–7320px | The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440. Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left. |
| Bootstrap 5.3 — Getting started | 1440x900 | 4.42 | 4857 | 4853 | 0 / 0 | 0 | 0 | block-offset (37%) | 1752–4728px | The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440). The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur. |
| CNN Lite — front page | 1440x900 | 6.69 | 3190 | 3190 | 0 / 0 | 0 | 8 | advance-width (93%) | 96–2976px |  |
| Wikipedia — Rust article | 1440x900 | 11.74 | 31590 | 30905 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (39%) | 120–30672px |  |
| Hacker News — front page | 1440x900 | 3 | 1244 | 1244 | 0 / 0 | 0 | 0 | text-rasterisation (65%) | 0–1224px |  |
| Lobsters — front page | 1440x900 | 10.83 | 1815 | 1815 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (44%) | 72–1704px |  |
| GOV.UK — home | 1440x900 | 5.76 | 4923 | 4904 | 0 / 0 | 0 | 0 | block-offset (34%) | 888–4608px |  |
| USA.gov — home | 1440x900 | 42.23 | 3324 | 3192 | 2 / 0 | 0 | 0 | missing-text (37%) | 240–3288px |  |
| Rust Book — chapter (mdBook) | 1440x900 | 8 | 3423 | 3323 | 0 / 0 | 0 | 0 | genuine-size-mismatch (34%) | 0–3144px |  |
| MDN — <table> element | 1440x900 | 7.04 | 26117 | 25009 | 0 / 0 | 0 | 0 | missing-text (26%) | 744–26088px |  |
| Python docs — datetime | 1440x900 | 10.07 | 52698 | 52672 | 0 / 0 | 0 | 0 | genuine-size-mismatch (32%) | 48–52560px |  |
| Dawn demo store — collection | 1440x900 | 4.67 | 2508 | 2619 | 1 / 0 | 0 | 2 | advance-width (57%) | 336–888px |  |
| GitHub — sign in | 1440x900 | 1.01 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (45%) | 96–888px |  |
| Bootstrap example — sign in | 1440x900 | 0.21 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (69%) | 240–888px |  |
| example.com | 1440x900 | 2.46 | 900 | 900 | 0 / 0 | 0 | 0 | text-rasterisation (49%) | 168–816px |  |
| CERN — the first web page | 1440x900 | 6.13 | 900 | 900 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (49%) | 168–480px |  |
| W3C CSS2 — property index | 1440x900 | 19.77 | 5430 | 5493 | 0 / 0 | 0 | 0 | text-rasterisation (96%) | 0–5088px |  |
| IANA — root zone database | 1440x900 | 5.55 | 59389 | 59277 | 0 / 0 | 0 | 0 | genuine-size-mismatch (83%) | 144–59256px |  |
| Void Hosting — dashboard | 1440x900 | 5.99 | 900 | 900 | 0 / 0 | 0 | 1 | text-rasterisation (38%) | 48–576px |  |
| craigslist — site list | 1440x900 | 8.84 | 6344 | 6374 | 0 / 0 | 0 | 3 | advance-width (36%) | 24–6240px |  |
| rust-lang.org — home | 1440x900 | 4.83 | 3490 | 3478 | 0 / 0 | 0 | 0 | advance-width (41%) | 240–2880px |  |
| Rust blog — index | 1440x900 | 1.84 | 29382 | 29382 | 0 / 0 | 0 | 0 | text-rasterisation (96%) | 0–29352px |  |
| Tailwind CSS — installation | 1440x900 | 9.16 | 2547 | 2497 | 0 / 0 | 0 | 0 | text-rasterisation (30%) | 936–1704px |  |
| OpenBSD — FAQ | 1440x900 | 8.75 | 4491 | 4548 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (47%) | 120–4464px |  |
| Paul Graham — essay | 1440x900 | 2.49 | 22733 | 22733 | 0 / 0 | 0 | 0 | text-rasterisation (96%) | 96–22680px |  |
| Debian — home | 1440x900 | 13.34 | 2079 | 2019 | 0 / 0 | 0 | 0 | advance-width (61%) | 0–1608px |  |
| SQLite — datatypes | 1440x900 | 14.28 | 9225 | 9444 | 0 / 0 | 0 | 0 | line-wrap-breakpoint (33%) | 96–9072px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
