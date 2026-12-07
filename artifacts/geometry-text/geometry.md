# Real-page geometry classification

Generated 2026-12-07T03:27:47.949717+00:00 from 58 stable captures.

Every matched element by child-index path; off >=2px. A root is an off element whose parent is not off. Table column width: width/x difference inside a table whose own width matches within 2px. Flex sizing: >=2px width/height difference under a flex/grid parent. Percentage/auto width: >=2px width-only difference elsewhere. Margin collapsing: pure y shift whose previous-sibling gap changed. Otherwise vertical offset or other. One dominant class per capture by root count.

## Root counts by sub-class

| sub-class | roots | captures hit |
|---|---:|---|
| other | 867 | 48 |
| table-column-width | 535 | 6 |
| vertical-offset | 130 | 34 |
| flex-sizing | 87 | 31 |
| percentage-auto-width | 69 | 21 |
| margin-collapsing | 46 | 10 |

Total root divergences: **1734**; differing elements: **37272**.

## Captures

| page | viewport | dominant | roots | off elements | counts |
|---|---|---|---:|---:|---|
| markdown-guide | 1024x768 | table-column-width | 83 | 833 | other=14, vertical-offset=1, flex-sizing=4, table-column-width=64 |
| markdown-guide | 1440x900 | table-column-width | 89 | 1031 | other=2, vertical-offset=2, table-column-width=85 |
| danluu | 1024x768 | flex-sizing | 1 | 1 | flex-sizing=1 |
| danluu | 1440x900 | flex-sizing | 1 | 1 | flex-sizing=1 |
| npr-text | 1024x768 | vertical-offset | 4 | 27 | other=1, vertical-offset=3 |
| npr-text | 1440x900 | vertical-offset | 4 | 27 | other=1, vertical-offset=3 |
| dawn-product | 1024x768 | flex-sizing | 2 | 2 | flex-sizing=2 |
| dawn-product | 1440x900 | flex-sizing | 2 | 2 | flex-sizing=2 |
| gridbyexample | 1024x768 | margin-collapsing | 17 | 50 | margin-collapsing=12, other=1, percentage-auto-width=4 |
| gridbyexample | 1440x900 | margin-collapsing | 29 | 86 | margin-collapsing=24, other=1, percentage-auto-width=4 |
| bootstrap-docs | 1024x768 | percentage-auto-width | 18 | 291 | percentage-auto-width=8, other=5, vertical-offset=2, flex-sizing=3 |
| bootstrap-docs | 1440x900 | percentage-auto-width | 13 | 284 | percentage-auto-width=6, other=3, vertical-offset=2, flex-sizing=2 |
| wikipedia | 1024x768 | other | 23 | 3274 | other=19, flex-sizing=2, vertical-offset=2 |
| wikipedia | 1440x900 | other | 29 | 3276 | other=19, flex-sizing=6, vertical-offset=3, percentage-auto-width=1 |
| hackernews | 1024x768 | table-column-width | 119 | 481 | other=22, table-column-width=94, vertical-offset=1, percentage-auto-width=2 |
| hackernews | 1440x900 | table-column-width | 119 | 481 | other=22, table-column-width=94, vertical-offset=1, percentage-auto-width=2 |
| lobsters | 1024x768 | vertical-offset | 3 | 627 | vertical-offset=1, flex-sizing=1, other=1 |
| lobsters | 1440x900 | vertical-offset | 3 | 627 | vertical-offset=1, flex-sizing=1, other=1 |
| govuk | 1024x768 | other | 7 | 349 | other=3, vertical-offset=1, margin-collapsing=1, flex-sizing=2 |
| govuk | 1440x900 | other | 7 | 325 | other=3, vertical-offset=1, margin-collapsing=1, flex-sizing=2 |
| usagov | 1024x768 | other | 6 | 272 | other=3, flex-sizing=3 |
| usagov | 1440x900 | other | 6 | 272 | other=3, flex-sizing=3 |
| rust-book | 1024x768 | flex-sizing | 5 | 175 | other=1, flex-sizing=3, percentage-auto-width=1 |
| rust-book | 1440x900 | flex-sizing | 9 | 234 | other=2, vertical-offset=2, flex-sizing=4, percentage-auto-width=1 |
| python-docs | 1024x768 | other | 4 | 3348 | other=4 |
| python-docs | 1440x900 | other | 4 | 3348 | other=4 |
| dawn-collection | 1024x768 | vertical-offset | 10 | 570 | other=1, flex-sizing=2, vertical-offset=6, margin-collapsing=1 |
| dawn-collection | 1440x900 | vertical-offset | 9 | 569 | other=1, flex-sizing=2, vertical-offset=5, margin-collapsing=1 |
| github-login | 1024x768 | flex-sizing | 2 | 24 | flex-sizing=2 |
| github-login | 1440x900 | flex-sizing | 2 | 24 | flex-sizing=2 |
| bootstrap-signin | 1024x768 | other | 3 | 6 | flex-sizing=1, other=2 |
| bootstrap-signin | 1440x900 | other | 3 | 6 | flex-sizing=1, other=2 |
| example | 1024x768 | other | 1 | 5 | other=1 |
| example | 1440x900 | other | 1 | 5 | other=1 |
| cern | 1024x768 | vertical-offset | 4 | 46 | percentage-auto-width=1, vertical-offset=3 |
| cern | 1440x900 | vertical-offset | 4 | 46 | percentage-auto-width=1, vertical-offset=3 |
| css2-propidx | 1024x768 | table-column-width | 106 | 1588 | vertical-offset=3, other=3, table-column-width=99, percentage-auto-width=1 |
| css2-propidx | 1440x900 | table-column-width | 106 | 1588 | vertical-offset=3, other=2, table-column-width=99, percentage-auto-width=2 |
| iana-root | 1024x768 | other | 283 | 3341 | other=278, vertical-offset=5 |
| iana-root | 1440x900 | other | 283 | 3341 | other=278, vertical-offset=5 |
| voidhosting | 1024x768 | flex-sizing | 1 | 10 | flex-sizing=1 |
| voidhosting | 1440x900 | vertical-offset | 2 | 23 | vertical-offset=1, flex-sizing=1 |
| craigslist-sites | 1024x768 | other | 66 | 1898 | other=57, vertical-offset=9 |
| craigslist-sites | 1440x900 | other | 70 | 1902 | other=57, vertical-offset=13 |
| rust-lang | 1024x768 | flex-sizing | 18 | 82 | flex-sizing=12, other=1, percentage-auto-width=5 |
| rust-lang | 1440x900 | flex-sizing | 18 | 89 | flex-sizing=13, other=1, percentage-auto-width=4 |
| rust-blog | 1024x768 | other | 13 | 19 | flex-sizing=2, other=6, percentage-auto-width=5 |
| rust-blog | 1440x900 | other | 13 | 19 | flex-sizing=2, other=6, percentage-auto-width=5 |
| tailwind-docs | 1024x768 | other | 6 | 503 | other=2, flex-sizing=2, margin-collapsing=1, vertical-offset=1 |
| tailwind-docs | 1440x900 | other | 6 | 536 | other=2, flex-sizing=2, margin-collapsing=1, vertical-offset=1 |
| openbsd-faq | 1024x768 | vertical-offset | 25 | 93 | vertical-offset=19, other=4, percentage-auto-width=2 |
| openbsd-faq | 1440x900 | vertical-offset | 25 | 93 | vertical-offset=19, other=4, percentage-auto-width=2 |
| paulgraham | 1024x768 | other | 4 | 139 | other=3, vertical-offset=1 |
| paulgraham | 1440x900 | other | 4 | 139 | other=3, vertical-offset=1 |
| debian | 1024x768 | percentage-auto-width | 11 | 150 | other=1, vertical-offset=3, percentage-auto-width=5, margin-collapsing=2 |
| debian | 1440x900 | percentage-auto-width | 13 | 160 | other=1, vertical-offset=3, percentage-auto-width=7, margin-collapsing=2 |
| sqlite-docs | 1024x768 | other | 8 | 269 | other=8 |
| sqlite-docs | 1440x900 | other | 7 | 265 | other=7 |
