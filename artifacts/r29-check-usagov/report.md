# Real-page compatibility sweep

Generated 2026-12-14T11:38:33.875Z at 1024x768 and 1440x900.

Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.

Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.

## Cause ranking (60 stable captures)

| cause | pages | differing pixels | pages hit |
|---|---:|---:|---|
| missing-text | 1 | 542,805 | usagov@1024 |
| extra-text | 1 | 415,303 | usagov@1024 |
| advance-width | 1 | 345,985 | usagov@1024 |
| wrong-image-icon | 1 | 179,697 | usagov@1024 |
| genuine-size-mismatch | 1 | 141,503 | usagov@1024 |
| text-rasterisation | 1 | 124,232 | usagov@1024 |
| line-wrap-breakpoint | 1 | 24,558 | usagov@1024 |
| missing-content | 1 | 16,600 | usagov@1024 |
| extra-content | 1 | 10,751 | usagov@1024 |

Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.

## Text sub-classes (one class per capture)

| sub-class | pages | pages hit |
|---|---:|---|
| advance-width | 1 | usagov@1024 |
| font-fallback | 0 |  |
| genuine-size-mismatch | 0 |  |
| line-wrap-breakpoint | 0 |  |
| text-rasterisation | 0 |  |

For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.

| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---|
| USA.gov — home | 1024x768 | 45.03 | 3907 | 3755 | 2 / 0 | 0 | 0 | missing-text (30%) | 264–3888px |  |

JSON with every error message, request failure, diff region and class band: `report.json`.
