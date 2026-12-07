# Veyra handoff

This is a **work-in-progress checkpoint**, not a finished release. The tree builds,
the workspace tests and testsite pass, and the last real-page sweep is recorded
below. Several fidelity fixes in this checkpoint are deliberately incomplete; the
open blockers are listed first, and the ranked engine gaps are in
[Known gaps](#known-gaps-ranked-by-impact).

## Hard parts / open blockers

Read this before trusting a screenshot or a sweep number.

- **The remaining text pixel error is glyph rasterisation, not advances.** A
  font probe on DejaVu Serif/Sans at 16, 18, 19 and 13.33px returns identical
  Chrome/Veyra advance widths, and a per-character probe returns the same
  integer x positions for every non-space character. Splitting the old
  `text-size-weight` bucket by band geometry gives **text-rasterisation 22, advance-width 17,
  genuine-size-mismatch 11, line-wrap-breakpoint 10, font-fallback 0** over the
  60 stable captures (one dominant sub-class per capture). The advance bands are
  icons, Arabic ligature edges and block offsets; no Latin advance bug is visible.
  Same-position glyphs still differ in coverage because fontdue does not hint
  outlines the way FreeType does. **Native font metrics/hinting is the real
  blocker for the residual text pixels**; adding FreeType is out of scope here,
  so no new dependency was added.
- **`line-height: normal` is now resolved from font metrics.** Chromium does not
  use 1.2em: at 16px DejaVu it is 19px, at 13.33px it is 15px. The cascade still
  stores 1.2em as a placeholder, but layout now asks the font system for the
  rounded ascent + descent + line gap everywhere (line boxes, form controls,
  list markers, flex text). Median document-height error moved 0.446% → 0.367%
  on that sweep; the geometry round below then measured 0.391% all / 0.440%
  stable, with the stable pixel median unchanged (8.620%).
- **Fractional line-heights were accumulating vertical error.** Blink stores
  used lengths in 1/64px LayoutUnits; Veyra kept the computed float. On
  blog.rust-lang.org `line-height: 43.2px` made every one of its 404 post rows
  0.0125px too tall, drifting 5px past Chromium by the end of the list. Layout
  now truncates the used line-height to 1/64px; the same probe returns the exact
  Chromium document height (28,752.172px), and the dedicated regression test
  asserts 43.2px becomes 43.1875px. This is the first geometry sub-class fixed
  from the box classifier, not a text-rasterisation change.
- **Remaining line-break differences are layout-driven, not shaping.** NPR,
  CERN and OpenBSD rows differ where a container's width or vertical position
  differs; the text itself advances correctly. Treat further wrap work as a
  layout-width/positioning task rather than a glyph-metrics task.
- **GTM's callback chain runs away on usa.gov.** The page now renders instead of
  timing out, but GTM still reports two step-limit errors and its timer/tag queue
  is the known runaway callback. The interpreter resets the budget per callback;
  the underlying re-arm loop has not been root-caused. usa.gov remains the worst
  page at 46.8% pixel diff.
- **IANA's table rows are still wrong, and its DataTables never initialise.**
  Rows and cells paint, but widths/row heights still differ (IANA is 5.0% shorter
  than Chromium with an 8.2% pixel diff), and the TLD page's search/filter is
  dead because the DataTables script fails. Treat this as two gaps: table layout
  and the missing DOM/JS surface the script expects.
- **Android is usable but unfinished.** GameActivity now provides a real editor:
  typing a URL and typing into a page field with the on-screen keyboard both
  work, including Go submission and backspace. Not done: IME composition styling,
  Bing (stack overflow in the 1 MB `android_main` thread), physical ARM testing,
  text selection, and most browser chrome. See [Android](#android).

## What this is

Veyra is an independent desktop web browser with its own networking, HTML, CSS,
layout, painting and JavaScript engine. There is no Chromium/Gecko/WebKit, Servo,
Electron, Tauri, V8, SpiderMonkey or QuickJS in the dependency tree. The engine is
roughly 65,000 lines of Rust across eleven library crates plus the root `veyra` binary.

At the top level:

- `src/main.rs` parses the CLI (`shot`, `eval`, `dump`, `boxes`, `fetch`, `ui`).
- `veyra-shell` owns the minifb window, tabs, browser chrome and the optional wgpu presenter.
- `veyra-gpu` draws display lists through wgpu and also backs the WebGL 1 implementation.
- `veyra-engine` ties a page together: navigation, DOM bindings, events, fetch/cookies, scripts.
- `veyra-net` is the HTTP/1.1 + rustls client, with cookies, cache, redirects and gzip/deflate.
- `veyra-html` is the tokenizer and tree builder; `veyra-dom` is the DOM, selectors and events.
- `veyra-css` parses stylesheets and runs the cascade/computed-style engine.
- `veyra-layout` builds boxes and does block, inline, flex, grid and table layout, text shaping and line breaking.
- `veyra-paint` is the software RGBA rasterizer plus SVG, Canvas 2D and font rasterization.
- `veyra-js` is the lexer, parser, interpreter/bytecode VM and JavaScript builtins.
- `veyra-common` has geometry, colours, URLs and JSON shared by the rest.

### How a page gets to the screen

1. `veyra-net` fetches the document (or `file:` URL).
2. `veyra-html` tokenizes it and builds a document with `veyra-dom`.
3. The engine collects inline and linked CSS; `veyra-css` parses it, matches selectors,
   resolves variables/`calc()` and produces computed styles.
4. `veyra-layout` walks the styled tree into boxes, measures text through the shared
   font system, and lays out block/inline/flex/grid/table formatting contexts. Geometry
   is also cached for `getBoundingClientRect`, `client*` and `scroll*`.
5. `veyra-paint` turns the layout and paint order into display commands and rasterizes
   them into an RGBA buffer. The window shell can present that buffer directly on the
   CPU, or `veyra-gpu` can draw the recorded display list through wgpu.
6. Headless commands (`shot`, `eval`, `boxes`) use the same engine without opening a
   window. `shot` is how the comparison scripts capture Veyra.

## Build, run and test

All commands below are run from the repository root. Linux is the supported development
host in this checkpoint.

### Build and tests

```bash
cargo build --release -p veyra
cargo test --workspace
```

The release binary is `target/release/veyra`. For the complete release build, plain
`cargo build --release` is equivalent for the binary.

Useful headless commands:

```bash
./target/release/veyra shot https://example.com /tmp/example.png --width 1440 --height 900 --wait 6000
./target/release/veyra eval https://example.com 'document.title' --width 1024 --height 768 --wait 4000
./target/release/veyra boxes https://example.com
./target/release/veyra dump https://example.com
```

A page can be opened in the window with:

```bash
./target/release/veyra https://example.com
# or force the software presenter:
VEYRA_RENDERER=cpu ./target/release/veyra https://example.com
```

### Browser-comparison harness

Chromium is installed through Playwright into the workspace so the comparison scripts
do not depend on a system browser:

```bash
npm ci
PLAYWRIGHT_BROWSERS_PATH="$PWD/.pw-browsers" npx playwright install chromium
```

The sandbox is missing several Chromium system libraries. Extract them into the
gitignored `artifacts/sysroot`:

```bash
python3 artifacts/fetch-libs.py
```

The comparison commands need Playwright's Chromium plus that sysroot and the repository
font config:

```bash
export PLAYWRIGHT_BROWSERS_PATH="$PWD/.pw-browsers"
export PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1
export LD_LIBRARY_PATH="$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
export FONTCONFIG_FILE="$PWD/artifacts/fonts.conf"
```

`FONTCONFIG_FILE` is not optional: without it Chromium has no usable fonts in this
sandbox and every text/layout comparison tests a different font than Veyra.

The box-geometry classifier runs over an existing sweep report and writes one
dominant sub-class per capture:

```bash
node scripts/geometry_sweep.mjs \
  --report=artifacts/realpages-text/report.json --out=artifacts/geometry-text
```


### Software Vulkan / WebGL

The headless machine has no hardware GPU. GPU-backed paths (wgpu presentation and the
WebGL 1 implementation) are validated with **lavapipe**, Mesa's software Vulkan driver.
The extracted driver lives in the gitignored `artifacts/gpu-sysroot`; it was built from
Ubuntu's `mesa-vulkan-drivers`, `libvulkan1` and `libllvm17t64` packages. Point the
Vulkan loader at the lavapipe ICD and put its libraries on the loader path:

```bash
export VK_ICD_FILENAMES="$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_icd.x86_64.json"
export LD_LIBRARY_PATH="$PWD/artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu:$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
```

The repo does not contain a script that downloads `gpu-sysroot`; recreate it by
downloading those Ubuntu `.deb` packages and extracting them there with
`dpkg-deb -x`, preserving the `usr/...` layout. There is **no hardware-GPU validation**
in this checkpoint, and lavapipe is not a substitute for testing on a real GPU.

There is no `VEYRA_WEBGL` switch. WebGL is requested by page JavaScript through
`getContext`; whether it gets an adapter depends on wgpu seeing the Vulkan ICD above.
If lavapipe is not on the loader path, `getContext` returns null and the testsite's
WebGL check fails rather than silently drawing nothing.

To exercise WebGL separately:

```bash
node scripts/webgl_shots.mjs
```

That script starts its own testsite server, builds Veyra and `shotdiff`, records both
engines, and writes to `artifacts/webgl-lab/`. It needs the lavapipe variables above.

### Testsite

`testsite` is a dependency-free Node server with about 150 JavaScript, DOM, Web API,
CSS, image, SVG, form and network checks. Start it and evaluate the page:

```bash
node testsite/server.js            # serves http://127.0.0.1:7013
./target/release/veyra eval http://127.0.0.1:7013/ 1 --console --after 40000 \
  | grep VEYRA-RESULTS
```

Run the in-page tests with the sysroot/lavapipe variables exported if you want the
WebGL context check to see an adapter. The expected final line in this checkpoint is:

```text
VEYRA-RESULTS {"done":true,"pass":150,"fail":0,"total":150,"failures":[]}
```

`node scripts/testsite_shots.mjs` is a different tool: it starts its own server at port
7123, builds `shotdiff`, and writes viewport screenshots/diffs under
`artifacts/testsite-shots/`. It is a visual comparison, not the 150-check result.

### Layout conformance and single fixtures

```bash
node scripts/layout_conformance.mjs             # all cases
node scripts/layout_conformance.mjs margin flex # selected groups
```

This writes fixtures to `tests/conformance/` and results to
`artifacts/layout-conformance.json`. The final run in this checkpoint reported
**110/110 cases matching Chromium** at a 1.5px tolerance.

Run one Rust regression directly with a test-name filter, for example:

```bash
cargo test -p veyra-layout hyphenated_flex_item_fits_its_max_content_width
cargo test -p veyra-paint web_fonts_use_hinted_base_advances
```

For a single browser fixture, `veyra eval` is usually faster than the full harness:

```bash
./target/release/veyra eval http://127.0.0.1:7020/fixture.html \
  'JSON.stringify(document.querySelector("#target").getBoundingClientRect())' \
  --width 1024 --height 768 --wait 500
```

## The number that matters: real-page sweep

The fidelity metric is the full-page screenshot difference between Chromium and Veyra
on six public pages at two viewports (twelve combinations). The script is
`scripts/realpages_shots.mjs`.

Run it with the Playwright sysroot, font config and lavapipe environment:

```bash
export NODE_PATH="$PWD/node_modules"
export PLAYWRIGHT_BROWSERS_PATH="$PWD/.pw-browsers"
export PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1
export LD_LIBRARY_PATH="$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
export FONTCONFIG_FILE="$PWD/artifacts/fonts.conf"
export VK_ICD_FILENAMES="$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_icd.x86_64.json"

node scripts/realpages_shots.mjs
# one page while iterating:
node scripts/realpages_shots.mjs --only=gridbyexample --wait=6000
```

It writes:

- `artifacts/realpages/chrome-<page>-<viewport>.png`
- `artifacts/realpages/veyra-<page>-<viewport>.png`
- `artifacts/realpages/report.json` — every console error, failed request and diff region
- `artifacts/realpages/report.md` — generated summary table

Screenshots use Chromium full-page capture and Veyra's whole layout height; diffs use
`shotdiff --pad`, so differing document heights are not treated as a crash.

### Second round, 2026-12-06 (fresh captures)

`artifacts/realpages-r3/` (new build) and `artifacts/realpages-r3prev/` (the
first round's build) were diffed against the same fresh Chromium captures:
**median 9.71% → 9.20%** over 62 combinations (15 better, 12 worse), median
document-height error **2.00% → 1.07%**. That build had the small-text
line-height, form-control, `valign` and `:invalid` fixes; the image
`max-width`, `dvh`, clipped-overflow, float-width and clearfix fixes landed
after it and are not in these numbers (rust-lang.org 4,064 → 3,736 px vs
3,703; Tailwind 7,465 → 3,358 vs 3,379; GOV.UK 2,409 → 5,562 vs 4,874).
Reusing old Chromium captures for news pages is unreliable: CNN's
headlines change within hours.

### Last measured sweep: 2026-12-06 (wide, 31 sites)

`node scripts/realpages_shots.mjs --set=wide` runs the six pages below plus 25
more (news, wiki, forum, government, docs, shop category, login forms, plain
HTML, table-heavy, dash.voidhosting.vip). The checkpoint build (c6eb62d) and the
current build were diffed against **the same** Chromium captures
(`--chrome-from`). Reports: `artifacts/realpages-before/` and
`artifacts/realpages-after/` (screenshots are not committed).

- **Median over 59 comparable combinations: 10.90% → 9.28%**; 35 better, 7 worse.
- Original six pages: median 8.70% → 7.73% (Bootstrap 9.54 → 7.14, Dan Luu 10.91 → 8.84).
- Median document-height error vs Chromium: 1.74% → 1.53%.
- Worst: rust-lang.org 51.29% (still ~360 px too tall; see gaps).
- usa.gov used to time out (>180 s); it now renders (52%, two GTM step-limit errors).
- Pixel diff can rise while layout improves: IANA 4.2% → 8.2% because the
  old render was 2× too tall (120,671 px, mostly blank) and is now 58,214 px vs
  Chromium's 59,389. The W3C property table (13.3 → 17.8%) now draws its
  `table[border]` cell borders, but its widths still differ.
- Got worse in height: Paul Graham 24,677 → 25,768 px (Chromium 22,703),
  Tailwind 5,265 → 7,465 (Chromium 3,379), Debian 2,426 → 2,899 (1,958).
  Not root-caused yet.

Fixes in this round, with the pages that showed each bug: underline gaps
between words (~7 pages), ligature "fi" painted as "f nd" (GOV.UK, Rust Book,
rust-lang), top-level `await` (MDN, Dawn ×2), table rows/cells (HN, IANA, W3C),
`<br><br>` (Dan Luu, Paul Graham), `vertical-align: middle` line height
(rust-lang, Rust blog), stacked left floats (SQLite), `link.disabled`
(mdBook), `gap: calc()` (Tailwind 4), flex max-width + auto margins
(Bootstrap/Markdown Guide navbars), quadratic string `+=` and registry
compaction (usa.gov), `export async function` (Void Hosting), `<a>` without
href styled as a link, SVG `em` sizes (CNN), Dan Luu's 38 px SWE-Bench row.

### Fourth round, 2026-12-06 (same Chromium captures)

`artifacts/realpages-baseline/` (before this round) and `artifacts/realpages-after/`
(final build) were both diffed against the fresh baseline Chromium captures with
`--chrome-from`. The compact visual index is `artifacts/realpages-contact.png`
(31 pages, Chrome vs Veyra, regenerate with `scripts/realpages_contact.mjs`).

- **Median over 60 stable combinations: 8.625% → 8.620%** (6 better, 10 worse,
  44 effectively unchanged). All 62 measured combinations report 8.625% → 9.025%,
  but CNN is not comparable: its live “Latest Stories” list gained one headline
  between the Chromium and Veyra captures, shifting the whole list by 32 px. The
  handoff warning about news pages still applies.
- Median absolute document-height error: 0.367% → 0.367%; most pages were already
  close, and the large Wikipedia correction is balanced by small moves elsewhere.
- Four of the five named height outliers are now within 21 px of Chromium:
  rust-lang.org 3,731 vs 3,743 (1024) and 3,478 vs 3,490 (1440); Tailwind
  3,358 vs 3,379 and 2,498 vs 2,547; Paul Graham 22,749 vs 22,733; GOV.UK
  4,856 vs 4,874 and 4,905 vs 4,923. **Debian remains 59-74 px shorter**:
  1,899 vs 1,958 and 2,005 vs 2,079 (it was 102/87 px too tall before the
  `@import` fix).
- Wikipedia was the largest remaining height outlier, not the old handoff list:
  37,457 vs 30,227 at 1024 before, **29,909 vs 30,227 (−1.1%) after**. Its pixel
  diff rose 14.35% → 17.40% because the references now balance into two correct
  columns about 900 px above Chromium's, while the sections above them are still
  shorter. The layout is right; the vertical offset is not.

Fixes this round, ranked by pages where the sweep showed an effect:

1. **Multi-column fragmentation through one wrapper block** (Wikipedia, 2/31
   combinations): a column box wrapping one `<ol>`/`<ul>` now deals that list's
   items, rather than seeing one child and falling back to a single column.
2. **Recursive `@import` stylesheet loading and lazy print stylesheets** (Debian,
   2/31 combinations, −9.31 and −10.55 points; Python docs gained about 1 point):
   imported sheets apply in source order, cycles and media are handled, and
   `media="print" onload="this.media='all'"` links activate after load.
3. **SVG compact arc flags and lowercase `viewbox`** (Dawn, 2/31 combinations):
   account and cart header icons paint again; the net pixel score was flat because
   the reference shape metrics moved at the same time. The **search icon is still
   blank** — the cross-SVG `<symbol>` support added here works on a local sprite
   fixture, but did not restore Dawn's icon and could not be diagnosed further
   because `dawn.dev` DNS stopped resolving during the pass.
4. **Shaped-glyph painting** (every page using a downloaded web face, in
   principle): measurement and painting now share one Rustybuzz run and standard
   ligatures stay on; the `fi` glyph-id rasterisation has a unit test. On this
   sweep the headline median was neutral; HN +0.90 and Lobsters +0.65 are the main
   regressions, while the sampled GOV.UK/Rust Book/Tailwind pages were flat.
5. **Cross-SVG symbol sprites** (unproven on the sweep, 0/31 visible changes): a
   hidden document sprite is copied into any inline SVG with `<use>`, with a
   layout fixture and a local Chrome/Veyra screenshot check. Treat this as a
   correctness fix awaiting a live sprite page that actually exercises it.

### Fifth round, 2026-12-06 (text sub-classes and normal line-height)

`artifacts/realpages-after/` (previous build) and `artifacts/realpages-text/`
(this build) each contain 31 pages × 2 viewports. Both were captured against
**fresh** Chromium screenshots; live content therefore differs on Wikipedia,
CNN, HN and MDN, and only the 60 stable captures are used for the headline
numbers.

- **Median over 60 stable combinations: 8.620% → 8.620%** (5 better, 7 worse,
  48 unchanged). All 62 combinations report 8.935% → 8.620%, but that move is
  CNN's content stabilising (19.84%/14.04% → 9.94%/7.20%), not this change.
- **Median absolute document-height error: 0.446% → 0.367%.**
- Text sub-classes, one dominant class per capture: **text-rasterisation 22,
  advance-width 16, genuine-size-mismatch 12, line-wrap-breakpoint 10,
  font-fallback 0**. The old any-band ranking put every class on 50+ pages and
  made advance look dominant; it was measuring icons, RTL edges and shifted
  blocks, not Latin advances. A Chrome/Veyra font probe now includes line-height:
  DejaVu Serif/Sans total widths match exactly at 16/18/19/13.33px, and non-space
  character x positions match at integers, and normal line-height matches 19/19/15/22px
  after the fix (before it, Veyra returned 19.2/19.2/16/22.8).
- **Worse pages:** Lobsters 1024 **16.58% → 16.77% (+2,815 px)** and 1440
  **11.79% → 11.93% (+2,941 px)**. A same-content A/B with the pre-change binary
  (`dc7542e`) produced byte-identical screenshots (md5
  `f37b704f7e5ea1f7d009391066697c82`) and identical geometry (`doc=1799`,
  `ol=1556.98046875`, first eight `li` heights equal), so the 4px move from
  1800 to 1796 was live Lobsters content, not a code regression. Wikipedia 1024 moved
  17.67% → 18.10% (+246,896 px), but Chromium's own capture height changed
  30,227 → 30,841 px between runs, so that is live content. Gridbyexample
  (+0.01 pp, 1,071–1,219 px), Bootstrap Docs 1024 (+0.04 pp, 2,223 px) and MDN
  table 1440 (+0.05 pp, 18,804 px) all kept the same Veyra height; the moves are
  below 0.05 pp and are not attributed to this change.
- **Better pages:** HN 1024 10.55% → 9.95% and 1440 7.58% → 7.15%; Wikipedia
  1440 12.63% → 12.06%; Bootstrap Docs 1440 6.10% → 5.85%; MDN table 1024
  9.39% → 9.35%.

What changed in the engine:

1. **`line-height: normal` uses rounded font metrics.** The cascade's 1.2em
   placeholder is resolved in layout through `FontMetrics::normal_line_height`
   for every line box, inline token, form control and list marker. Chromium's
   probe values are now exact for DejaVu, Verdana fallback and Times/Georgia
   aliases at 10–19px.
2. **The pixel classifier splits the old text bucket.** `diff_classes` now
   measures line runs, median pitch and horizontal extents per 24px band and
   assigns advance-width / line-wrap / genuine-size / rasterisation; a per-capture
   dominant class is written to `report.json`. `font-fallback` stays zero because
   the sweep has only DejaVu installed and pixels cannot separate a missing face
   from FreeType/fontdue rasterisation.

### Sixth round, 2026-12-07 (geometry sub-classes and fractional line-height)

`scripts/geometry_sweep.mjs` samples every element's client rect in Chromium and
Veyra for the 60 stable captures, matches them by child-index path, rejects a
capture when more than 1% of matched tags disagree, and assigns every **root**
divergence (an off box whose parent is not off) to one sub-class. A table column
counts only when the table's own width agrees within 2px; an auto table that
changed width is following its content, not redistributing a fixed width. MDN
table was rejected for unstable DOM, leaving 58 captures. Baseline report:
`artifacts/geometry-text/`.

| sub-class | pages | pages hit |
|---|---:|---|
| other | 25 | IANA, CSS2 property index, craigslist, Shopify, Python docs, GOV.UK, USAGov, Tailwind, Paul Graham, SQLite … |
| flex-sizing | 12 | Danluu, Lobsters, Rust Book, Dawn collection, GitHub login, Voidhosting, rust-lang |
| vertical-offset | 10 | Rust blog, OpenBSD FAQ, NPR, CERN, Dawn collection, Voidhosting |
| table-column-width | 5 | Markdown Guide, Hacker News, CSS2 property index (1440) |
| percentage-auto-width | 4 | Bootstrap Docs, Debian |
| margin-collapsing | 2 | Grid by Example |

`other` is the largest bucket but not one mechanism: 282 of its roots are IANA's
uninitialised table/header geometry, 102 are CSS2's auto table width, 65 are
craigslist's Leaflet pins, and the rest are container heights. The largest named
class was flex-sizing (12), but its roots are mostly 1–8px width changes on
text-bearing flex items (Tailwind's nav rows, Danluu's links), i.e. text advance
inside a flex item, not a shared basis/grow/shrink error. The first class with one
proven mechanism was **vertical-offset**.

What was actually wrong: Blink stores used lengths in LayoutUnits of 1/64px and
truncates a fractional computed line-height. Blog.rust-lang.org sets
`line-height: 43.2px`; Veyra used 43.2, Chromium 43.1875, so each of the 404 post
rows was 0.0125px too tall and the list ended 5px lower than Chromium. Layout now
truncates the used line-height to 1/64px (`quantize_line_height`). A same-page
probe after the change returns the exact Chromium document height
(28,752.172px); the regression test asserts 43.2px becomes 43.1875px.

`artifacts/realpages-geometry/` is this build, against fresh Chromium captures:

- **Median over 60 stable combinations: 8.620% → 8.620%**; all 62 combinations
  also 8.620% → 8.620%. Over the 60 stable captures 13 got better, 9 got worse
  and 38 were unchanged.
- **Median absolute document-height error: 0.367% → 0.391% all 62;
  0.429% → 0.440% over the 60 stable.** Rust blog improved from +6px to +1px at
  both widths; Lobsters moved 1796 → 1799px (+7 vs Chromium's 1792, from +4), and
  Python docs 1024 moved −14px. The headline median is flat; this is a correctness
  fix, not a median win.
- **Worse pages:** Hacker News 1024 **9.95% → 10.40% (+5,589 px)** and 1440
  **7.15% → 7.47% (+5,607 px)**; both engines re-captured at 1210px height, so the
  move is code-attributable to the changed line boxes. rust-lang 1440
  **5.35% → 5.45% (+4,799 px)**, MDN table 1024 **9.35% → 9.38% (+6,466 px)** and
  Grid by Example 1024 **11.32% → 11.36% (+5,663 px)** keep the same document
  heights in both engines. USAGov +0.04pp (+1,440/+1,756 px), Bootstrap Docs 1024
  +0.02pp (+851 px), Debian 1440 +0.01pp (+171 px).
- **Better pages:** Rust blog 1024 **5.55% → 3.61% (−1.94 pp)** and 1440
  **3.90% → 2.47% (−1.43 pp)**, heights 29,479/29,383 against Chromium's
  29,478/29,382; Wikipedia 1024 18.10% → 17.52% (Chromium's own height fell 614px,
  Veyra 6px; live content); MDN table 1440 7.35% → 7.11%; Lobsters 16.77% → 16.55%
  and 11.93% → 11.77%; Bootstrap Docs 1440 5.85% → 5.74%; Python docs 1440
  10.03% → 9.96%.
- Text classes on the same run: **text-rasterisation 22, advance-width 17,
  genuine-size-mismatch 11, line-wrap-breakpoint 10, font-fallback 0**.

The Lobsters 4px questioned after the fifth round was **not** a bug and not a
rounding fix: replaying the pre-change and current binaries on the same live page
gave identical screenshots (md5 `f37b704f7e5ea1f7d009391066697c82`) and identical
geometry (`doc=1799`, `ol=1556.98046875`), so the old 1800 → 1796 swing was the
page's live content. The new 1799 above is the same +7px that build always had.

## Android

The Android app is a separate target, not the desktop shell ported over:
`veyra-shell` stays desktop-only, while `android/` is a small GameActivity
shell that embeds the real engine and paints into a software RGBA surface.

It currently has exactly three chrome pieces: a URL bar that shows the committed
URL, a shell Back button, and a loading bar. There are no tabs, settings, zoom,
persistence or favicons. The page viewport starts below the chrome.

### Activity and IME path

The app uses **AndroidX `GameActivity`** through `android-activity`'s
`game-activity` feature, not NativeActivity and not the hidden-`EditText`
fallback. `GameActivity` owns a real editor/`InputConnection`, which is what
makes the system keyboard stay up. Rust receives `TextInputState` and routes it
to whichever owner has focus:

- **URL bar focus:** the draft is the IME state. Go commits it; empty input
  dismisses the keyboard. A bare `localhost` (or `localhost:port`) is treated as
  `http://` because it is a development host.
- **Page field focus:** the focused page input is mirrored into the IME editor.
  Because the engine's public editing API is selection + insertion, the bridge
  selects the field (Ctrl+A) and inserts the IME's full current text; an empty
  state sends Backspace. This is honest but blunt: caret/selection inside a page
  field and IME composition styling are not preserved.
- **Actions:** non-multiline fields use `TextInputAction::Go`; the same action
  submits the URL bar and submits a focused page form. Multiline fields request
  no action.
- **Window:** `adjustResize` plus a fullscreen AppCompat theme; Back on the shell
  calls history back.

### Pinned versions and reproducible build

Pinned: **NDK r27c**, API **24**, JDK **17**, Android SDK **platform 34 /
build-tools 34.0.0**, **Gradle 8.7**, **AGP 8.5.2**, AndroidX
**games-activity 4.4.0**, `android-activity` **0.6.1** (`game-activity`
feature), and `android_logger` 0.14. The NDK archive URL is immutable.

Prerequisites are JDK 17, the SDK packages, and the two Rust targets:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
curl -fL https://dl.google.com/android/repository/android-ndk-r27c-linux.zip -o /tmp/android-ndk-r27c-linux.zip
unzip -q /tmp/android-ndk-r27c-linux.zip -d /tmp
rm /tmp/android-ndk-r27c-linux.zip

curl -fL "https://api.adoptium.net/v3/binary/latest/17/ga/linux/x64/jdk/hotspot/normal/eclipse" -o /tmp/jdk17.tar.gz
mkdir -p /tmp/jdk17 && tar xzf /tmp/jdk17.tar.gz -C /tmp/jdk17 --strip-components=1

export JAVA_HOME=/tmp/jdk17
export ANDROID_HOME=/tmp/android-sdk
export ANDROID_SDK_ROOT=/tmp/android-sdk
mkdir -p "$ANDROID_HOME/cmdline-tools"
curl -fL https://dl.google.com/android/repository/commandlinetools-linux-11076708_latest.zip -o /tmp/cmdline-tools.zip
unzip -q /tmp/cmdline-tools.zip -d "$ANDROID_HOME/cmdline-tools"
mv "$ANDROID_HOME/cmdline-tools/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"
yes | "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" --sdk_root="$ANDROID_HOME" --licenses
"$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" --sdk_root="$ANDROID_HOME" \
  "platform-tools" "platforms;android-34" "build-tools;34.0.0"
```

Then one command at the repository root:

```sh
export ANDROID_NDK_HOME="$PWD/android/android-ndk-r27c"
./scripts/android-apk.sh
```

`scripts/android-apk.sh` builds both Rust ABIs (`arm64-v8a` and `x86_64`),
copies the libraries into the Gradle module, packages and signs the APK, and
copies it to `android/target/release/apk/veyra.apk`. It downloads Gradle 8.7 to
`/tmp` if it is missing and creates a local debug-only signing keystore under
`android/` on first use. Neither the keystore nor `jniLibs` is committed.

The current APK is **19,207,504 bytes** (about 18.3 MiB), signed with APK
signature v2. It is a universal APK carrying both ABI libraries. The
package is `org.veyra.browser`; the launcher activity is
`com.google.androidgamesdk.GameActivity`.

```sh
adb install -r android/target/release/apk/veyra.apk
adb shell am start -n org.veyra.browser/com.google.androidgamesdk.GameActivity
```

### What was actually verified

Verified on a headless **API 34 x86_64 emulator** (1080x2340), not on a phone:

- **URL-bar IME:** tapped the URL bar, typed `example.com` and `iana.org` by
  tapping the on-screen keyboard, and submitted with the keyboard Go arrow.
  `dumpsys input_method` reported `mInputShown=true`; both pages loaded and the
  URL bar showed the committed `https://` URL. Screenshots:
  [keyboard up while typing `iana.org`](android/ime-url.png) and the
  [loaded page](android/iana-loaded.png).
- **Page-field IME:** loaded a local form, tapped its text input, observed the
  caret and `mInputShown=true`, typed `com` on the software keyboard, watched
  the field update to `com`, pressed Go, and saw the form submit to
  `/search?q=com`. Backspace changed `com` to `co` with the keyboard still up.
  Logcat showed `url=false, page=true` for each state. Screenshots:
  [field focused, keyboard up, `com` typed](android/ime-page.png),
  [form submitted](android/page-submitted.png), and
  [backspace to `co`](android/page-backspace.png).
- **Chrome:** the URL bar tracked `http://localhost/` and
  `http://localhost/search?q=com`; the shell Back button returned from the
  search result to the form; the loading bar was visible while the IANA TLD
  table was still building. Screenshots:
  [loading bar](android/loading.png) and
  [shell Back returned to the form](android/shell-back.png).
- **Navigation:** example.com, iana.org, IANA's Root Zone page and the TLD table
  all rendered; tapping IANA links and a vertical drag worked.

Not verified, or known broken:

- Physical ARM phone, hardware keyboard, non-Latin/IME composition and preedit
  styling, page-field caret/selection, and IME actions other than Go.
- `bing.com` crashes the app with a SIGSEGV: "stack pointer is not in a rw map;
  likely due to stack overflow" on the 1 MB `android_main` stack. Desktop
  `veyra boxes bing.com` succeeds, so this is an Android entry-thread stack
  limit, not the engine's network path.
- The emulator's `/system/etc/hosts` is read-only, so local-host tests use
  `adb reverse` and the `localhost` URL rule instead.
- The APK is large and signed only with a local development key; no Play Store packaging,
  adaptive icon, splash screen, crash reporting or 64-bit-only split was done.

## Known gaps, ranked by impact

Ranked by how many of the 31 sweep pages each one visibly affects.

1. **Glyph metrics and text layout** — every page. Shaped runs now keep
   ligatures and paint their glyph ids; what remains is font metrics, kerning and
   the small HN/Lobsters width drift seen in this round.
2. **Missing icons** — Wikipedia's masked icons and grey tab bar, Dawn's search
   icon (account/cart now paint; the search sprite is still unresolved), Lobsters
   logo.
3. **Lazy/late images** — Markdown Guide, Dawn collection product images,
   Debian's DebConf photo, Paul Graham's image-map nav.
4. **Page structure differences** — MDN's table page is 12.8% shorter than
   Chromium, usa.gov is 5.8% shorter with its 46.8% pixel diff, IANA is 5.0%
   shorter; Debian header, Tailwind sidebar/step list and OpenBSD still collapse.
5. **`tbody`/`thead` `getBoundingClientRect` is 0×0** — every table page (HN,
   IANA, Markdown Guide); a DOM-API gap, not a paint one.
6. **Floats before a block whose top margin collapses through `body`** sit
   16 px too low (also in the old build).
7. **Implemented in the last two sweeps**: `display: table` on any element
   (anonymous rows), multi-column layout (balanced, breaking between child boxes
   and through a single wrapper block), `mask-image` with size/position/repeat
   and the `mask` shorthand, vendor-prefixed properties, `var()` cycles taking
   their fallback, percentage `background-position`, border-box form controls,
   quirks mode, recursive `@import`, lazy print stylesheets and cross-SVG symbol
   sprites. GOV.UK is 4,856 vs 4,874; craigslist 6,375 vs 6,344; Paul Graham
   22,749 vs 22,733. Still open: Wikipedia's search-field icon and grey tab bar,
   Dawn's search icon, and legacy HTML 4 doctypes are not detected as quirks.
8. Large `box-shadow` blur
   drawn as solid rings (Void Hosting card), `<details>` marker (SQLite).
9. **Script errors**: GTM hits the step limit on usa.gov; Dawn `items is not
   defined`; Rust Book reads `scrollTop` of undefined; IANA's DataTables never
   initializes.
10. Engine gaps from the previous checkpoint still stand: WebGL 2/WebGPU,
   media playback, workers, WebAssembly, HTTP/2, WebSocket, CSS animations,
   `backdrop-filter`, subgrid. No hardware-GPU validation.

## Next three chunks

1. **The remaining height outliers** — MDN's table page (−12.8% at 1024),
   usa.gov (−5.8%) and IANA (−5.0%). Run
   `node scripts/compare_tree.mjs <url> --by-height` to see the boxes that set
   the height, then check whether a missing layout box, table row group or late
   image is responsible. Re-run the wide sweep with `--chrome-from` after each fix.
2. **usa.gov's 46.8% pixel diff** — still the worst page. Its heights are close
   (−5.8%) but content is laid out very differently; GTM also hits the step
   limit. Root-cause the first large divergence with `--first=80`.
3. **The last icons and lazy media** — Dawn's search icon (inspect its sprite on
   a day DNS resolves), Wikipedia's masked icons/tab bar, Lobsters' logo, and the
   below-fold lazy images (Markdown Guide, Dawn collection, Debian, Paul Graham).

## Things a new person will trip on

- **`cargo fmt --check` cannot run here.** `rustfmt` is not installed in this environment.
  Do not treat that as a formatting failure; install the component or format manually.
- **The sysroots are gitignored.** `artifacts/sysroot`, `artifacts/gpu-sysroot`,
  `.pw-browsers` and `node_modules` are not in Git. Run `npm ci`,
  `npx playwright install chromium`, `python3 artifacts/fetch-libs.py`, and recreate
  `gpu-sysroot` from the Mesa/Vulkan packages before running comparison scripts.
- **Both `LD_LIBRARY_PATH` entries matter.** Chromium needs
  `artifacts/sysroot/usr/lib/x86_64-linux-gnu`; lavapipe needs
  `artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu`. Keep both when running the sweep.
- **`FONTCONFIG_FILE=$PWD/artifacts/fonts.conf`** must be set for Chromium; otherwise
  font-dependent comparisons silently measure the wrong faces.
- **The font set is small.** `assets/fonts` contains DejaVu Sans/Serif/Mono only.
  `Times New Roman`, Arial and Helvetica are fontconfig aliases, not real fonts;
  Chromium's computed family may say "Times New Roman" while it actually paints
  DejaVu Sans.
- **The testsite server and comparison scripts manage their own processes.** Testsite
  uses port 7013 by default; `testsite_shots.mjs` uses 7123. Stop only the PID you
  started; do not pattern-kill.
- **Single fixture vs full suite:** use `cargo test -p <crate> <test_name>` for Rust
  regressions, `node scripts/layout_conformance.mjs flex` for browser layout cases, and
  `veyra eval` for a one-off DOM/rect probe.
- **Full-page screenshots without scrolling do not trigger viewport lazy loading.**
  Chromium's initial full-page capture leaves below-fold IntersectionObserver content
  unloaded; Veyra now does the same by reporting real viewport intersection. If you
  change observer behavior, re-check Dawn's product recommendations and Markdown's
  lazy images.
- **Check the commit you are on.** Check
  `git log --oneline` and `git status` before assuming the chart or report is current.
