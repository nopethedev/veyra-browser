# Veyra

An independent desktop web browser written in Rust. Veyra ships its **own** networking,
HTML parser, CSS engine, layout engine, rasterizer and JavaScript interpreter — no
Chromium, Gecko, WebKit, Servo, Electron, Tauri, CEF, V8, SpiderMonkey or QuickJS
anywhere in the dependency tree. Everything written from scratch.

The whole engine is about 65,000 lines of Rust across ten crates plus a CLI/window shell.

**Current version: `0.2.0-alpha.2`.** Download builds for Linux, Windows and macOS from
[Releases](https://github.com/nopethedev/veyra-browser/releases).

```
┌──────────── veyra-shell (minifb window, tabs, chrome, shortcuts) + veyra-gpu (wgpu renderer)
│  ┌───────── veyra-engine (page lifecycle, DOM bindings, events, fetch/cookies)
│  │  ┌────── veyra-js (own lexer → parser → interpreter → builtins)
│  │  ├────── veyra-html → veyra-dom (tokenizer, tree construction, selectors)
│  │  ├────── veyra-css (parser, cascade, computed style, media queries)
│  │  ├────── veyra-layout (block/inline/flex/grid, fonts, text shaping)
│  │  └────── veyra-paint (software RGBA rasterizer, gradients, images, shadows)
│  └───────── veyra-net (HTTP/1.1 over rustls, cookies, cache, redirects, gzip)
└──────────── veyra-common (colors, geometry, URLs, JSON)
```

## Progress

How far each part of the engine is from a production browser. These are honest rough
estimates, not test-suite scores. Edit `docs/progress.json` and run
`node scripts/progress_grid.mjs` to redraw the grid.

![Progress grid](docs/progress.svg)

## Comparisons (Chromium left, Veyra right)

Headless screenshots taken 2026-12-05 at 1280×800. The good and the bad are both shown.

| Site | How close |
| --- | --- |
| Wikipedia | Close: article, sidebar, contents and appearance panel all render; spacing and fonts differ |
| Google | Search box, buttons and footer render; Google serves Veyra a slightly different page |
| Hacker News | Full list renders and the SVG vote arrows paint at Chromium's size; word spacing is tighter than Chromium's |
| w3schools | Top bar and subject row render; hero is replaced by a section meant to be hidden; footer columns overlap |
| GitHub | Header, hero, signup form and mascot render; GitHub serves Veyra a shorter hero variant, and the Universe banner and lower sections do not render |

![Wikipedia](docs/comparisons/wikipedia.png)
![Google](docs/comparisons/google.png)
![Hacker News](docs/comparisons/hackernews.png)
![w3schools](docs/comparisons/w3schools.png)
![GitHub](docs/comparisons/github.png)

## Current status

| Area | Status |
| --- | --- |
| Linux build + tests | **Working** — `cargo test --workspace` green, release binary 20 MB (17 MB stripped; the GPU backend is about 7 MB of it) |
| Windows build | **Built and smoke-tested by CI** — every push produces `veyra-windows-x86_64.exe` on a Windows runner (Actions → the run → Artifacts). The copies in `dist/` are older local cross-builds; CI does not refresh them. |
| Real HTTPS pages | **Working** — rustls + webpki roots, redirects, gzip/deflate, chunked encoding, cookies, disk cache |
| Modern CSS (compiled) | **Mostly working** — flexbox, grid, gradients, custom properties, `calc()`, shadows, transforms, `background-clip: text`, media queries (including range syntax), `light-dark()`/`color-scheme`, `scrollbar-gutter: stable` |
| Layout conformance | **155/155 spec fixtures match Chromium** — box model, margin collapsing, inline formatting, floats, flex, grid, subgrid, anchor positioning, tables, positioning, element metrics, media-query ranges, modern CSS colours and relative colour syntax (`scripts/layout_conformance.mjs`) |
| Tailwind (compiled stylesheet / CDN CSS) | **Working** — verified with Tailwind v2 CDN and Tailwind v4 precompiled output |
| Tailwind Play CDN (runtime JIT compiler) | **Working** — the unpatched CDN compiles its stylesheet inside Veyra and the page renders styled, with no script errors |
| JavaScript | **Substantial subset** — ES5.1 plus much of ES2015–ES2022 syntax and builtins. See limits below. |
| Three.js / WebGL | **WebGL 1 works** — a real `getContext("webgl")` on the wgpu device when an adapter exists, with GLSL ES 1.00 translation, programmable point size, VAOs, cube maps, a pipeline cache and pixel readback. WebGL 2/WebGPU and the current WebGL2-only Three.js demos still do not run; static threejs.org pages render. |
| GUI window | **Working, GPU-rendered** — the painter records each frame (page and browser chrome) as a display list, and `wgpu` draws it on the GPU (Direct3D 12 on Windows, Vulkan/OpenGL on Linux): rectangles, rounded boxes and borders with signed-distance anti-aliasing, glyphs from an atlas, images, gradients, opacity and transform layers. Output matches the software rasteriser to within 2/255 per channel on test pages and real sites (`cargo run --release -p veyra-gpu --example gpucompare -- <url>`). Verified here on a virtual X display with a software Vulkan driver. `VEYRA_RENDERER=cpu` uses the software rasteriser; macOS uses it by default until verified there |
| Android | **Cross-check blocked** — the Rust target is installed, but there is no NDK/SDK here (`ring` needs `aarch64-linux-android-clang`) and the GUI shell's `minifb` backend is X11-only, so no APK can be produced in this environment |

## Quick start

Native build prerequisites: **FreeType** (glyph rasterisation, hinting and
metrics) and **HarfBuzz** (shaping: kerning, ligatures, complex scripts).

```bash
# Ubuntu / Debian
sudo apt-get install libfreetype-dev libharfbuzz-dev pkg-config
# macOS
brew install freetype harfbuzz pkg-config
# Windows (vcpkg, x64-windows; pkg-config from Chocolatey)
vcpkg install freetype:x64-windows harfbuzz:x64-windows
```

```bash
cargo build --release

./target/release/veyra                       # open the browser window with the start page
./target/release/veyra https://example.com   # open a URL
```

### Command line

| Command | What it does |
| --- | --- |
| `veyra [url]` / `veyra ui [url]` | Open the window at a URL (or the start page) |
| `veyra shot <url> <out.png>` | Headless render to PNG (`--width N --height N --wait MS --scroll Y`) |
| `veyra dump <url>` | Print page info, console output, errors and visible text |
| `veyra eval <url> <js>` | Load a page, run JavaScript in it, print the result |
| `veyra boxes <url>` | Print the layout box tree and text runs |
| `veyra fetch <url>` | Fetch a URL and print status, headers and body |
| `veyra version` / `veyra help` | Version / usage |

`shot`, `dump`, `eval` and `boxes` are headless, which is how this project is developed
and verified without a display.

## What is implemented

### Networking (`veyra-net`)
- Own HTTP/1.1 client over `rustls` (TLS 1.2/1.3) with `webpki-roots`
- DNS resolution, connection reuse, chunked transfer decoding, gzip/deflate bodies
- Redirect chains, cookie jar with attributes, in-memory + on-disk response cache
- Real RFC 6455 `WebSocket` client for `ws://` and `wss://` over the same proxy and
  TLS configuration as HTTP: subprotocol negotiation, masked client frames, text and
  binary messages, ping/pong and fragmented frames, `binaryType`, `bufferedAmount`,
  close handshakes and page-teardown socket shutdown. `permessage-deflate` is offered
  and negotiated: incoming compressed messages are decoded (context takeover and
  `server_no_context_takeover`), and outgoing messages are compressed when the
  server negotiated the extension.
- Real `EventSource` over HTTP/TLS/proxy (`eventsource.rs`): streaming SSE parsing
  (UTF-8, BOM, CR/CRLF/LF, comments, multi-line data, named events, `id`, `retry`),
  `withCredentials`, cross-origin CORS enforcement (Origin header, ACAO and
  credentials checks), gzip/deflate response decoding (including chunked streams),
  auto-reconnect with `Last-Event-ID` and server `retry:` delay, fatal error/CLOSED
  on HTTP status, wrong content type or network failure, `close()` and page-teardown
  socket shutdown.
- `file://`, `about:newtab` and `veyra://settings` document loading
- 3 MB per-script cap, response size caps, timeouts

### HTML & DOM (`veyra-html`, `veyra-dom`)
- UTF-8 tokenizer (byte-safe on multibyte input), implied tags, raw-text elements,
  void elements, attribute parsing, comments and doctypes
- Tree construction with foster parenting basics, character references
- DOM nodes, `querySelector`/`querySelectorAll` with CSS selector matching,
  `classList`, `dataset`, `innerHTML`/`outerHTML`/`textContent`, attribute APIs
- `EventTarget` with capture/bubble phases, `click`, `input`, `submit`, `keydown`,
  `DOMContentLoaded`, `load`; real click dispatch from the shell
- `veyra://settings`: extension list with on/off and remove, a JavaScript
  sandbox toggle (blocks the page's own scripts, never the settings page) and a
  user-script toggle; choices persist in `settings.tsv` next to the profile
- User scripts: `*.user.js` files in `user-scripts` run at document start,
  matched by `@match`/`@include`, excluded by `@exclude`

### CSS (`veyra-css`)
- Stylesheet parser with `@media`, `@supports`, `@import`, `@font-face`, `@keyframes`
  (parsed, not animated), escapes and nested blocks
- Selector engine: type/class/id/attribute/pseudo-classes (`:hover`, `:nth-child`,
  `:not`, `:is`, …), combinators, specificity sorting
- Cascade with `!important`, inline styles, user-agent stylesheet, inheritance
- Colors (`#rgb`/`#rgba`/`#rrggbb`/`#rrggbbaa`, `rgb()`, `rgba()`, `hsl()`, named,
  `hwb()`, `lab()`, `lch()`, `oklab()`, `oklch()`, `color()` for sRGB, sRGB-linear,
  Display-P3, A98-RGB, ProPhoto-RGB, Rec.2020, XYZ D50/D65, relative colour syntax
  with channel keywords/`calc()`/`none`, `color-mix()`, `contrast-color()`,
  built-in `@color-profile` profiles and `device-cmyk()`), custom properties
  resolved lazily at computed-value time, `var()` fallbacks
- `calc()` with `+ - * /` and parentheses; `min()`/`max()`/`clamp()`
- Backgrounds: colors, linear/radial/conic and repeating gradients with `in <colorspace>`
  interpolation, hue methods (`shorter`/`longer`/`increasing`/`decreasing`) and
  premultiplied alpha, images, repeat/size/position/clip, and `background-clip: text`
  (gradient headline text), rendered through a glyph mask
- Box model, `border-radius` incl. elliptical, per-side borders, `box-shadow`,
  `opacity`, `overflow`, `object-fit`, `filter` (parsed subset), 2D transforms
- Flexbox (grow/shrink/basis, justify/align, wrap, gaps) and CSS grid
  (`grid-template-columns/rows`, `fr` units, gaps, auto placement)
- Media queries against viewport width/height/aspect ratio; `prefers-*` conservative
- Length units: `px`, `em`, `rem`, `%`, `vw`, `vh`, `vmin`, `vmax`, `pt`, `ch`, `ex`
- Conservative `@supports`: colour values are validated by the same colour
  parser, so unsupported values keep authors' fallbacks. Relative colour `none`
  alpha, gradient colour hints, `light-dark()` with `color-scheme`, and
  absolute-length radial gradient centres/sizes are implemented

### Layout & paint (`veyra-layout`, `veyra-paint`)
- Block, inline, inline-block, flex, grid and table formatting contexts, with
  independent formatting contexts (floats, `overflow`, inline-blocks, flex/grid
  items) isolating their children's margins
- CSS 2.1 margin collapsing between siblings, through empty blocks and between
  a box and its first/last child, including negative margins and margins that
  escape an auto-height box
- Inline formatting: line boxes with a strut, per-box `line-height` and
  leading, `vertical-align` (baseline/top/middle/bottom/text-*), inline padding
  and borders, `text-indent`, `text-align` and justification
- Floats: left/right placement, line narrowing, `clear`, and float containment
  only in block formatting contexts
- Flexbox: grow/shrink with min/max clamping, automatic minimum size
  (`min-width: auto` = min-content), `flex-basis`, wrapping, gaps,
  `justify-content`, auto margins, `align-items`/`align-self` including
  baseline and stretch, `row-reverse`/`column-reverse`
- Grid: explicit/implicit rows and columns (`grid-auto-rows`/`-columns`),
  `repeat()`, `fr`/`minmax()` (including flexible maxima), named lines and
  areas, row/column spans, row-major and column-major auto placement,
  `grid-template-columns/rows: subgrid`, and `align-items`/`justify-items`
  inside tracks
- Tables: CSS 2.1 auto table layout from column min/max-content widths,
  percentage and fixed widths, `colspan`, border-spacing and captions
- Sizing: `aspect-ratio`, percentage and min/max sizes, replaced elements
- Element metrics: `clientWidth`/`clientHeight` (padding box), and
  `scrollWidth`/`scrollHeight` as the overflow extent, including text that
  overflows its block and the end padding of a scroll container
- Text measurement, shaping and line breaking with embedded DejaVu fonts and
  downloaded web fonts: native FreeType rasterisation/hinting/metrics, native
  HarfBuzz shaping (kerning, ligatures, complex scripts, variable-font axes)
- Intrinsic sizing for buttons/form controls including padding, border and text
- Software RGBA rasterizer: anti-aliased glyphs, rounded rectangles, gradients,
  images (PNG/JPEG/GIF/WebP/BMP/ICO via `image`), clipping, opacity layers
- Saturating coordinate math so pathological pages cannot panic the renderer

### JavaScript (`veyra-js`)
A hand-written lexer, Pratt parser and bytecode VM with a tree-walking fallback (inline caches key named loads and stores on receiver shape and value version):
- ES5.1 core: prototypes, closures, `this`, getters/setters, `try`/`catch`/`finally`,
  regular expressions (ECMAScript syntax via the `regress` library)
- ES2015+: `let`/`const`, arrow functions, classes with `extends`/`super`/static
  fields/private `#names`, template literals + tagged templates + `String.raw`,
  destructuring, spread/rest, default params, `for…of`, `Map`/`Set`/`WeakMap`/
  `WeakSet`, `Symbol`, `Proxy`, iterators and generators, `Promise` with
  microtask ordering, `async`/`await` syntax, optional chaining, nullish coalescing,
  `Array`/`Object`/`String`/`Number`/`Math`/`JSON`/`Date`/`RegExp` methods,
  typed arrays, `TextEncoder`/`TextDecoder`
- Host APIs: `document` (including `document.fonts`), element/style/class APIs,
  `window`, `localStorage`/`sessionStorage`, `fetch` (synchronous-then-promise),
  `XMLHttpRequest`, worker `XMLHttpRequest`, `Image`, `structuredClone`, `setTimeout`/`setInterval`,
  `requestAnimationFrame`, `MutationObserver`, `performance`, console, cookies,
  dedicated **Web Workers** on separate OS threads, nested dedicated workers and
  **SharedWorker** instances shared across pages and workers (structured-clone
  `postMessage` with real `ArrayBuffer`/`ImageBitmap`/`MessagePort` transfer and
  detach, `Blob`/`File` cloning, classic `importScripts`, module workers,
  CORS-checked `fetch`, shared `blob:` URLs, timers, `location`/`navigator`,
  `terminate()` and error events)
- Errors are reported with stack traces into `veyra dump`; a failing script does not
  abort the page

## Compatibility matrix (verified by rendering)

| Target | Result | Evidence |
| --- | --- | --- |
| `https://example.com` | Close to Chromium: the page's own inline script runs (it appends six translated paragraphs with `insertAdjacentHTML`) and all locales render | `artifacts/chrome-example.png`, `artifacts/veyra-example.png` |
| Tailwind v2 compiled CDN stylesheet | Styled: gradient hero, cards, grid, buttons | `artifacts/tailwind-css-cdn.png` |
| Tailwind v4 precompiled CSS output | Styled; gradients require v4 class names (`bg-linear-to-r`) | `artifacts/tailwind4-css.png` |
| Tailwind Play CDN (`cdn.tailwindcss.com`) | **Styled** — the unpatched CDN JIT compiles the page's utilities at runtime; gradient text, cards, grid and buttons all render | `tests/fixtures/tailwind-play-cdn.html`, `artifacts/tailwind-play-cdn.png` |
| `https://www.google.com` (Chrome UA) | Google serves its modern page; search form, buttons and footer match Chromium's layout within a few pixels | `artifacts/chrome-google.png`, `artifacts/veyra-google.png` |
| `https://tailwindcss.com` | Visibly styled (hero, nav, image grid); some overflow and code-block glyph garbling | `artifacts/site-tailwindcss3.png` |
| `https://threejs.org` static gallery | Renders well (images, gradients, layout) | `artifacts/threejs.png` |
| Three.js WebGL demos | **WebGL 1 only** — WebGL2-only Three.js demos still fail; the standalone shader fixture renders, with a measured 1.42% Chromium reference diff | `testsite/public/webgl/index.html`, `artifacts/webgl-lab/veyra.png` |
| `https://news.ycombinator.com` | Renders as styled table/list page | `artifacts/site-news_ycombinator_com.png` |
| `https://en.wikipedia.org` | Renders article layout and images | `artifacts/wikipedia.png`, `artifacts/wikipedia2.png` |
| MDN docs | Stylesheets apply and grid named lines resolve; the header/nav chrome still differs because site JavaScript never styles it | `artifacts/chrome-mdn.png`, `artifacts/veyra-mdn.png` |
| Veyra start page | Renders (cards, gradients, layout) | `artifacts/newtab5.png` |

### Comparing against Chromium

Two harnesses measure compatibility, at different levels.

`scripts/layout_conformance.mjs` compares individual layout rules against
Chromium on 74 self-contained fixtures — box model, margin collapsing, inline
formatting and `vertical-align`, floats, flexbox, grid, tables, positioning,
`aspect-ratio`, scroll size. Every element marked `data-t` is sampled in both
engines and a case passes only if every rect agrees within 1.5 px:

```bash
node scripts/layout_conformance.mjs                 # every case
node scripts/layout_conformance.mjs margin flex     # one or more groups
```

Fixtures are written to `tests/conformance/` and results to
`artifacts/layout-conformance.json`. Every case compares `getBoundingClientRect`
and `clientWidth`/`clientHeight`/`scrollWidth`/`scrollHeight` for each sampled
element against Chromium. The current result is **115/115 cases matching
Chromium**.

`scripts/compare_sites.mjs` renders eleven real sites in Playwright Chromium and in
Veyra at 1280×800, writes both screenshots per site and reports rect/computed-style
diffs for a set of landmark selectors:

```bash
cargo build --release
node scripts/compare_sites.mjs            # all sites
node scripts/compare_sites.mjs mdn github # selected sites
```

It needs Playwright plus its Chromium download. For a repeatable local install with the
browser inside the workspace (`.pw-browsers/` is ignored):

```bash
npm ci
PLAYWRIGHT_BROWSERS_PATH="$PWD/.pw-browsers" npx playwright install chromium
```

In a sandbox without the Chromium system libraries, point it at the rootlessly-extracted
copies:

```bash
PLAYWRIGHT_BROWSERS_PATH="$PWD/.pw-browsers" PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1 \
LD_LIBRARY_PATH=artifacts/sysroot/usr/lib/x86_64-linux-gnu \
FONTCONFIG_FILE=artifacts/fonts.conf node scripts/compare_sites.mjs
```

Results land in `artifacts/site-compare-report.json`, `artifacts/chrome-<site>.png` and
`artifacts/veyra-<site>.png`. Diffs are reported, not hidden: a handful of landmarks
per site match today, and the report is the measure of what still differs. Two of the
sites are not engine-comparable: Hacker News rate-limits the headless browser (Chromium
gets its 503 "not able to serve your requests this quickly" page) and Stack Overflow
answers with a Cloudflare challenge, so their rows measure different documents rather
than layout differences.

The fixtures live in `tests/fixtures/`:
- `tailwind-compiled-cdn.html` — the supported Tailwind path (compiled CSS from the CDN)
- `tailwind-play-cdn.html` — the unsupported path, kept so the gap stays measurable

## Known limitations (explicit, not simulated)

- **WebGL 1**: implemented on wgpu when an adapter exists, including context loss,
  GLSL ES 1.00 translation, bottom-left `gl_FragCoord`, programmable `gl_PointSize`
  with `gl_PointCoord`, vertex array objects, textures/mipmaps, six-face cube maps,
  FBOs, depth/blend/cull/scissor, a pipeline cache keyed on translated WGSL plus fixed
  state, and `readPixels`/`toDataURL`. Missing: WebGL 2/WebGPU, media playback, stencil
  operations, multisampled renderbuffers and filters. With no adapter `getContext`
  returns null; it does not fake a context that draws nothing.
- **ES modules**: `<script type="module">`, static `import`/`export`, dynamic `import()`
  and import maps are fetched and evaluated, so module-driven pages render. Module
  namespaces are live: a module that imports itself or sits in a cycle sees the exports
  defined so far (rspack bundles are built that way). Bundler runtimes can still stop on
  individual engine gaps — GitHub's rspack bootstrap currently ends in a DOM-less
  conversion error (`veyra dump` reports each failing module) — which leaves
  JS-hydrated component CSS unapplied on those sites.
- **CSS grid**: explicit lines, `span`, negative lines, named lines (`grid-column:
  content / extended-full-end`, including the `<name>` → `<name>-start` matching
  Chromium does), `repeat(auto-fill|auto-fit, minmax(…))`, and `subgrid` on
  `grid-template-columns`/`grid-template-rows` (shared parent tracks, gaps,
  inherited line names, spans, and own tracks on the other axis) are resolved;
  `subgrid` on masonry, `repeat()` in subgrid line-name lists, and masonry are not.
- **CSS anchor positioning**: `anchor-name`, `position-anchor`, `anchor()` in
  `top`/`right`/`bottom`/`left`/`inset` and margins, the 3x3 `position-area`
  regions, `position-try-fallbacks`/`position-try` with `@position-try` rules
  and `flip-inline`/`flip-block`/`flip-start`/`flip-end`, and `anchor-size()`
  for widths, heights and min/max limits are resolved. Anchored boxes relayout
  when their anchor moves or the page scrolls, and missing anchors fall back to
  the declared fallback or static position. `span-*`/`self-*` position-area
  forms, `position-try-order`, `position-visibility`, `anchor-scope`, and
  anchors that move inside an inner scroll container are deferred.
- **WebAssembly**: not implemented.
- **Tailwind Play CDN**: workable for the v3 Play CDN, which now compiles at runtime
  (`artifacts/tailwind-play-cdn.png`). The v4 browser build is not verified, and the
  compiler is CPU-heavy: allow it a few seconds and a large `VEYRA_MAX_STEPS`.
- **Google and similarly script-heavy sites**: Veyra identifies as Chrome 131 for
  both the HTTP `User-Agent` and `navigator.userAgent`, so Google serves its modern
  page instead of the fallback. That page's scripts run, but its layout is driven by
  runtime measurement and advanced DOM APIs that are still incomplete, so the result
  is not pixel-faithful yet. Google's anti-bot pages may also appear.
- **Android**: `aarch64-linux-android` Rust std is installed and the engine crates are
  portable Rust with no OS GUI dependency, but this environment has no Android NDK or
  SDK, so the cross-build stops in `ring`'s build script looking for
  `aarch64-linux-android-clang`. The window shell uses `minifb`, which has no Android
  back-end; an APK would need a native-activity/EGL surface plus an Android SDK
  (aapt2/d8/apksigner) to package it. Neither exists here, so no APK is shipped and
  no Android runtime behaviour is claimed. The Android build also compiles
  FreeType and HarfBuzz from the bundled crate sources (see the `android`
  target in `crates/veyra-paint/Cargo.toml`), which needs the NDK clang/clang++
  exported by `scripts/android-env.sh`; that path is unverified here.
- **SVG**: inline `<svg>` shapes, paths, nested transforms, `<text>`/`<tspan>`,
  `<use>`/`<symbol>`/`<switch>` and data-URI `<image>` rasterize (the same
  rasteriser draws SVG images such as favicons). Paint servers include linear and
  radial gradients with units, spread and transforms, and patterns; clip paths,
  luminance masks and the common `feGaussianBlur`/`feOffset`/`feFlood`/`feBlend`/
  `feComposite`/`feMerge`/`feColorMatrix` filters are supported. Filter regions,
  `textPath` painting, markers and SMIL animation are still skipped.
- **CSS transitions**: property duration, delay, timing functions
  (`linear`, `ease*`, `cubic-bezier()`, `steps()`), computed values, painting in
  the frame loop, and `transitionrun`/`transitionstart`/`transitionend`/
  `transitioncancel` events. **CSS `@keyframes` animations** run on the same
  frame-loop clock, with `animation-name`, `animation-duration`,
  `animation-delay`, `animation-iteration-count`, `animation-direction`,
  `animation-fill-mode`, `animation-play-state`, `animation-timing-function`,
  the `animation` shorthand, percentage and `from`/`to` keyframes, multiple
  animations, computed values, and `animationstart`/`animationiteration`/
  `animationend`/`animationcancel` events. **Web Animations API**:
  `document.getAnimations()` and `element.getAnimations()` return live
  `CSSAnimation` and `CSSTransition` objects backed by the running style
  records (stable identity, `animationName`/`transitionProperty`, `playState`,
  `currentTime`, `startTime`, `effect` with `target`, `getTiming()` and
  `getComputedTiming()`, `finished` promise, and `pause()`/`play()`/`cancel()`/
  `finish()`/`reverse()` controls, `playbackRate`/`updatePlaybackRate()`, and
  `commitStyles()` writing the current animated values to inline style).
  `element.animate()` and `new KeyframeEffect(...)`/`new Animation(...)`
  create live script animations on the same frame-loop clock, style, layout,
  damage and paint path as CSS animations: timing options (duration, delay,
  iterations, direction, fill, easing), keyframe offsets and property-indexed
  keyframes, `play()`/`pause()`/`cancel()`/`finish()`/`reverse()`, setting
  `currentTime`, `playbackRate`, and live `effect.updateTiming()` changes are
  applied. **Scroll-driven animations** progress with scroll position through
  restyle, layout, damage and paint: `animation-timeline: scroll()`/`view()`
  with `block`/`inline`/`x`/`y` axes and scroller keywords, named timelines via
  `scroll-timeline-name`/`-axis`, `view-timeline-name`/`-axis`/`-inset` and
  their shorthands, plus `animation-range`/`-start`/`-end` with named ranges
  (`cover`, `contain`, `entry`, `exit`, `entry-crossing`, `exit-crossing`) and
  length/percentage offsets. Script `ScrollTimeline` and `ViewTimeline`
  constructors attach through `element.animate()` timing, `new Animation(...)`,
  and `getAnimations()`/`animation.timeline` expose the live timeline object.
  `animation-composition` and per-keyframe/effect `composite` (`replace`/`add`/
  `accumulate`) compose keyframes with the underlying value for lengths,
  percentages, colours, opacity and transforms (add concatenates transform
  functions, accumulate adds matching ones), with `getKeyframes()` and effect
  getters reporting composite values. `Animation.persist()` and
  `Animation.replaceState` (`active`/`removed`/`persisted`) implement finished
  animation replacement and protection, and `getAnimations()` reflects the
  live list. `timeline-scope` exposes named `view-timeline-name`/
  `scroll-timeline-name` timelines to sibling or descendant targets inside the
  scope ancestor. CSS `light-dark()` resolves with `color-scheme` and
  `prefers-color-scheme`.
- **`<canvas>`**: software Canvas 2D with real clip paths, line dash, patterns,
  shadows, compositing modes, `arcTo`/`ellipse`, image drawing and PNG `toDataURL`;
  WebGL 1 is GPU-backed through wgpu, including points, VAOs, cube maps and a
  pipeline cache. Still missing: WebGL 2/WebGPU, media playback, filters, `toBlob`,
  stencil operations, multisampled renderbuffers, `Path2D` execution and exact
  glyph/pattern transforms.
- **IndexedDB**: implemented in page heap memory only, so a reload loses everything.
  Supported: async `open`/upgrade, object stores, keyPath/autoIncrement, add/put/get/
  getAll/delete/clear/count, `IDBKeyRange`, basic indexes, readonly/readwrite/
  versionchange transactions. Not implemented: cursors, compound key paths, binary
  keys, multiEntry/unique enforcement, getKey/getAllKeys, onblocked/versionchange/
  close, and quota. A duplicate `add` reports `ConstraintError`.
- **Dedicated Web Workers**: implemented end to end in `worker.rs` (`new Worker(url, {type})`, separate OS thread and JS global per worker, async structured-clone messaging both ways, `onmessage`/`onerror`/`addEventListener`, `terminate()`, `close()`, `importScripts`, module workers with relative imports, http(s)/blob:/data: script URLs, worker `fetch` over the shared network client, timers, console, `location`/`navigator`). `postMessage(message, transfer)` really transfers `ArrayBuffer` (sender detached: `byteLength` 0, `detached` true, further use throws), `ImageBitmap` and `MessagePort` in both directions; `Blob` and `File` clone with bytes, name, type, `slice`, `text()`, `arrayBuffer()`, `FileReader` and `URL.createObjectURL` on either side; unsupported values and bad transfer-list entries throw `DataCloneError`. Real `MessageChannel`/`MessagePort` (`port1`/`port2`, `postMessage`, `onmessage`, `addEventListener('message')`, `start()`, `close()`) routes over a shared cross-thread port hub with per-port FIFO queues; ports transfer from page to worker and back, and through the page from one worker to another. Closed and neutered ports drop queued messages and do not deliver or send. Worker `XMLHttpRequest` supports `open`, `setRequestHeader`, `send`, `status`, `statusText`, `responseText`, `response`, `responseType` (`text`, `json`, `arraybuffer`, `blob`), `readyState`, `onload`/`onerror`/`onprogress`/`onreadystatechange`/`ontimeout`/`onabort`, `abort`, `timeout`, `withCredentials`, same-origin/CORS rules and `blob:` URL reads through the worker host. Page and workers share a `blob:` URL registry with `revokeObjectURL` cleanup, so worker `fetch` and XHR read page- and worker-created URLs with the right Content-Type. Worker `fetch` and XHR enforce CORS like page fetch (Origin header, response checks, preflight for non-simple requests), and cross-origin worker scripts request CORS mode. Dedicated workers can create nested `Worker`s: the inner worker has its own global scope, resolves its script against the parent worker's base URL, posts to its parent worker, and supports transfers in both directions; terminating the outer worker stops its children. `SharedWorker` (`new SharedWorker(url, {name, type})`) is available from pages and dedicated workers. Same-origin, same-name connections share one instance for the browser session; a different name gets a different instance. Its global scope is `SharedWorkerGlobalScope` with `self.name`, `onconnect`, `connect` events and `event.ports[0]`; page-side ports wait for `port.start()` before `onmessage` fires. Ports support transfers, multiple connections per instance and `close()`, and page navigation or closing drops only that page's ports while another client stays connected. Cross-origin construction throws `SecurityError`. **ServiceWorker** implements lifecycle, interception, updates, navigation preload, Background Sync, Periodic Background Sync, the Permissions API approximation and ServiceWorker inside dedicated workers in `service_worker.rs`, `service_workers.js` and `worker.rs`: per-origin/scope registrations for the browser session, `register`/`ready`/`getRegistration`/`getRegistrations`/`unregister`/`controller`, default script-directory scope, Chrome-style scope and cross-origin `SecurityError` rejection, `ServiceWorkerGlobalScope` with `scope`/`registration`/`install`/`activate`/`fetch`/`message`/`sync`/`periodicsync`, `waitUntil`, `skipWaiting`, `clients.claim`/`matchAll`/`get`, waiting-worker takeover after controlled pages close, fetch interception for controlled fetches, navigations and subresources within scope, `respondWith` with synthetic, cached or worker-fetched responses, and service worker script updates bypassing interception and HTTP cache. Update flow: `registration.update()` and the check in `register()` compare fetched bytes with stored workers; a changed script creates an installing worker that fires `updatefound`, then becomes waiting while the old worker stays active; identical bytes do nothing; a 404 or rejected install discards the new worker and keeps the old active. Navigation preload: `registration.navigationPreload.enable()`, `disable()`, `setHeaderValue(v)` and `getState()` (`{ enabled, headerValue }`); an enabled navigation fetches the network document in parallel with the worker startup carrying `Service-Worker-Navigation-Preload: <headerValue>`, and `event.preloadResponse` resolves to that `Response` (undefined when disabled). Background Sync: `registration.sync.register(tag)`, `getTags()`, `unregister(tag)` and the worker `sync` event with `event.tag` and `event.waitUntil()`; duplicate tags before delivery schedule one event, a rejected `waitUntil` re-queues the tag and retries, and `sync.unregister` or `registration.unregister()` clears pending tags. Periodic Background Sync: `registration.periodicSync.register(tag, { minInterval })`, `getTags()`, `unregister(tag)` and the worker `periodicsync` event with `event.tag` and `event.waitUntil()`; `minInterval` is stored per tag, duplicate tags before delivery coalesce, registering schedules the named event once through the same worker dispatch path as Background Sync, a rejected `waitUntil` retries, and `periodicSync.unregister` or `registration.unregister()` clears pending tags. `periodicSync.register` rejects with `NotAllowedError` when the `periodic-background-sync` permission is not `granted`. Permissions API approximation: `navigator.permissions.query({ name: 'background-sync' })` and `{ name: 'periodic-background-sync' }` return a `PermissionStatus` with `name`, `state` (`granted` by default on a plain page, matching Chrome's grant for installed/foreground contexts as an approximation), `onchange`, `addEventListener('change')`, `removeEventListener` and `dispatchEvent`; there are no real browser permission prompts, and `state` is writable as a test hook (changing it updates the shared per-origin state and fires `change`). ServiceWorker inside a dedicated worker: `navigator.serviceWorker` is exposed in dedicated worker globals with `register`, `getRegistration`, `ready` and `controller`; a worker can register a service worker and receive `controllerchange`, and fetch interception still applies to page requests under that scope. `Cache`/`CacheStorage` in pages and workers covers `open`/`add`/`addAll`/`put`/`match`/`matchAll`/`delete`/`keys`/`has`, Request/URL keys, `ignoreSearch`/`ignoreMethod`/`ignoreVary` and `Vary`, per origin. `postMessage` works both ways with `MessagePort` transfer and `controllerchange` fires on control changes. Pinned by `crates/veyra-engine/tests/service_workers.rs`, `crates/veyra-engine/tests/service_workers_followups.rs` and `crates/veyra-engine/tests/service_workers_round112.rs`. Out of scope: Push API / real push messages (no push service), real periodic scheduling timers from the browser, Permissions Policy integration, Cache API storage limits/quota simulation, and `updateViaCache` semantics beyond ignoring the HTTP cache (approximations: no script MIME enforcement, no storage quota, worker fetch `waitUntil` promises settle before the response returns, Background Sync and Periodic Background Sync retries use a short fixed delay on the worker thread, permissions are granted by default without prompts and are not persisted across browser sessions).
- **File System Access API and Origin Private File System**: implemented in `file_system.rs` and `file_system.js`. `navigator.storage.getDirectory()` returns a `FileSystemDirectoryHandle` whose root is a real folder under the browser storage directory, one `opfs/<hex origin>` folder per origin. Directory handles support `name`/`kind`, `getFileHandle(name, { create })`, `getDirectoryHandle(name, { create })`, `removeEntry(name, { recursive })`, `resolve(descendant)`, `keys()`, `values()`, `entries()` and `for await` iteration in deterministic name-sorted order; non-empty directories are removed only with `recursive: true`. `FileSystemFileHandle.getFile()` returns a real `File` read from disk, so external changes are visible through open handles. `createWritable()` returns a `FileSystemWritableFileStream` with `write()` for strings, `Blob`/`File`, `ArrayBuffer` and typed arrays, plus `seek()`, `truncate()`, `close()`, `abort()` and `getWriter()`; writes are buffered in memory, `close()` commits with a temporary file and atomic rename, and `abort()` discards the buffer. Wrong-kind operations reject with `TypeMismatchError`, missing entries with `NotFoundError`, and invalid names with `TypeError`. `queryPermission()`/`requestPermission()` return `'granted'` for OPFS and scripted picker handles. Page picker methods `showOpenFilePicker()`, `showSaveFilePicker()` and `showDirectoryPicker()` accept `types`, `multiple` and `excludeAcceptAllOption` and use a scripted path hook because headless runs cannot show a real OS dialog: set `window.__veyraFilePicker = { openFile: '/abs/file', openFiles: ['/abs/a', '/abs/b'], saveFile: '/abs/file', directory: '/abs/dir', cancel: true }` (also `open`/`save`/`dir` aliases, per-kind `cancelOpen`/`cancelSave`/`cancelDirectory`, function values, or a top-level function receiving `{ kind, options }`); omitted hooks, `cancel` flags, null values and empty path lists reject with `AbortError`. Pinned by `crates/veyra-engine/tests/file_system_access.rs` (temp-directory loopback: OPFS atomic close, abort discard, write data types, seek/truncate, external disk reads, nested directories, iteration order, resolve, wrong kinds and recursive removal, persistence across reload, picker reads/writes/multiple/cancel). Out of scope: drag-and-drop `getAsFileSystemHandle`, `FileSystemObserver`, a real OS file picker dialog, and sandboxed iframe storage restrictions. Approximations: picker paths are scripted absolute paths, not OS dialogs; there are no permission prompts; OPFS and picker files live directly on the host filesystem under the configured storage directory or scripted path.
- **Server-Sent Events**: `new EventSource(url, { withCredentials })` streams over
  the real HTTP/TLS/proxy stack with `CONNECTING`/`OPEN`/`CLOSED` states, `open`,
  `message`, custom named events and `error`; cross-origin requests send `Origin`,
  require matching CORS headers and enforce `withCredentials`, while gzip and
  deflate response bodies (including chunked streaming) are decoded. Reconnects
  after a dropped stream honor the last `retry:` value and send `Last-Event-ID`.
  HTTP errors, wrong content types, CORS failures and network failures close without
  retrying; `close()` and page teardown shut the socket down.
- **Iframes**: not implemented.
- **Fonts**: bundled DejaVu faces and downloaded `@font-face` faces (WOFF2,
  WOFF, TTF/OTF), shaped with HarfBuzz and rasterised with FreeType. System
  fonts are not discovered beyond the bundled faces and the harness fontconfig;
  there is no color-glyph (COLR/sbix), bitmap-strike or vertical-text path.
- **Forms**: inputs, textareas, selects and buttons lay out and accept text; they do
  not submit to a server by themselves.
- **JS engine semantics** that differ from spec: generators and `async` functions are
  eagerly evaluated (generators produce arrays, async functions return resolved
  promises), no real suspension. `eval` runs in the global scope, so it cannot see the
  caller's locals; no tail calls.
- **Printing, extensions, downloads UI, PDF viewer, devtools window**: not implemented.
  Devtools are CLI-oriented (`dump`, `boxes`, `eval`).
- **Real-site rendering is best-effort**: complex production sites still show layout
  overflow, clipped text or garbled syntax-highlighted code. This is an honest
  limitation of the current CSS/paint coverage, not a hidden setting.

## Building

### Linux / macOS
```bash
cargo build --release          # target/release/veyra
cargo test --workspace         # unit + integration tests
```

Native build/runtime dependencies are **libfreetype** and **libharfbuzz** with
`pkg-config` (`libfreetype-dev libharfbuzz-dev pkg-config` on Debian/Ubuntu;
`brew install freetype harfbuzz pkg-config` on macOS). The current build links
them as shared libraries, so the runtime machine needs those libraries too
(standard on most Linux desktops). Runtime window dependencies are the usual
X11/Wayland libraries used by `minifb` (`libxkbcommon`, X11). The headless
commands need none of them.

### Windows

Option A — build on Windows:
```powershell
choco install pkgconfiglite -y
vcpkg install freetype:x64-windows harfbuzz:x64-windows
$env:PKG_CONFIG_PATH = "$env:VCPKG_ROOT\installed\x64-windows\lib\pkgconfig"
cargo build --release          # target\release\veyra.exe (copy the vcpkg DLLs beside it)
```

Option B — cross-compile from Linux with MinGW-w64:
```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64-posix      # or extract the .debs without root
# Cross-builds also need x86_64-w64-mingw32 FreeType/HarfBuzz libraries + .pc files
cargo build --release --target x86_64-pc-windows-gnu
# → target/x86_64-pc-windows-gnu/release/veyra.exe
```

Option B produced the older `dist/veyra-windows-x86_64.exe` (PE32+ x86-64). That
one is a cross-build and **was not launched on Windows** here, so treat it as
unverified and stale — the workflow below is the supported way to get a
Windows executable.

Every push builds a fresh executable on a Windows runner:
`.github/workflows/build-windows.yml` installs FreeType/HarfBuzz with vcpkg
and `pkgconfiglite`, runs `cargo build --release --locked`, stages the vcpkg
runtime DLLs next to `veyra.exe`, and uploads both as the run artifact
`veyra-windows-x86_64-<commit sha>` (Actions → the run → Artifacts).

## Layout

```
src/main.rs              CLI entry point (ui, shot, dump, eval, boxes, fetch)
crates/veyra-common/     colors, geometry, URL parsing, JSON
crates/veyra-net/        HTTP/1.1 client, TLS, cookies, cache, redirects
crates/veyra-html/       tokenizer and tree builder
crates/veyra-dom/        DOM tree, selectors, events
crates/veyra-css/        parser, cascade, computed style
crates/veyra-layout/     box tree, flex/grid, fonts, text layout
crates/veyra-paint/      software rasterizer, gradients, images
crates/veyra-js/         lexer, parser, interpreter, builtins
crates/veyra-engine/     page lifecycle, DOM/JS bindings, timers, fetch
crates/veyra-gpu/        wgpu display-list renderer and window presenter
crates/veyra-shell/      minifb window, tabs, bookmarks, history, shortcuts
tests/fixtures/          HTML fixtures used for manual/automatic checks
artifacts/               headless screenshots referenced above
dist/                    older prebuilt Windows executables (not rebuilt by CI)
```

## Third-party crates (infrastructure only)

`rustls`/`webpki-roots` (TLS and trust anchors), `flate2` (gzip), `regress`
(ECMAScript regex grammar), `freetype-sys`/`harfbuzz-sys` (native FreeType
rasterisation/metrics and HarfBuzz shaping), `image`/`png`
(decode/encode), `minifb` (windowing and input), `wgpu` (GPU access; Veyra's own shaders draw its display lists). None of these is
a browser engine or a JavaScript engine; all parsing, styling, layout, painting and
script execution are Veyra's own code.

Licensed MIT.
