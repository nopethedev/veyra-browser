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

## Known gaps, ranked by impact

Ranked by how many of the 31 sweep pages each one visibly affects.

1. **Glyph rasterization and text metrics** — every page. Ligatures are now
   off in shaping because glyphs are painted per character; painting real
   ligature glyphs needs glyph-id rasterization in `veyra-paint/src/fonts.rs`.
2. **Missing icons** — Wikipedia (CSS `mask-image` is absent), Dawn product and
   collection (header SVG icons draw as a dot), Lobsters logo.
3. **Lazy/late images** — Markdown Guide, Dawn collection product images,
   Debian's DebConf photo, Paul Graham's image-map nav.
4. **Page structure collapses** — GOV.UK (half height, cookie banner overlaps),
   Debian header, MDN sidebar, Tailwind sidebar and step list, OpenBSD.
5. **`tbody`/`thead` `getBoundingClientRect` is 0×0** — every table page (HN,
   IANA, Markdown Guide); a DOM-API gap, not a paint one.
6. **Floats before a block whose top margin collapses through `body`** sit
   16 px too low (also in the old build).
7. **Implemented since the second sweep, not yet re-measured**: `display: table`
   on any element (anonymous rows), multi-column layout (balanced, breaking
   between child boxes), `mask-image` with size/position/repeat and the `mask`
   shorthand, vendor-prefixed properties (the parser dropped every `-webkit-*`),
   `var()` cycles taking their fallback, percentage `background-position`
   (resolved to 0.5% before), border-box form controls, and quirks mode (table
   font reset, no strut on text-less lines, form bottom margin). GOV.UK is
   4,856px vs 4,874; craigslist 6,375 vs 6,344; Paul Graham 22,749 vs 22,703.
   Still open: Wikipedia's search-field icon and grey tab bar (Wikipedia
   rate-limited the sandbox), legacy HTML 4 doctypes are not detected as quirks.
8. Large `box-shadow` blur
   drawn as solid rings (Void Hosting card), `<details>` marker (SQLite).
9. **Script errors**: GTM hits the step limit on usa.gov; Dawn `items is not
   defined`; Rust Book reads `scrollTop` of undefined; IANA's DataTables never
   initializes.
10. Engine gaps from the previous checkpoint still stand: WebGL 2/WebGPU,
   media playback, workers, WebAssembly, HTTP/2, WebSocket, CSS animations,
   `mask-image`/`backdrop-filter`, subgrid. No hardware-GPU validation.

## Next three chunks

1. **The worst outliers' height errors** — rust-lang.org (+360 px), Tailwind
   (+4,000 px), Paul Graham (+3,000 px), Debian, GOV.UK (half height). Use
   `node scripts/compare_tree.mjs <url> --first=40` to find the first box that
   diverges; fix the generic cause, then re-run the wide sweep with
   `--chrome-from` to compare against the same captures.
2. **Icons**: `mask-image` (Wikipedia) and Dawn's inline header SVGs.
3. **Ligature glyphs**: paint shaped glyph ids so ligatures can be turned back
   on, keeping measurement and painting on the same shaped run.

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
