# YouTube 1280x800 dossier — Veyra vs Playwright (measured this turn)

## Chromium crash cause (fixed)
The browser was not dying on YouTube's JS. With `DEBUG=pw:browser` the last stderr lines were:
`Fontconfig error: Cannot load default config file: File not found` followed by
`FATAL:third_party/skia/src/ports/SkFontMgr_FontConfigInterface.cpp:163] Not implemented.`
and `<process did exit: exitCode=null, signal=SIGTRAP>`. Chromium had no `/etc/fonts/fonts.conf`;
YouTube triggers font fallback, Skia hits the unimplemented path and traps. Fixed rootlessly with
`FONTCONFIG_FILE=artifacts/fonts.conf` pointing at the repo's `assets/fonts`; browser now exits 0.

**Playwright capture:** `artifacts/yt-playwright-1280x800.png` — chromium-1255 headless shell,
`LD_LIBRARY_PATH=artifacts/sysroot/usr/lib/x86_64-linux-gnu`, `FONTCONFIG_FILE=artifacts/fonts.conf`,
`PLAYWRIGHT_BROWSERS_PATH=.pw-browsers`, viewport 1280x800 dsf1 networkidle+3s scrollY 0.

## Measured numbers
| field | Playwright | Veyra | abs delta |
|---|---|---|---|
| ytd-app count | 1 | 1 | 0 |
| ytd-app rect | 0,0 1280x800 | 0,0 1280x800 | 0/0 |
| #page-manager count | 1 | 1 | 0 |
| #page-manager rect | 72,56 1208x176 | 72,112 1208x64 | y 56, h **112** |
| #page-manager display | flex | flex | 0 |
| ytd-rich-item-renderer count | **0** | **0** | 0 |
| inherited custom properties on #page-manager ancestors | **1271** | **0** | **1271** |

Both screenshots were viewed: Chromium paints the masthead, sidebar and the signed-out empty-state card
("Try searching to get started"); Veyra's bitmap is entirely blank white although its DOM boxes exist.
Note: in this sandbox Chromium's signed-out homepage has **no video grid** (0 rich items), so the
"populated grid" premise does not hold for either browser.

## One root-cause mechanism
Upgrade-nested YouTube content never receives its scoped shadow stylesheets: `#page-manager` inherits
**0** custom properties in Veyra versus **1271** in Chromium, so none of ShadyCSS's `:host`/scope rules or
`--var` declarations reach the subtree (`height` 64 vs 176, and the whole UI paints blank white).

## Candidates
(i) Adopted stylesheets not applied to content upgraded inside shadow roots: **implicated** — the
custom-property count is the direct fingerprint (1271 vs 0) and the page-manager height differs by 112 px.
(ii) `var()` resolving against a stale global/incorrect ancestor: **not the primary fault** — with zero
declared custom properties on any ancestor there is nothing to resolve; this is downstream of (i).
(iii) Layout computed before async data and never invalidated: **not implicated** — both browsers report
`ytd-rich-item-renderer` count 0, so there is no async video grid on either side to invalidate.
