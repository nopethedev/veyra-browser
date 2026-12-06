# Veyra handoff

This is a **work-in-progress checkpoint**, not a finished release. The tree builds,
the workspace tests and testsite pass, and the last real-page sweep is recorded
below. Several fidelity fixes in this checkpoint are deliberately incomplete; the
one known active regression is called out in [Known gaps](#known-gaps-ranked-by-impact).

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

### Last measured sweep: 2026-12-06

Run at 1024x768 and 1440x900, 6,000 ms wait per page:

| Page | 1024x768 | 1440x900 |
| --- | ---: | ---: |
| Markdown Guide — Basic Syntax | 11.69% | 9.03% |
| Dan Luu | 9.72% | 6.93% |
| NPR text article | 8.32% | 5.92% |
| Dawn demo product | 2.74% | 3.18% |
| Grid by Example | 11.35% | 10.99% |
| Bootstrap 5.3 docs | 9.50% | 8.20% |

- **Median: 8.68%**
- **Worst: Markdown Guide at 1024x768, 11.69%**
- Previous checkpoint median: 8.45%. This is a **regression of 0.23 points** despite
  the Grid improvement, because Dan Luu rose from 8.57%/6.11% and Dawn from
  1.46%/1.23%. Do not describe this sweep as an improvement.
- Grid geometry is now exact: all 37 cards and descriptions match Chromium at both
  widths; document heights are 11910 px and 7434 px exactly; tracks are
  444.797px ×2 at 1024 and 300px ×4 at 1440. Its remaining diff is raster/texture and
  a missing visible Twitter iframe, not wraps.
- Dawn's description is no longer dropped: 304 px, paragraphs 86.4 + 201.6 px,
  16 px vertical margins; first accordion 50 px. Page heights are 3466 vs 3456
  and 3781 vs 3770, i.e. 10–11 px too tall.
- Dan Luu is 7026 px against Chromium's 7023 px. One long hyphenated link
  (`SWE-Bench` title) still lays out as a 38 px row instead of 19 px; that unfinished
  line-break fix is the active regression.
- Markdown Guide is 455 px shorter at 1024 and 326 px shorter at 1440, with one
  ethicalads 403. Its lazy-image/height handling has not been re-root-caused.
- Bootstrap is 27 px shorter at both widths; its navbar `::after` gradient fills only
  the top ~15 px.

## Known gaps, ranked by impact

1. **Text measurement and rasterization drift.** This dominates every page's remaining
   pixel count. The current model hints a web-font base advance to a whole pixel and
   keeps GPOS kerning fractional (`crates/veyra-paint/src/fonts.rs`,
   `hinted_advance`). Line layout tokenizes at hyphens, so shaping each token separately
   loses kerning across the hyphen and can make the token sum wider than the shaped
   word. A partial guard in `crates/veyra-layout/src/layout.rs` (`after_hyphen` /
   joined-width check) fixes a short `SWE-Bench` item but **not** the long Dan Luu
   title, which still becomes a 38 px row. This is the first thing to finish.
2. **Grid's residual diff.** Track sizing and wrapping are fixed; do not re-open them
   without new evidence. The remaining causes are texture/glyph rasterization and the
   visible 193x28 Twitter follow iframe that Chromium inserts near the header. Veyra
   only has the hidden widget iframe.
3. **Markdown Guide's height gap.** 455 px (1024) / 326 px (1440) shorter. Lazy images
   keep a zero-height placeholder until near the viewport; the ethicalads request
   returns 403. The exact missing box stack has not been identified.
4. **Dawn theme scripts and 10–11 px height.** Description/accordion layout now matches;
   there is no missing description subtree. Three theme-script errors remain
   (`items is not defined`, a module await error, portable-wallets parse). Product
   recommendations correctly stay unloaded until the section enters the viewport.
5. **Bootstrap chrome.** The navbar `::after` gradient paints only ~15 px of the 64 px
   header; some logo/sidebar/TOC SVG paths differ. No JS errors.
6. **NPR text.** Line heights and list rows are close; it is 22 px shorter and glyph
   rasterization dominates.
7. **WebGL 2, WebGPU and media playback are missing.** WebGL 1 works only when wgpu has
   an adapter; with none, `getContext` returns null instead of faking a context. No
   hardware GPU has been tested. Media elements do not play. `toBlob`, filters, stencil
   and multisampled renderbuffers are also missing.
8. **Other engine gaps:** Web Workers are absent (Web Streams now exist:
   `ReadableStream`, `WritableStream`, `TransformStream`); WebAssembly is not
   implemented; HTTP/2 and WebSocket are absent; IndexedDB is heap-only; CSS animations
   and transitions do not run; `mask-image`/`backdrop-filter` are absent; `subgrid` and
   masonry grids are absent; BigInt and Intl are partial. Android cross-build is blocked
   by the missing NDK/SDK and minifb's X11-only shell.
9. **Process gaps:** no hardware-GPU validation, no on-screen GUI validation in this
   headless environment, and the real-page sweep is network-dependent (remote page
   content and ads can change between runs).

## Next three chunks

1. **Finish continuous text shaping and line breaking.**
   - `crates/veyra-layout/src/layout.rs`: tokenization around hyphens,
     `max_content_text_width`, `min_content_width`, the line breaker and the
     `hyphenated_flex_item_fits_its_max_content_width` regression.
   - `crates/veyra-paint/src/fonts.rs`: `shape_width`, `shaped_advances`,
     `hinted_advance` and the painting advances.
   - Target: Dan Luu's `SWE-Bench` row at 19 px, then re-run the sweep and compare the
     median with 8.68%.
2. **Attack the largest non-text causes on Markdown Guide.**
   - `crates/veyra-engine/src/page.rs`: lazy-image placeholder handling and image load
     timing; the CSS harvest filter already keeps Shopify checkout CSS out.
   - `scripts/realpages_shots.mjs` + `report.json` diff regions to identify the missing
     455/326 px box stack.
   - Target: the worst page (11.69% at 1024) rather than a generic engine feature.
3. **Grid and Dawn residual paint/script work.**
   - `crates/veyra-paint/src/painter.rs` and `crates/veyra-engine/src/page.rs`: header
     texture paint and iframe insertion for the visible Twitter follow box.
   - Dawn's inline theme scripts and module errors in the page lifecycle/bindings
     (`crates/veyra-engine/src/page.rs`, `crates/veyra-engine/src/bindings.rs`).
   - Target: Grid's 11% diff and Dawn's three console errors; do not change track sizing.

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
- **The repo is at commit `cc097e7` plus this checkpoint.** Check
  `git log --oneline` and `git status` before assuming the chart or report is current.
