# Compatibility status

A running record of what Veyra renders correctly, what it does not, and how each
claim was measured. Update it with every compatibility change, so the next pass
starts from facts instead of guesses.

## How to verify

Native build prerequisites are FreeType and HarfBuzz with `pkg-config`
(`libfreetype-dev libharfbuzz-dev pkg-config` on Debian/Ubuntu; `brew install
freetype harfbuzz pkg-config` on macOS; vcpkg on Windows).

```bash
cargo build --release && cargo test --release --workspace
export LD_LIBRARY_PATH=$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu
export FONTCONFIG_FILE=$PWD/artifacts/fonts.conf
node scripts/layout_conformance.mjs        # CSS layout vs Chromium, per case
node scripts/compare_sites.mjs github      # real sites, screenshots + rects
./target/release/veyra boxes <url>         # the layout tree with rects
./target/release/veyra eval <url> '<expr>' # run JavaScript in the page
```

`artifacts/fonts.conf` points at the checkout's own `assets/fonts`, so Chromium
and Veyra measure the same font. Without it Chromium has no fonts at all and
every text-dependent conformance case fails for the wrong reason.

## Completed

Layout, measured with `scripts/layout_conformance.mjs` (case count in brackets):

- **Box model** [6/6]: `box-sizing`, percentage padding, `min`/`max-height`,
  auto margins, padding and border.
- **Margin collapsing** [8/8].
- **Inline formatting** [13/13]: line boxes, `vertical-align`, `text-indent`,
  white-space collapsing, `<br>`, text alignment, inline padding, and soft wrap
  opportunities (a break needs whitespace; an element boundary is not one).
- **Floats** [5/5].
- **Flexbox** [17/17]: grow/shrink ratios and floors, wrapping, justify/align,
  auto margins, reverse, percentage heights, container padding, border-box
  item sizes, stretched item heights, and out-of-flow pseudo boxes staying out
  of the line.
- **Grid** [14/14]: `fr` columns, implicit and template rows, spans, named
  areas, alignment, `minmax`, auto-flow, intrinsic widths of fixed tracks and
  explicitly placed items, and row heights for both `box-sizing` values.
- **Tables** [5/5], **positioning** [8/8] (including a positioned pseudo box
  staying out of the flow), **viewport units** [5/5], **media queries** [7/7]
  including `aspect-ratio`/`min-aspect-ratio`.
- **Element metrics** [3/3]: `client`/`scroll` boxes for a bordered padded box
  with an overflowing child, a scroll container, and a nested overflow chain.
- **Intrinsic sizing**: `max-content`/`min-content` apply `text-transform`,
  count the space between adjacent inline content, sum a grid's columns, and
  measure bare text in a flex container with the initial flex-item style.

Text rendering and shaping (Round 127):

- **Native FreeType + HarfBuzz text stack.** Glyphs are loaded, hinted,
  measured and rasterised by native FreeType (grayscale `FT_LOAD_DEFAULT` /
  `FT_RENDER_MODE_NORMAL`; face ascender/descender/height and OS/2 metrics) and
  runs are shaped by native HarfBuzz over the original Unicode text, so kerning,
  standard ligatures, Arabic joining and possible visual ordering come from the
  font's OpenType tables. Downloaded `@font-face` faces (TTF/OTF/WOFF/WOFF2)
  and bundled DejaVu faces share the same path; variable `wght`/`opsz` axes are
  applied to both FreeType and HarfBuzz. Shaped glyph advances are FreeType's
  hinted base plus HarfBuzz's GPOS delta rounded to whole pixels before
  `letter-spacing` is added, matching Chromium's 1x layout (for example
  DejaVu `Square` is 57 px in both engines, and the details-marker fixture's
  spans 53/57/51/59/41 match Chromium exactly). `letter-spacing` disables
  `liga`/`clig` as browsers do. Pinned by 9 `veyra-paint` font unit tests
  (Arabic visual order, ligatures, kerning, hinted advances, family/style
  resolution), layout conformance 155/155 and testsite 164/164 in both engines.
  Desktop builds link shared `libfreetype`/`libharfbuzz` and need them at
  runtime; Android builds use the crates' bundled sources (not verified on this
  VM, which has no Android NDK/SDK). `docs/HANDOFF.md` Round 127 records the
  build changes, gate counters and CI staging.

JavaScript and CSS APIs:

- `CSS.supports()` answers from the same evaluator as `@supports`, so the two
  cannot disagree; `grid-template-columns/rows: subgrid`, modern/relative
  colour syntax, `light-dark()`, gradient hints, absolute-length radial
  gradient centres/sizes, `animation-composition` and `timeline-scope` are
  supported, while anchors and `font-variation-settings` report unsupported.
- **Modern CSS colours** `hwb()`, `lab()`, `lch()`, `oklab()`, `oklch()`,
  `color()` (`srgb`, `srgb-linear`, `display-p3`, `a98-rgb`, `prophoto-rgb`,
  `rec2020`, `xyz`, `xyz-d50`, `xyz-d65`) and `color-mix()` in all of those
  spaces plus `hsl` (including hue interpolation methods and alpha
  premultiplication) are parsed, converted through XYZ D65 and clipped to sRGB
  for painting, gradients, borders, shadows and canvas/SVG. The `/ alpha`
  channel and `none` missing channels are honored. Relative colour syntax works
  for `rgb()`, `hsl()`, `hwb()`, `lab()`, `lch()`, `oklab()`, `oklch()` and
  `color(from ...)`, with channel keywords, `calc()`, `none`, inherited alpha
  and per-function channel clamping. Pinned by colour-space reference-value
  unit tests, relative-colour tests, a style test, an engine pixel test and
  Chromium conformance cases `color/modern-colour-spaces`,
  `color/modern-colour-spaces-extended`, `color/colour-mix-spaces` and
  `color/relative-colours`.
- **CSS Color 5 `contrast-color()` and colour profiles**:
  `contrast-color(<color>)` resolves to opaque black or white using Chromium's
  rule: black when the colour's relative luminance (CIE Y, sRGB 0.04045
  transfer threshold) is above the 0.179 midpoint, white at or below it. It is
  accepted anywhere a `<color>` is accepted, including properties, custom
  properties, `color-mix()` arguments and gradients, and computed style reports
  the resolved `rgb(...)` value. Pinned by threshold cases (dark, light,
  `#757575` vs `#767676`, linear-light values around 0.179, transparent) and a
  `color-mix()` case.
  `@color-profile --name { src: local(...) | url(...); rendering-intent: ...; }`
  rules are parsed and kept. Built-in profiles `--srgb`, `--display-p3`,
  `--rec2020`, `--a98-rgb`, `--prophoto-rgb`, `--xyz`, `--xyz-d50` and
  `--xyz-d65` work directly in `color(--name r g b)` and through
  `@color-profile --name { src: local(--built-in); }` aliases, converting
  through the existing CSS Color 4 matrices and transfer functions to sRGB.
  `color(--profile c m y k)` and `device-cmyk(c m y k)` are supported with
  optional `/ alpha`.
  **No real ICC profile parsing or loading is implemented.** A `url()` source
  (or an unknown local profile) is ignored without crashing: the alias is not
  registered, `color(--name ...)` with that unknown profile is invalid so the
  declaration falls back to earlier/inherited values, and `device-cmyk()` uses
  the fallback below. `rendering-intent` is stored but does not affect
  conversion.
  **CMYK approximation:** `device-cmyk()` uses `@color-profile --device-cmyk`
  when declared with a built-in `local(...)` source; otherwise it uses this
  naive formula, with components clamped to 0..1 and encoded sRGB channels
  rounded to 8 bits as `round(255 * channel)`:
  `R = (1 - C) * (1 - K)`, `G = (1 - M) * (1 - K)`, `B = (1 - Y) * (1 - K)`.
  When a built-in profile is used for CMYK, the naive RGB values are treated as
  that profile's coordinates and converted to sRGB; `color(--srgb ...)` uses
  the same formula without an extra conversion. Pinned by unit tests in
  `crates/veyra-common/src/color.rs`, parser tests in
  `crates/veyra-css/src/parser.rs`, cascade/style tests, and the engine page
  test `color_profile_contrast_color_and_cmyk_resolve_in_pages`.
- **Gradients** linear, radial and conic plus their `repeating-*` forms
  paint with `in <colorspace>` (`srgb`, `srgb-linear`, `display-p3`, `a98-rgb`,
  `prophoto-rgb`, `rec2020`, `xyz`, `xyz-d50`, `xyz-d65`, `hsl`, `hwb`, `lab`,
  `lch`, `oklab`, `oklch`), hue interpolation methods, premultiplied alpha and
  CSS stop-position fixup. Radial/conic geometry covers circles/ellipses,
  closest/farthest side/corner and percentage/keyword centres; the GPU
  display-list renderer mirrors the software pixel path. Pinned by parser and
  canvas tests, an engine page pixel test, and the testsite visual fixtures.
  Relative colour `none` alpha interpolation, gradient colour interpolation
  hints, `light-dark()` resolved with `color-scheme` and `prefers-color-scheme`,
  and absolute-length radial gradient centres/sizes (`radial-gradient(50px
  30px at ...)`) are implemented. Real ICC binary profile parsing remains
  deferred; see the CSS Color 5 profile note above.
- **CSS nesting** (`&`, implicit descendant selectors, nested selector lists,
  and nested `@media`/`@supports`/`@container`/`@layer`) is expanded when the
  stylesheet is parsed into ordinary selectors, with the parent wrapped in
  `:is()` so specificity matches Chromium. Nested declarations after a nested
  rule still belong to the parent rule. `CSS.supports('selector', '&:hover')`
  reports true. Pinned by two parser unit tests, an engine test, and the
  Chromium conformance cases `nesting/nesting-selectors` and
  `nesting/nesting-list-and-media`.
- **Dedicated Web Workers** run each worker on its own OS thread with its own `Interp` and global scope, so a long loop in a worker does not block the page. The page-side `Worker` constructor loads http(s) (same-origin or cross-origin with CORS), relative, `blob:` and `data:` scripts as classic or module workers; module workers resolve relative `import` specifiers against the module URL, and classic workers support `importScripts()`. Workers expose `self`, `postMessage`, `onmessage`, `addEventListener`/`removeEventListener`, `close()`, timers, `console`, `fetch` over the page's network client, `location` and `navigator`. Messages both ways use a dedicated structured-clone wire format (primitives, arrays with holes, ordinary objects, cycles/shared references, `Map`/`Set`, `Date`, `RegExp`, `Error`, boxed primitives, `ArrayBuffer`, typed arrays, `DataView`, `Blob`, `File`, `ImageBitmap`) producing independent copies on each side. `postMessage(message, transfer)` transfers `ArrayBuffer` and `ImageBitmap` for real: the sender's buffer is detached (`byteLength` 0, `detached` true, further use throws) and the receiver gets a working buffer over the same bytes, in both directions. `Blob`/`File` keep bytes, name, type, `slice`, `text()`, `arrayBuffer()`, `FileReader` and `URL.createObjectURL` on the other side. Unsupported values throw `DataCloneError`. A shared Rust `blob:` URL registry lets worker `fetch` read page- and worker-created URLs with the right Content-Type, and `revokeObjectURL` removes them for both sides. Worker `fetch` enforces CORS like page fetch (Origin header, response checks, preflight for non-simple requests), and cross-origin worker scripts request CORS mode. Runtime errors and script-load failures reach `worker.onerror`/`addEventListener('error')` asynchronously with `message`, `filename` and line number where available; `terminate()` drops pending messages and sets an interpreter abort flag so busy loops stop, and page teardown terminates every dedicated worker. Real `MessageChannel`/`MessagePort` (`port1`/`port2`, `postMessage`, `onmessage`, `addEventListener('message')`, `start()`, `close()`) uses a shared cross-thread port hub with per-port FIFO delivery. Ports transfer page-to-worker and back, and can be passed through the page from worker A to worker B; message ports inside structured clone values throw `DataCloneError` unless listed in the transfer list, and non-port transfer entries also throw `DataCloneError`. Closed ports drop queued messages, and closed or neutered ports do not deliver or send. Workers expose `XMLHttpRequest` with `open`, `setRequestHeader`, `send`, `status`, `statusText`, `responseText`, `response`, `responseType` (`text`, `json`, `arraybuffer`, `blob`), `readyState`, `onload`/`onerror`/`onprogress`/`onreadystatechange`/`ontimeout`/`onabort`, `abort`, `timeout`, `withCredentials`, CORS checks and `blob:` URL reads with the same rules as worker `fetch`. Pinned by `crates/veyra-engine/tests/workers.rs` (local HTTP server page: echo, clone isolation, page responsiveness during worker compute, runtime/load errors, terminate, module relative imports, classic `importScripts`/fetch/timers/globals, blob/data URLs, transfer detach both ways, Blob/File round-trip, blob URL fetch and revoke, CORS worker fetch and cross-origin worker script, ImageBitmap transfer, MessageChannel/MessagePort ping-pong and ordering, worker→page→worker port transfer, closed/neutered ports, DataCloneError cases, and worker XHR text/json/arraybuffer/blob/blob URL/CORS blocked and allowed/timeout/abort/withCredentials). Nested dedicated workers run their own global scope, resolve scripts relative to the parent worker's base URL, forward messages through the parent, transfer ports in both directions, keep outer `fetch`/XHR/`MessagePort` state out of the inner scope, and stop when the outer worker terminates. `SharedWorker` (`new SharedWorker(url, {name, type})`) works from pages and dedicated workers: same-origin same-name connections share one instance for the browser session, different names get separate instances, the global scope is `SharedWorkerGlobalScope` with `self.name`, `onconnect`, `connect` events and `event.ports[0]`, page-side `onmessage` waits for `port.start()`, ports support transfers, multiple connections and `close()`, page close/navigation drops only that page's ports, and cross-origin construction throws `SecurityError`. Pinned by `crates/veyra-engine/tests/nested_workers.rs` and `crates/veyra-engine/tests/shared_workers.rs`.
- **ServiceWorker** lifecycle, scope, interception, updates, navigation preload, Background Sync, Periodic Background Sync, the Permissions API approximation and ServiceWorker inside dedicated workers run each worker on its own OS thread and `Interp`, with a browser-session registry keyed by origin and scope. Page API: `navigator.serviceWorker.register(url, { scope })` (default scope is the script directory; relative URLs resolve against the page; cross-origin scripts and scopes outside the script directory reject with `SecurityError`), `ready`, `getRegistration()`, `getRegistrations()`, `unregister()`, `controller`, and registrations persist for the browser session. Registration updates: `registration.update()` and the update check in `register()` fetch the script with cache bypass, compare bytes with stored workers, spawn an installing worker on change, fire `updatefound` on the registration, move installing -> waiting while the old active worker stays active, and activate the waiting worker after `skipWaiting()` + `clients.claim()` or when controlled pages close; identical bytes do nothing; a 404 or rejected install discards the new worker and leaves the old active. Navigation preload: `registration.navigationPreload.enable()`, `disable()`, `setHeaderValue(v)`, `getState()` (`{ enabled, headerValue }`); enabled navigations start a parallel network document fetch carrying `Service-Worker-Navigation-Preload: <headerValue>`, and the worker fetch event's `event.preloadResponse` resolves to that `Response` (undefined when disabled). Worker global: `ServiceWorkerGlobalScope` with `self.scope`, `self.registration`, `install`/`activate`/`fetch`/`message`/`sync`/`periodicsync` events, `event.waitUntil()`, `skipWaiting()`, `clients.claim()`, `clients.matchAll()`, `clients.get()` and `client.postMessage()`. Background Sync: `registration.sync.register(tag)`, `getTags()`, `unregister(tag)`; registering deduplicates tags before delivery, the worker `sync` event exposes `event.tag` and `event.waitUntil()`, and a rejected `waitUntil` re-queues the tag for retry on the same worker event-loop thread; `sync.unregister(tag)` and `registration.unregister()` clear pending tags. Periodic Background Sync: `registration.periodicSync.register(tag, { minInterval })`, `getTags()`, `unregister(tag)`; `minInterval` is stored per tag, duplicate tags before delivery coalesce, registering schedules the named event once through the same worker dispatch path as Background Sync, the worker `periodicsync` event exposes `event.tag` and `event.waitUntil()`, a rejected `waitUntil` retries, and `periodicSync.unregister(tag)` or `registration.unregister()` clears pending tags; `register` rejects with `NotAllowedError` when the `periodic-background-sync` permission is not `granted`. Permissions API approximation: `navigator.permissions.query({ name: 'background-sync' })` and `{ name: 'periodic-background-sync' }` return a `PermissionStatus` with `name`, `state` (`granted` by default on a plain page, matching Chrome's grant for installed/foreground contexts as an approximation), `onchange`, `addEventListener('change')`, `removeEventListener` and `dispatchEvent`; there are no real browser permission prompts, `state` is writable as a test hook and changing it updates the shared per-origin state and fires `change`. ServiceWorker inside a dedicated worker: dedicated worker globals expose `navigator.serviceWorker` with `register`, `getRegistration`, `ready` and `controller`; a worker can register a service worker and receive `controllerchange`, and fetch interception still applies to page requests under that scope. Installing workers do not control pages until they activate; a waiting worker takes over after `skipWaiting()` (when claimed) or when all controlled pages are gone. Fetch interception covers controlled page fetches, controlled navigations and script/stylesheet/image subresources within scope; `event.request` carries method, url, headers, mode and destination, `event.respondWith()` accepts synthetic `Response`, cached `Response` or `fetch()` from the worker, and no `respondWith()` uses the normal network path (with navigation preload enabled, an unhandled navigation uses the preloaded network response). Service worker script fetches and updates bypass interception and the HTTP cache with a direct `CacheMode::Reload` request (`Service-Worker: script`). `Cache`/`CacheStorage` work in pages and workers: `caches.open(name)`, `cache.add`, `addAll` (atomic), `put`, `match`, `matchAll`, `delete`, `keys`, `caches.has`, `delete`, `match`, Request/URL keys, `ignoreSearch`, `ignoreMethod`, `ignoreVary` and `Vary` header matching, per origin in creation order. Messaging both ways uses structured clone over the shared port hub with real `MessagePort` transfers, and `controllerchange` fires on control changes. Pinned by `crates/veyra-engine/tests/service_workers.rs`, `crates/veyra-engine/tests/service_workers_followups.rs` and `crates/veyra-engine/tests/service_workers_round112.rs` (loopback servers: core lifecycle, cached offline fetch and navigation, passthrough, worker network fetch, cache add/addAll/put/match/Vary/delete/storage, scope limits and validation, waiting worker, skipWaiting + claim, waiting takeover, subresources, messaging, unregister; changed/unchanged update, register update check, updatefound, waiting takeover, failed install and 404; navigation preload state/header/preloadResponse/disabled undefined; Background Sync duplicate dedupe, rejected waitUntil retry, getTags, sync.unregister and registration.unregister clearing; Periodic Background Sync duplicate dedupe, minInterval storage, rejected waitUntil retry, getTags, periodicSync.unregister and registration.unregister clearing, denied permission rejection and restore; Permissions API default granted states, onchange and addEventListener change events, removeEventListener, repeated query and missing descriptor rejection; ServiceWorker registered from a dedicated worker with ready, getRegistration, controllerchange, controller and page fetch interception). Out of scope: Push API / real push messages (no push service), real periodic scheduling timers from the browser, Permissions Policy integration, Cache API storage limits/quota simulation, and `updateViaCache` semantics beyond ignoring the HTTP cache. Approximations: no script MIME enforcement; preload responses reach the worker via polling; Background Sync and Periodic Background Sync retries use a short fixed delay; permissions are granted by default without prompts and are not persisted across browser sessions.
- `document.fonts` is iterable (`[...document.fonts]` no longer throws).
- `matchMedia` evaluates `aspect-ratio`, `min-aspect-ratio` and
  `max-aspect-ratio`.
- **Element metrics** answer from the box layout produced: `clientWidth` and
  `clientHeight` are the padding box (borders excluded, overlay scrollbars take
  no space), and `scrollWidth`/`scrollHeight` are the overflow extent — including
  text ink that overflows a fixed-height block and the end padding a scroll
  container adds after overflowing content. They are integers, as in Chromium,
  and zero for a non-replaced inline box; the root element reports the page's
  scroll offset through `scrollTop`/`scrollLeft`.
- **The root element's client box is the viewport** (CSSOM View §7.1.1), not its
  own padding box: a 2000px-tall document reports `documentElement.clientHeight`
  as 800 on a 800px-tall window, which is what full-height layouts read. A
  `position: fixed` box no longer extends the document's scrollable area either
  — a fixed backdrop at `top: 3000px` made a 2000px page scroll into blank
  space (`documentElement.scrollHeight` 3020 → 2000, Chromium's value).
- **`getComputedStyle(el, '::before' | '::after' | '::marker' | '::placeholder')`**
  returns the pseudo element's computed style; a pseudo that generates no box
  answers the initial values of each property, as Chromium does. `content` is
  serialized as Chromium does it — a string as `"x"`, a run of strings as
  one string (`"a" "b"` → `"ab"`), a keyword such as `open-quote` unquoted,
  and the absent value as `none` — because that is how code decides whether
  a generated icon exists. The parser used to keep only the first token and the
  cascade stripped the quotes, so `"a" "b"` rendered as `a"` and serialized
  as `"a"`; both are fixed, and `open-quote` renders `“`/`close-quote` `”`
  (a custom `quotes` property is not honored yet).
- **CSS transitions** run in the frame loop for interpolable properties
  (opacity, colors, borders, radii, transforms, sizes, insets, margins, padding,
  font size and letter spacing), with duration, delay, timing functions, computed
  values and `transitionrun`/`transitionstart`/`transitionend`/`transitioncancel`
  events. `@keyframes` animations are clocked by the frame loop with name,
  duration, delay, iteration count, direction, fill mode, play state, timing
  function, multiple animations and
  `animationstart`/`animationiteration`/`animationend`/`animationcancel`
  events. **Web Animations API**: `document.getAnimations()` and
  `element.getAnimations()` return live `CSSAnimation` and `CSSTransition`
  objects (stable per-record identity, `animationName`/`transitionProperty`,
  `playState`, `currentTime`, `startTime`, `effect` with `target`,
  `getTiming()` and `getComputedTiming()`, `finished` promise, and
  `pause()`/`play()`/`cancel()`/`finish()`/`reverse()` controls that drive the
  live CSS style and clock; finishing/cancelling retires the object with a
  stable idle/finished state; `playbackRate`/`updatePlaybackRate()` and
  `commitStyles()` are supported). Script-created animations from
  `element.animate()`, `new KeyframeEffect(...)` and `new Animation(...)` run
  on the same frame-loop clock and style/layout/damage/paint path as CSS
  animations, honoring duration, delay, iterations, direction, fill, easing,
  keyframe offsets and property-indexed keyframes, `play()`/`pause()`/`cancel()`/
  `finish()`/`reverse()`, `currentTime`, `playbackRate`, and live
  `effect.updateTiming()`. Scroll/view-driven animations use
  `animation-timeline: scroll()`/`view()` (axes `block`, `inline`, `x`, `y`;
  scroller `root`/`nearest`/`self` keywords), named timelines from
  `scroll-timeline-name`/`-axis` and `view-timeline-name`/`-axis`/`-inset`
  (and shorthands), and `animation-range`/`-start`/`-end` named ranges
  (`cover`, `contain`, `entry`, `exit`, crossings) with percentages/lengths;
  progress updates restyle, layout, damage and paint as the scroller moves.
  Script `ScrollTimeline`/`ViewTimeline` constructors attach via
  `element.animate()` options or `new Animation(effect, timeline)`, and
  `animation.timeline`/`getAnimations()` return live timeline objects.
  `animation-composition` and keyframe/effect `composite` (`replace`/`add`/
  `accumulate`) combine numeric, length/percentage, colour, opacity and
  transform values with the underlying value, and `getKeyframes()`/effect
  getters report the composite values. `Animation.persist()` and
  `Animation.replaceState` (`active`/`removed`/`persisted`) track finished
  animation replacement and protection. `timeline-scope` makes named
  `view-timeline-name` and `scroll-timeline-name` timelines visible to targets
  inside the scope ancestor, including sibling scrollers.
- Positioned `::before`/`::after` boxes in **block containers** get their own
  absolute layout pass, like flex and grid containers already did.
- **Generated content alone makes a line box.** An icon-only button is a
  `<button>` with no children and `::before { content: "\f101" }`. Veyra
  skipped the line whenever the element had no in-flow children, so such
  buttons were 0px tall against Chromium's 19px. `content: ""` and a
  `display: none` pseudo still generate no line, as in Chromium, preserved
  whitespace keeps its single line, and an element whose `::before` is
  `display: block` is laid out as a line of that block rather than as a block
  box of its own (background and margins on such a pseudo are not modeled).
  An **empty flex or grid container whose only content is generated** is not
  covered yet: it still lays out no line (icon-only flex buttons).
- An **empty flex or grid container still lays out its positioned children**.
  The empty-container path returned before the out-of-flow pass, so an absolute
  badge (or a positioned `::before` icon) inside `display: flex`/`grid` had no
  box at all and never painted. Measured against Chromium: flex child
  `[10,5,20,20]`, grid child `[40,5,20,20]` in both engines.
- **Settings and extensions have a page.** `veyra://settings` is a real
  document with its own stylesheet and script. Its controls talk to the
  browser through `window.veyra` (`getSettings`, `setSetting`,
  `listExtensions`, `setExtensionEnabled`, `uninstallExtension`,
  `listUserScripts`), which exists only on that document. An extension row
  comes from the live extension host: turning it off shuts its background
  down, and Remove uninstalls it. Two toggles change the next load: the
  JavaScript sandbox stops the page's own scripts, and the user-script toggle
  stops `*.user.js` files from running. The settings page itself stays live
  with the sandbox on, so its controls can be used to turn it off. Settings
  persist in `settings.tsv` next to the profile file.
- **User scripts.** `*.user.js` files in the profile's `user-scripts` folder
  run at document start in the page's own world, before the page's scripts.
  `@match` uses scheme/host/path wildcards, `@include` is a substring or
  glob, and `@exclude` wins. A file with no `@match` and no `@include` is
  skipped. `tests/settings_page.rs` pins the match, the order and the toggle.
- **A non-HTML response is one `<pre>`.** JSON, `text/plain` and other
  non-markup types render as their escaped body inside a single `<pre>` with
  `white-space: pre-wrap`, and `document.contentType` reports the response
  MIME type. JSON Viewer's live page went from no `<pre>` and 0 spans to a
  formatted tree of 330 spans with its own stylesheet; `tests/text_documents.rs`
  pins both the element and the no-markup-injection rule.
- **MV2 `webRequest` can redirect and rewrite headers.** A blocking
  `onBeforeRequest` listener's `redirectUrl` replaces the request before the
  connection is made (every later hop is filtered again, and MV3
  `declarativeNetRequest` `redirect` rules work too), while
  `onBeforeSendHeaders` and `onHeadersReceived` receive the real header arrays
  and apply the list a listener returns. `redirect-probe` asserts a stripped
  `?utm_...` URL never reaches the server and that request and response
  headers can be changed.
- **Content scripts run before `DOMContentLoaded`, in their own world.** A
  `run_at: document_start` script's listener now fires on the event, and a
  dispatch only invokes listeners registered by the dispatching interpreter.
  Background worlds also have `fetch`, which serves package resources, so an
  async `onConnect` body that awaits `fetch(chrome.runtime.getURL(...))`
  registers its port listener (`mv3-async-port` fixture).
- **Real WebSocket transport.** `new WebSocket(url, protocols)` supports `ws://`
  and `wss://` through the browser's proxy and TLS settings, subprotocol
  negotiation, masked client frames, text and binary messages (`ArrayBuffer`,
  `ArrayBufferView`, `Blob`), `binaryType` (`blob`/`arraybuffer`), `protocol`,
  `extensions`, `bufferedAmount`, ping/pong, fragmented frames and the close
  handshake with standard close codes and `CloseEvent`. Failed connections fire
  `error` then `close(1006, false)` and page teardown shuts sockets down. The
  client offers `permessage-deflate` and honors negotiated responses for incoming
  text/binary/fragmented messages (context takeover, `server_no_context_takeover`
  and window-bits parameters are parsed and validated); outgoing data messages are
  compressed with RFC 7692 raw deflate and RSV1 when the extension was negotiated
  (control frames stay uncompressed). Pinned over plain `ws://` and TLS `wss://`
  loopback servers with a self-signed test certificate.
- **File System Access API and Origin Private File System** run in `file_system.rs` and `file_system.js` over a real filesystem. `navigator.storage.getDirectory()` returns an OPFS `FileSystemDirectoryHandle` rooted at `<storage_dir>/opfs/<hex origin>` (a `veyra-data` temp fallback when a page has no storage directory). `FileSystemDirectoryHandle` exposes `name`, `kind`, `getFileHandle(name, { create })`, `getDirectoryHandle(name, { create })`, `removeEntry(name, { recursive })`, `resolve(possibleDescendant)`, `keys()`, `values()`, `entries()` and `for await` iteration; entries iterate in deterministic lexicographically sorted order, `for await (const [name, handle] of dir)` yields entries, and `resolve()` returns relative name arrays or null. `FileSystemFileHandle` exposes `getFile()` (real `File` bytes read from disk each call, so external edits are visible), `createWritable({ keepExistingData })`, `queryPermission()` and `requestPermission()` (`'granted'`). `FileSystemWritableFileStream` exposes `write()` for strings, `Blob`/`File`, `ArrayBuffer` and typed arrays (plus `{type:'write'|'seek'|'truncate'}` params), `seek()`, `truncate()`, `close()`, `abort()` and `getWriter()`; the stream buffers in memory, `close()` waits for pending writes and commits by writing a same-directory temp file then renaming it over the target, and `abort()` discards the buffer. Missing entries give `NotFoundError`, existing entries of the wrong kind give `TypeMismatchError`, invalid names give `TypeError`, and non-empty directories reject `removeEntry` without `recursive: true` with `InvalidModificationError`. Page pickers `showOpenFilePicker(options)`, `showSaveFilePicker(options)` and `showDirectoryPicker(options)` accept `types`, `multiple` and `excludeAcceptAllOption`. Headless/automated runs cannot open a real OS dialog, so pickers read a scripted test hook documented here: `window.__veyraFilePicker = { openFile: '/abs/file', openFiles: ['/abs/a', '/abs/b'], saveFile: '/abs/file', directory: '/abs/dir', cancel: true }`. The hook also accepts `open`/`save`/`dir` aliases, per-kind `cancelOpen`/`cancelSave`/`cancelDirectory`, function values called with the options, or a top-level function called with `{ kind, options }`; separate globals `__veyraOpenFilePickerPath(s)`, `__veyraSaveFilePickerPath` and `__veyraDirectoryPickerPath` are fallbacks. A missing hook, `cancel` flag, null value or empty path list rejects with `AbortError`; paths should be absolute (file URLs are converted). Pinned by `crates/veyra-engine/tests/file_system_access.rs` (temp-directory loopback: OPFS root/name/kind/permissions, create/read/write, write data types, seek/truncate/keepExistingData, atomic close, abort discard, reads after external disk edits, nested directories, sorted iteration and `for await`, `resolve`, wrong kinds/missing entries/invalid names, recursive removal, reload persistence, scripted open/save/directory pickers with real disk reads and writes, multiple files, wrong-kind and missing paths, cancel/no-hook `AbortError`). Out of scope: drag-and-drop `getAsFileSystemHandle`, `FileSystemObserver`, a real OS file picker dialog, and sandboxed iframe storage restrictions. Approximations: headless pickers use scripted paths instead of OS dialogs; permission queries/requests always return `granted`; writes buffer in memory and commit with a temp file plus rename.
- **JavaScript module top-level `await`** runs in resumable module evaluation for page `<script type="module">` entries and `import()` targets. A module is a record in the module graph: preparation fetches and parses dependencies in source order, evaluation runs dependencies before importers (a static importer waits while a dependency's top-level await is suspended), and a generator-backed runtime run suspends at each top-level `await` and resumes with the settled value or throw. Awaits work in blocks, `if`, `for`/`for-in`/`for-of`, `while`, `do-while`, `try`/`catch`/`finally` and expressions (including several awaits in one expression); exports flush before and after each resume, namespaces stay live for static and dynamic importers, re-exports/`export *` are populated after completion, and every module evaluates once. Dynamic `import()` of a module that is still suspended resolves only when its evaluation finishes; a rejected await inside a caught `try` is catchable, while an uncaught rejection is reported as a module error and rejects importers with `TypeError`. Finite timer chains and deferred dynamic imports settle a pending module before `DOMContentLoaded`/`load` (virtual horizon 5 s); a module awaiting a page promise that settles later resumes when that promise settles without holding up the load. Pinned by `crates/veyra-engine/tests/module_top_level_await.rs` (loopback HTTP server: nested blocks, loops, `try`/`catch` rejection and multiple awaits across timer turns; static dependency ordering and namespace imports; dynamic import of pending target, rejected target and classic-script `import()`; evaluate-once; uncaught module rejection; page-script promise resume). Dedicated and shared module workers (`new Worker(url, { type: 'module' })` and `new SharedWorker(url, { type: 'module' })`) use the same module records and `ModuleRun` driver in `worker.rs`: dependencies evaluate before the importer, dynamic `import()` from module evaluation and from later message handlers resolves only after the target's top-level await completes, exports fill the live namespace, and a failed root rejects importers and sends the dedicated worker `error` event. A shared module worker defers its queued `connect` events until root top-level await finishes. Pinned by `crates/veyra-engine/tests/module_worker_top_level_await.rs` (loopback HTTP: dependency awaits and final values, switch and labeled-loop awaits, pending dynamic import, later message-driven dynamic import, caught dynamic import rejection, uncaught worker await rejection error event, shared module worker connect plus later import). The generator statement machine now also resumes `switch` (including awaits in the discriminant and case bodies), labeled loops/switches/blocks, `with`, and multi-declarator `var`/`let`/`const` declarations (earlier declarators are skipped on resume); pinned by the eighth loopback page test. Approximations and limits: classic worker scripts keep their existing classic loader and do not process dynamic `import()`; shared-worker module evaluation failures are logged through the worker host console and clear pending connects because `SharedWorker` error events are not implemented (dedicated workers deliver `onerror`). Expressions that contain an await after an earlier side-effecting subexpression can still re-evaluate that earlier subexpression on resume (and a `switch` discriminant/case test expression with side effects before its await can repeat them); the await operand itself is not re-evaluated because sent values are replayed by await id. `for await...of` still uses the engine's existing synchronous for-of handling of async iterables. Cyclic module imports use the partial live namespace approximation; full spec async-cycle ordering and top-level await inside cyclic dependencies are not guaranteed. Async functions keep their existing await model; the resumable module driver applies to module top-level await only.
- **Server-Sent Events.** `new EventSource(url, { withCredentials })` streams over
  the browser's HTTP/TLS/proxy stack through `eventsource.rs`: `readyState`
  (`CONNECTING`/`OPEN`/`CLOSED`), `open`/`message`/`error`, custom named events,
  `onmessage` and `addEventListener`. The incremental parser handles UTF-8, an
  initial BOM, `\r\n`/`\r`/`\n` line endings, comments, multi-line `data:` joined
  with `\n`, `event:`, `id:` and `retry:` fields, plus chunked transfer frames.
  A dropped stream fires a non-fatal `error`, enters `CONNECTING` and reconnects
  after the server's `retry:` delay (default 3 s) with `Last-Event-ID`; HTTP error
  statuses, wrong content types, CORS failures and network failures end at `CLOSED`
  with `error` and no retry. Cross-origin requests send `Origin`, require a matching
  `Access-Control-Allow-Origin` (and `Access-Control-Allow-Credentials` when
  `withCredentials` is set) and omit cross-origin credentials without it; gzip and
  deflate response bodies are decoded, including chunked streams. `close()` stops
  reconnecting and page teardown closes the socket.
- **`file:` resources** load on pages opened from disk. `@font-face` sources,
  CSS `background-image` and `<img>` all used to be dropped: the URL parser
  only accepted `data:` and http(s), and the loaders only spoke to the network
  client. A local page now renders with its own fonts and images (verified by
  a fixture with a webfont and a red bitmap: before the fix the webfont fell
  back to DejaVu — 580px instead of 536px for the same string — and the image
  never painted).

Real sites at 1280×800 (Chromium → Veyra, in CSS px):

| site | element | Chromium | Veyra | delta |
| --- | --- | --- | --- | --- |
| github.com | `body` | 8502.3 | 8526.2 | +23.9 |
| github.com | `main` | 7403.1 | 7421.4 | +18.3 |
| github.com | `footer` | 1031.2 | 1036.8 | +5.6 |
| github.com | `h1` | – | – | exact |
- **Grid auto-repeat and flexible-track sizing.** `repeat(auto-fill|auto-fit,
  ...)` keeps its inner track list and fit flag instead of collapsing to one
  generic `1fr` column. Layout computes the repetition count from a track's
  fixed maximum when it has one (`minmax(100px, 200px)` counts 200px tracks)
  or its minimum otherwise (`minmax(100px, 1fr)` counts 100px tracks), expands
  every inner track definition (fixed `px`, bounded `minmax`, unbounded
  `minmax`, `fr`, `auto`), and removes empty `auto-fit` tracks before track
  sizing, remapping item columns so the used tracks share the space and gaps.
  A bare `1fr` track now has an `auto` minimum equal to its item's automatic
  minimum contribution (definite width, specified `min-width`, content width
  for `width: 100%`/percentage widths measured as `auto`, zero when an
  `auto`-width item clips its overflow, plus horizontal margins), while
  `minmax(0, 1fr)` keeps its explicit zero floor. Intrinsic grid max-content
  width uses the largest max-content contribution per flex factor as the flex
  fraction and clamps fixed and bounded tracks; min-content width sums column
  minimums (`minmax` floors, automatic minimums for `auto`/`fr` tracks).
  Pinned by a parser test, four layout unit tests and the engine fixture
  `tests/fixtures/grid-auto-repeat.html` (loopback DOM `getBoundingClientRect`
  boxes matching Chromium); 23 fixture cases were compared with Chromium.

## Memory and scrolling

Measured with `cargo run --release -p veyra-engine --example perf_probe -- <url> 8`
(RSS after dropping each page, with `malloc_trim` so the number is live memory and
not glibc's free lists) and `crates/veyra-engine/tests/scroll_repaint.rs`, which
asserts that every incremental scroll frame is pixel-identical to a full repaint.

| measurement | before | after |
| --- | --- | --- |
| kept per navigation, 8 420-node page | 87.6 MB | 1.1 MB |
| kept per navigation, 41-node page | 78.2 MB | 0.3 MB |
| DOM churn: 20 000 rows replaced (one JS turn) | +1 607 MB | +166 MB |
| DOM churn spread over 50 render turns | – | +47 MB |
| full viewport repaint, 1 200-card grid @1000×700 | 115 ms | 28 ms |
| one 120 px wheel notch on that page | 115 ms | 9–10 ms |
| shell frame buffer churn | ~8 MB allocated per frame | none (buffers reused) |

What was wrong and what changed:

- **Each page parsed its own copy of the embedded fonts: 72.7 MB.** Five DejaVu
  faces were re-parsed by every `FontSystem`, so opening a second tab doubled
  it and every navigation leaked another copy. The parsed faces are now shared
  per process (one 72.7 MB one-time cost, ~0 per page).
- **A dropped page was never freed.** Wrapper objects whose native methods
  capture the page state, listener callbacks that reach the global object, and
  the global object's bindings back into the state formed `Rc` cycles; dropping
  the `Page` released almost nothing (measured: `DomState` was never dropped).
  Teardown now clears those roots, releases the DOM arena, computed styles,
  decoded images, glyph bitmaps and web-font bytes in place, and shuts the
  interpreter down. A navigation keeps ~1 MB instead of ~78–88 MB.
- **Element wrappers were never released.** Every element a script touched kept
  a wrapper with dozens of closures for the life of the tab. After a DOM
  removal the page now drops wrappers that only the cache still references, and
  listeners/observers whose node is detached and unreachable.
- **Unbounded caches.** Decoded images are capped at 96 MB with LRU eviction,
  the regex cache at 512 entries, the error list at 200 and the decoded-image
  failure list at 4 096.
- **Scrolling rasterised the whole viewport.** A wheel notch now shifts the
  already painted canvas (memmove) and repaints only the exposed band plus any
  fixed-position areas, which is pixel-identical for whole-pixel scroll deltas.
  `stroke_round_rect` also ignored its clip (it wrote outside the band and
  double-blended borders), and rounded rects/gradients derived their geometry
  from the *clipped* rect, so anti-aliasing changed with the clip; both are
  fixed, which is what makes the incremental frame exact.
- **Paint cost per pixel.** Rounded rectangles computed a signed-distance field
  for every pixel instead of only the corner bands, text outside the clip still
  did a glyph lookup and a kern pair per character, and opaque pixels went
  through three float divisions; all three now take the cheap path.

- **Nested SVG viewports, SVG lengths and viewBox-only images (Round 120).**
  A nested `<svg>` now opens its own viewport: `x`/`y`/`width`/`height`
  resolve against the parent viewport (percentages and CSS units `em`, `ex`,
  `rem`, `pt`, `pc`, `in`, `cm`, `mm`, `px`; absent width/height default to
  100%), its `viewBox` maps into that viewport, child percentages resolve
  against the new viewport, and descendants are clipped to the viewport unless
  `overflow: visible` is set by attribute or inline style. Clipping uses a
  transformed viewport mask, so rotated/skewed nested SVGs clip correctly.
  `getBoundingClientRect()` for nested SVG shapes uses the outermost SVG root
  and reports the nested viewport's unclipped geometry like Chromium. Shape
  `x`/`y`/`width`/`height`/`cx`/`cy`/`r`/`rx`/`ry`/`x1`/`y1`/`x2`/`y2` accept
  CSS length units as well as percentages; `stroke-width="N%"` resolves against
  the viewport's normalized diagonal. Chromium rejects percentages and CSS units
  in `points` and path `d` data, so Veyra now rejects an invalid points list or
  invalid path as a whole instead of reading the numeric prefix and painting a
  wrong shape. External SVG images now distinguish absolute dimensions from an
  intrinsic ratio: an SVG with only a `viewBox` has no intrinsic dimensions and
  fills its containing block at the viewBox ratio (a 40x20 viewBox in a 400px
  box is 400x200), while an SVG with neither dimensions nor `viewBox` keeps the
  300x150 replaced-element fallback. Pinned by five `veyra-paint` SVG unit tests
  and engine regression `nested_svg_viewports_clip_and_size_viewbox_only_images`
  against `tests/fixtures/svg-nested-viewport.html`; a local probe matched
  Chromium for nested viewports, clipping/overflow, stroke width, invalid points
  and external SVG image boxes.

- **CSS Grid spanning-item track sizing (Round 126).** Grid tracks now carry a
  base size and a growth limit through intrinsic sizing, as CSS Grid §11.4
  defines them. Single-span items fill both (a max-content track uses the
  item's max-content contribution as its base, a fixed-floor minmax track keeps
  its floor as base and its content as growth limit), and spanning items are
  distributed with CSS Grid §11.5.1's space-to-tracks order. Space first fills
  affected tracks up to finite growth limits, freezing those tracks while
  infinite (empty) tracks absorb space; leftover base space goes equally to
  affected intrinsic-maximum tracks, and leftover growth-limit space goes
  equally to every affected intrinsic-maximum track (including min-content
  maximums, matching Chromium), with planned increases taking the maximum
  across each span batch so item order does not matter. A max-content track
  with a 150px item next to an empty max-content track now stays 150px while
  the empty track takes the span's remainder (e.g. `50px 150px 140px` instead of
  an equal split), a `minmax(0, max-content)` track keeps its 0 floor while the
  intrinsic neighbour absorbs the span, and infinite growth limits close at
  the base size afterwards. Pinned by `veyra-layout` unit test
  `grid_spanning_items_respect_track_growth_limits` and engine regression
  `grid_spanning_items_use_track_growth_limits` against
  `tests/fixtures/grid-span-tracks.html` (16 DOM boxes, 3 resolved grid track
  lists and a painted third-column pixel compared with Chromium).
  Approximations: items that cross a flexible track are skipped during
  intrinsic span distribution (flexible-track span expansion is unchanged);
  the intrinsic phases use one max-content contribution per item instead of
  separate min-content and max-content contribution phases, and auto/min-content
  max tracks keep the existing item width estimates, so min-content differences
  for text spanning items remain approximate; the infinitely-growable flag
  refinement between the two growth-limit phases is not modelled; margins on
  spanning items are added to their horizontal contribution as before.

- **`<details>` summary disclosure markers and inside list markers (Round 125).**
  The UA stylesheet gives `details > summary` block display, keeps the first
  summary of each `details` as `display: list-item` with
  `list-style-type: disclosure-closed` (or `disclosure-open` when `details`
  has `open`) and `list-style-position: inside`, and treats later summaries as
  plain blocks without a marker. Disclosure triangles are painted as filled
  vectors from Chromium's canonical paths: a `0.66em` symbol box sitting on
  the text baseline, a right-pointing closed triangle (0.86 mid-height factor)
  or down-pointing open triangle (0.07..0.93 vertical span), a `0.4em` inline
  end gap after the 1em symbol box, and the marker inherits text color and
  scales with font size. `list-style:none` or `summary { display: block }`
  removes the marker and the text starts at the content edge; a square marker
  inside the summary advances the text by the symbol advance. The
  `list-style` shorthand now resets type to `disc` and position to `outside`
  before its tokens, `:first-of-type`/`:last-of-type` count all same-tag
  siblings (previously only the adjacent sibling was checked, which made a
  second summary after a `<div>` look like a first-of-type), and
  `getComputedStyle()` exposes `listStyleType` (including `disclosure-closed`
  and `disclosure-open`) and `listStylePosition`. Pinned by `veyra-css` unit
  test `list_style_disclosure_values_and_shorthand_reset`, `veyra-layout` unit
  test `details_summary_uses_disclosure_marker_and_inside_advance`, and engine
  regression `details_summary_disclosure_marker_boxes_styles_and_pixels`
  against `tests/fixtures/details-marker.html` (19 boxes, 7 computed styles,
  5 text spans and 9 painted marker pixels compared with Chromium).
  Approximations: inside summary markers shift the whole content box by the
  marker advance, so wrapped summary lines and block children inside the
  summary all carry the indent, whereas Chromium's inline marker only indents
  the first line; ordinary `disc`/`circle`/`square` and counted markers still
  use font glyphs or text rather than vector symbol painting (inside symbol
  markers now reserve the Chromium-style symbol width but the glyph shape and
  size differ), so the vector path applies only to disclosure markers;
  outside disclosure markers and other outside markers use the existing
  negative-offset approximation; `::marker` pseudo-element styles and
  generated marker content are not supported, and `list-style-image` remains
  unsupported (the shorthand still resets type/position but ignores images);
  the summary cursor remains the existing UA `pointer` value.

- **`display: flow-root` BFC roots (Round 124).** `display: flow-root` and the
  multi-keyword `display: block flow-root` now establish a real block
  formatting context while keeping a block-level outer display. A flow-root
  contains its floated descendants (an auto-height root expands to the float's
  bottom edge), keeps child top and bottom margins inside its own box, and no
  longer lets a following block's top margin push an earlier float down; a
  floated child before a `margin-top: 16px` block now starts at the root's top
  edge as in Chromium. `getComputedStyle().display` (and the DevTools style
  panel) reports `flow-root` for the block-level form, and `inline flow-root`
  keeps reporting `inline-block` like Chromium. Pinned by a new `veyra-css`
  unit test `display_flow_root_sets_bfc_flag_and_wide_keyword_copies_it` and
  engine regression `flow_root_establishes_bfc_and_contains_floats_and_margins`
  against `tests/fixtures/flow-root-bfc.html` (15 DOM boxes and 5 painted
  pixels compared with Chromium, plus computed display values). Approximations:
  the outer display stays `Display::Block` with a separate `flow_root` flag,
  and only the existing one- and two-keyword display forms are handled
  (`flow-root`, `block flow-root`, `inline flow-root`); combinations such as
  `flow-root list-item` are not parsed as flow-root and fall back to the
  existing parser mapping. Its containment and margin rules reuse the existing
  BFC layout machinery shared with overflow/flex/grid/inline-block roots.

- **SVG square line caps, CSS `d` path data and hidden DOM boxes (Round 123).**
  `stroke-linecap: square` now extends the first and last segments of each
  open SVG subpath (including each dashed piece) by half the stroke width
  along the segment tangent, instead of rendering as a butt cap. Closed
  subpaths, whose endpoint repeats the first point, get no square caps. The
  CSS `d` property is cascaded like the other SVG presentation properties:
  `path("...")` data is decoded and `none` empties the path, in both the
  rasteriser and the DOM `Measurer`, and overrides the markup `d` attribute.
  `visibility: hidden` SVG elements and their descendants now keep their
  geometry in DOM boxes as Chromium does, while painting still hides them;
  `display: none` and non-rendered definition containers keep empty boxes.
  Pinned by two new `veyra-paint` unit tests
  (`square_caps_extend_open_subpaths_not_closed_shapes`,
  `visibility_hidden_keeps_svg_boxes_but_display_none_does_not`) and engine
  regression `svg_square_caps_css_d_and_visibility_boxes` against
  `tests/fixtures/svg-leftovers.html` (6 boxes and 11 pixels; a Chromium probe
  matched the geometry, CSS path and cap pixels). Approximations: CSS `d`
  accepts plain `path("...")` strings with simple backslash escapes; CSS hex
  escapes and other functions leave the markup `d` in charge; an open subpath
  whose last point equals its first is treated as closed for square caps; and
  square caps under non-uniform/skewed transforms extend in device space along
  the mapped segment with the existing maximum-axis stroke-width scaling.
  `visibility: hidden` still hides a whole painted subtree, so a descendant
  with `visibility: visible` does not override it.

- **SVG stylesheet-cascaded presentation properties and geometry (Round 122).**
  Stylesheet declarations for SVG presentation properties now reach both the
  SVG rasteriser and the DOM `Measurer`, not only markup presentation
  attributes and inline `style`. The layout engine collects the winning
  declarations for `fill`, `fill-opacity`, `fill-rule`, `stroke`,
  `stroke-width`, `stroke-opacity`, `stroke-dasharray`, `stroke-dashoffset`,
  `stroke-linecap`, `stroke-linejoin`, `opacity`, `display`, `visibility`,
  `overflow`, `clip-path`, `clip-rule`, `mask`, `filter`, markers,
  `font-size`/`font-family`/`font-weight`/`font-style`, `letter-spacing`,
  `text-anchor`, `stop-color`, `stop-opacity`, `image-rendering` and geometry
  (`x`, `y`, `width`, `height`, `cx`, `cy`, `r`, `rx`, `ry`, `x1`, `y1`, `x2`,
  `y2`), resolves `var()` against the element's custom properties, and hands
  them to the rasteriser and `Measurer` aligned with the fragment's pre-order
  elements. The root `<svg>` keeps its laid-out CSS box as the viewport (and
  its box painter keeps applying root `opacity`/`mask` once), injected
  cross-SVG `<symbol>` fragments carry their own overrides, and the painter's
  SVG cache key includes the overrides. CSS geometry applies to shapes such as
  `<rect>`; CSS geometry on nested `<svg>` is ignored as Chromium ignores it.
  Pinned by the `veyra-paint` unit test
  `style_overrides_fold_into_renderer_and_measurer` and engine regression
  `svg_stylesheet_cascaded_presentations_and_geometry` against
  `tests/fixtures/svg-css-styles.html`; a local Chromium/Veyra probe matched
  the nested viewport, shape, symbol and text boxes and the painted pixels.
  Approximations: CSS-wide keywords (`inherit`, `initial`, `unset`, `revert`,
  `revert-layer`) in these declarations are skipped, leaving the markup
  attribute or inline style in place; CSS `width`/`height` geometry supports
  px, percentages and zero-percent `calc()` only (other computed `Length`
  variants are skipped); an unresolvable or invalid `var()`, and other
  functions the SVG attribute parser cannot evaluate (`calc()`, `min()`,
  `max()`, `clamp()`, `env()`, `color-mix()`, `light-dark()`) in SVG
  properties, are skipped and leave the markup attribute instead of resetting
  to the initial/inherited value or invalidating the property; a selector that depends on the symbol's original ancestor chain (for
  example `#sprite .sprrect`) can apply to an injected symbol where Chromium's
  `<use>` shadow tree does not match it (class and type selectors match both);
  `visibility: hidden` SVG elements paint nothing but still report empty DOM
  boxes (existing `Measurer` behavior); the CSS `d` property remains
  unsupported, square stroke caps still render as butt caps, and dash lengths,
  offsets and stroke widths under non-uniform/skewed transforms still use the
  maximum axis scale. External SVG intrinsic CSS units still use the initial
  16px font, and `getComputedStyle` still does not serialize presentation
  attributes.

- **SVG preserveAspectRatio, dashed strokes and presentation units (Round 121).**
  `preserveAspectRatio` now honours all nine alignments (`xMin`/`xMid`/`xMax`
  with `YMin`/`YMid`/`YMax`), `meet` and `slice`, ignores a leading `defer`,
  stretches for `none`, and defaults to `xMidYMid meet`; it applies to the root,
  nested `<svg>`, `<use>`/`<symbol>` (the target's value wins, then the `<use>`
  one), markers, `<image>` and the DOM `Measurer`. `stroke-dasharray` and
  `stroke-dashoffset` are parsed from presentation attributes and inline style
  (numbers, percentages relative to the normalized diagonal, and CSS units),
  inherit through `<g>`/`<use>`, repeat odd patterns, and split mapped shape
  outlines into dash pieces; closed shapes repeat their first point so their
  closing edge is stroked and a dash pattern runs around the whole outline.
  `opacity`, `fill-opacity` and `stroke-opacity` accept percentages as well as
  numbers; `font-size` accepts CSS units and percentages of the parent font
  size; `letter-spacing` accepts CSS units (and is no longer counted twice
  alongside the font shaper's own spacing); text `x`/`y`/`dx`/`dy`/`textLength`
  and `textPath` `startoffset` resolve percentages against the viewport axis
  and CSS units against the font size in both render and DOM measurement.
  `SvgFont` now carries per-property flags, so the engine passes only font
  properties a stylesheet actually declared and SVG presentation attributes
  keep deciding the rest. External SVG intrinsic sizing parses CSS-unit
  `width`/`height` attributes (`em`/`ex`/`rem` against the initial 16px font,
  plus `pt`/`pc`/`in`/`cm`/`mm`/`px`) instead of taking a numeric prefix.
  Pinned by three new `veyra-paint` SVG unit tests (plus extra assertions in
  the existing intrinsic-layout test) and engine regression
  `svg_presentation_aspect_dashes_opacity_units_and_images` against
  `tests/fixtures/svg-presentation.html`; a Chromium comparison matched the
  alignment/slice and external-image boxes, dash pixels, opacity pixels and
  text positions/widths (text height follows Veyra's font metrics).

- **SVG icon viewport and percentage geometry (Round 119).** Inline SVG roots
  with only CSS dimensions (no `viewBox` or numeric `width`/`height`, such as
  Lobsters' 18x18 logo) now use their painted box as the SVG viewport instead of
  refusing to render. Percentage lengths on `rect`/`circle`/`ellipse`/`line`
  resolve against that viewport, circle radius uses the normalized diagonal,
  and `<use>` percentage `x`/`y`/`width`/`height` values resolve before the
  symbol viewBox mapping. `getBoundingClientRect()` for child SVG shapes uses
  the same viewport, so `rect width="100%" height="100%"` reports 18x18 and
  paints. Pinned by two `veyra-paint` SVG unit tests and engine regression
  `inline_svg_without_viewbox_paints_percentage_shapes` against
  `tests/fixtures/svg-viewport-percent.html`; the live Lobsters header logo now
  matches Chromium's capture.

- **Grid limits (Round 118).** `minmax(<min>, auto|min-content|max-content)`
  keeps its keyword maximum (`GridTrack::MinMaxIntrinsic`) and sizes from the
  item's minimum or maximum content contribution in definite, max-content and
  min-content grids. Intrinsic spanning items no longer force bounded fixed-max
  tracks to absorb extra space: fixed and bounded tracks stay at their limits
  and only keyword/auto/flex tracks receive the contribution (equal increments
  after base sizes and internal gaps), so `100px minmax(50px,80px) auto` with a
  350px spanning item resolves to `100px 80px 200px`. A spanning item over two
  keyword max tracks splits the extra space after their base sizes
  (`minmax(0,min-content) minmax(0,max-content)` with 100px/50px items and a
  240px span gives `145px 95px`). Positive column lines past the template now
  create implicit auto columns instead of clamping into the last explicit
  column, and a grid with no template columns uses an implicit `auto` column.
  Percentage rows (`50%`, `minmax(20%,30%)`, `minmax(20%,25%)`) in an
  indefinite-height grid are treated as content-grown during the first pass,
  then resolved against the grid's final content height (sum of rows and gaps)
  and the remaining height is redistributed to flexible rows with frozen
  floors, so `minmax(10px,2fr) minmax(20%,25%)` with a 20px item resolves to
  `15px 5px`, `50% 50%` to `10px 10px`, and `minmax(20%,30%) 1fr` to
  `6px 14px` while a definite 200px height stays `150px 50px`. Pinned by
  `tests/fixtures/grid-limits.html` and the engine regression
  `grid_limits_intrinsic_max_keywords_cyclic_rows_and_span_order`, plus expanded
  parser assertions in `auto_repeat_keeps_inner_track_and_fit_flag`.

- **Grid leftovers (Round 117).** `display: inline-grid` now uses the grid
  intrinsic max/min-content sizing path and lays out as a shrink-to-fit atomic
  inline. `minmax()` keeps its flex factor (`minmax(100px, 2fr)`), keeps
  percentage bounds for resolution against the grid container width
  (`minmax(150px, 25%)`), and supports mixed percentage/length floors. Spanning
  items distribute intrinsic contributions in span order, freezing fixed and
  bounded tracks at their growth limits before sharing the rest. `getComputedStyle`
  for `grid-template-columns`/`grid-template-rows` returns the resolved pixel
  track list from layout. Pinned by `tests/fixtures/grid-leftovers.html` and the
  engine regression test of the same name, plus the parser unit test.

No tracing collector: a page's JS object graph can still retain a small amount
of bookkeeping after teardown, but not its DOM, styles, images or glyphs. A
scroll delta that is not a whole number of pixels falls back to a full repaint
(the wheel only produces whole ones).

## YouTube compatibility pass (Round 128)

Measured with the release binary at 1280x900 after a 12 s wait, against live
youtube.com. Logs and screenshots are in `artifacts/youtube/` (`home.log`,
`watch.log`, `search.log`, `home.png`, `watch.png`, `search.png`).

Fixed in the engine and pinned by existing testsite rows (so the testsite stays
164 checks and the perf corpus does not grow):

- `fetch()` and `new Request(request, init)` read the Request's internal
  `__req_*` slots instead of public properties that page code can shadow; an
  empty copied body no longer wipes the init body. Pinned by the `Response /
  Request constructors` row (copy, shadowed method/url, POST fetch).
- `HTMLCollection` exposes numeric indices (`collection[0]`, `collection[9] ===
  undefined`) through a Proxy, live like `length`/`item()`. Pinned by the
  `getElementsByClassName is live` row.
- `Date` ISO parsing applies `+HH:MM`, `-HH:MM` and `+HHMM` timezone offsets
  and retains milliseconds. Pinned by the `Date: ISO parse and UTC methods`
  row.
- ShadyDOM compatibility: prototype method trampolines now follow methods that
  page code replaces after elements exist (`append`, `prepend`, `before`,
  `after`, `replaceWith`, `insertAdjacentElement` included), and the non-node
  `EventTarget` methods are marked so ShadyDOM does not copy them over node
  listeners. `document.readyState`/`readystatechange` lifecycle and the
  PolySi wrapper path also changed: `upgrade_element` merges
  `polymerController.observedAttributes`, and `run_custom_element_lifecycle`
  calls `polymerController.attributeChangedCallbackWrapper` when the element
  has no own `attributeChangedCallback`.

### Round 129 follow-up: title, search and player layout (2026-12-19)

Same-day continuation of the YouTube pass on the next commit. Changes:

- ShadyDOM roots are traversed by element collection and lifecycle walks
  (`Document.shady_roots` host mapping, ShadyRoot parent helpers), and
  `DocumentFragment` no longer forwards `appendChild`/`insertBefore`/
  `removeChild`/`replaceChild` so ShadyDOM's `Node.prototype` patch wins.
  Prototype swapping skips engine forward stubs, and custom element upgrade
  keeps pre-upgrade own data properties across the prototype swap. Result:
  `yt-formatted-string` metadata and result titles render.
- `hidden` reflects the content attribute with mutation records on both the
  wrapper and `Element.prototype`, and ignores Polymer Resin's `"zClosurez"`
  rejection sentinel so boolean bindings do not hide content.
- Async functions use the generator path-state driver with task/timer/settle
  depth guards; testsite assertions for hidden reflection/prototype, template
  cloning and custom element pre-upgrade properties are folded into existing
  DOM rows (still 164 checks).

Current observed state (1280x900, release binary, 3 s wait):
- **Home**: title `YouTube`; history-off message is shown in `ytd-browse`
  (locale/session has no recommendations, same as Chromium); `ytd-browse`
  `[72,56,604,416]`; 3 console errors (promise `undefined`). The viewport
  screenshot is still white.
- **Watch**: document title and `h1 yt-formatted-string` both show
  `Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)`
  (`ytd-watch-metadata [16,575,880,210]`, title `[16,577,644,24]`). The real
  `#player` is inside `#primary-inner` at `[16,68,880,495]`; the server
  skeleton `#player.skeleton` remains under `BODY` at `[0,56,1280,48]`.
  `<video>` is `[24,80,806,453]` with readyState 0. 3 console errors (promise
  `undefined`) plus 1 timer error (`__shady_insertBefore` on null).
- **Search**: title `lofi music - YouTube`; `ytd-two-column-search-results-
  renderer` is visible (`hidden=false`, `display:flex`, `[96,112,1160,7076]`);
  result titles render (`lofi hip hop radio ...`); 6 result rows in the
  latest run (6-12 across runs vs Chromium 19); first row `[96,112,1160,162]`
  vs Chromium 281 because `ytd-thumbnail` is `500x0` while its image is
  `500x500`; 6 console errors (4 promise `undefined`, `Error: Bi`, TypeError
  reading `message`).

Current observed state (same build):

- **Home**: document title `YouTube`; `ytd-app` and `ytd-rich-grid-renderer`
  exist, `ytd-app` has no `disable-upgrade`. No `ytd-rich-item-renderer` is
  mounted (only one rich section), scroll height is the 900 px viewport, and
  the screenshot is blank white. 115 console/error lines include the ShadyDOM
  recursion cut (`_renderSelf is 401 frames deep`), `Uncaught Error: cannot set
  properties of null (setting 'hidden') [line 301]`, many `Uncaught (in
  promise) undefined`, and `Error: jb` rejections.
- **Watch**: document title is the video title; `ytd-watch-metadata` mounts
  with 2 children (880x36 at 16,76) and `ytd-watch-flexy` is upgraded. The
  metadata title text is still empty (`yt-formatted-string` has `is-empty`
  and its `yt-attributed-string` child does not render; `_renderSelf` recursion
  cut is logged). `#player` is 880x0, `#player-container-inner` padding-top is
  0 px, and `ytd-watch-flexy` reports
  `--ytd-watch-flexy-height-ratio: NaN` / `--ytd-watch-flexy-width-ratio: 1`.
  `<video>` has readyState 0 and videoWidth 0; `typeof MediaSource` is
  `undefined` and `navigator.requestMediaKeySystemAccess` is absent. The
  screenshot shows only the YouTube header and search bar; 93 console/error
  lines include 89 `Uncaught (in promise) undefined`, 2 `TypeError: cannot read
  properties of null (reading 'style')`, the `hidden` null error and the
  recursion cut.
- **Search**: `ytd-search` exists (1208x32) and has 4 `ytd-video-renderer`
  elements; the final probe shows the search and renderers without `hidden`
  and with computed `display: block`, but the renderer rect is 0,0,0,0, the
  `#title` text is empty and the screenshot is blank white. 93 console/error
  lines include 88 `Uncaught (in promise) undefined`, the `hidden` null error
  and Polymer JSON attribute warnings.

Out of reach by design:

- **DRM/Widevine playback cannot be done.** Veyra has no `MediaSource`/MSE,
  no EME (`requestMediaKeySystemAccess`/CDM/Widevine) and a stub `<video>`
  (`videoWidth === 0`, readyState 0). YouTube protected streams need EME/Widevine;
  YouTube playback in general needs MSE, source buffers and a real media/codec
  pipeline. No video or audio plays here, including unprotected videos. The
  player's zero height follows from the missing video metadata
  (`height-ratio: NaN`), not from a CSS padding rule.
- **Remaining engine gaps**: home/watch screenshots are still white (paint
  order/background or screenshot cache issue); search thumbnails compute
  `500x0` (image `500x500`) so rows are shorter than Chromium; the watch
  skeleton is not removed; unhandled promise rejections are reported late/as
  `undefined`; a timer still calls `__shady_insertBefore` on null; search
  results are 6-12 vs Chromium 19 and the guide-data handler hits a TypeError.
  Home, watch and search now have real DOM text/layout, but are not yet fully
  usable pages.

### Round 130: YouTube paint, search sizing and promise reports (2026-12-19)

Next commit on the same branch. Changes:

- **Paint clipping**: `overflow` on `html` or `body` propagates to the
  viewport and must not clip the box itself. YouTube sets
  `body { overflow-y: scroll }` while its app shell is out of flow, so body's
  own height was 0 and the painter clipped away the whole page. The painter now
  skips the self-clip for `html`/`body` and for their layer clip collection.
  Pinned by `body_overflow_scroll_does_not_clip_page_content` in
  `veyra-paint`.
- **Search layout**: block-level generated `::before`/`::after` boxes now take
  part in block flow, and a generated pseudo box no longer lays out the host's
  DOM children. Percentage `height` on replaced elements resolves against the
  containing block's height (and behaves as auto when it is indefinite), so
  YouTube's `height:100%` thumbnail follows its 720x404 image. Search first
  row is now `280.55` px tall (Chromium 281), thumbnail and image
  `500x280.55`, next row y=409. Layout conformance 155/155.
- **Promise reporting**: a rejected promise was reported as uncaught at the
  moment it settled, before a `.catch` or `await` in the same turn could
  attach. Reporting now runs at the microtask checkpoint and checks a
  `handled` flag set by `then`/`catch` and by `await`. This removed the false
  `Uncaught (in promise)` lines on YouTube.

Measured (1280x900, release binary, 10-12 s wait; logs and screenshots in
`artifacts/youtube/`):

- **Home**: 0 console errors; screenshot shows masthead/search, guide entries,
  history-off message and the gray consent overlay (Chromium shows the same
  overlay).
- **Search**: 0 console errors; screenshot shows masthead, search box and the
  result list with real thumbnails and text. 15 result rows at 12 s wait
  (`performance.now() ~49.5 s`), vs Chromium 19; previously 7-9. Load is still
  slow because page scripts and layout rebuilds dominate.
- **Watch**: title `Rick Astley - Never Gonna Give You Up (Official Video)
  (4K Remaster) - YouTube`; screenshot shows masthead, title, description,
  channel actions, event tickets and recommended videos with thumbnails. The
  player area is blank. 1 error (`uncaught timer: ... __shady_insertBefore` on
  null) vs 7 in Chromium (401 and DNS); the promise `undefined`, `Error: Bi`
  and TypeError `message` entries no longer appear. `#player.skeleton` is
  still under `BODY` because the player API never initialises without media
  support.

Remaining on YouTube: watch skeleton removal, the timer error from a detached
`dom-repeat` wrapper (`ShadyDOM.wrap(null)`), search result count 15 vs 19 at
fixed wait, and slow live load (about 37 s for search and about 100 s for
watch in these runs).

### Native media playback (Rust): MP4/fMP4, MSE, video paint (2026-12-19)

Merged with the media branch. This supersedes the media notes in Round 128
above (no `MediaSource`, stub `<video>`): those record the state before this
merge.

- **Media element** [play/seek/pause/rate/loop/autoplay]: real
  `HTMLMediaElement`/`HTMLVideoElement` state (`readyState`, `networkState`,
  `currentTime`, `duration`, `paused`, `muted`, `volume`, `buffered`,
  `playbackRate`, `seeking`, `videoWidth`/`videoHeight`), `play()`/`pause()`
  promises, `load()`, `loop`, and `loadstart`/`loadedmetadata`/`loadeddata`/
  `canplay`/`play`/`playing`/`timeupdate`/`pause`/`seeking`/`seeked`/`ended`/
  `error` events. `seeking` reads true until the target frame is decoded (or a
  400 ms timeout); unmuted `play()` without a gesture rejects
  `NotAllowedError`.
- **Decoding**: pure C/Rust path, no FFmpeg on the machine. `openh264` 0.9.10
  (bundled C source, built with `cc` + `nasm-rs`) decodes H.264 video;
  Symphonia 0.5.4 decodes AAC audio; `veyra-media` demuxes progressive MP4
  and incremental fMP4 (split appends). Decode runs on a worker thread per
  element with a bounded 48-frame cache.
- **MSE**: `MediaSource` + `SourceBuffer` for
  `video/mp4; codecs="avc1…,mp4a…"`; `addSourceBuffer`, `appendBuffer`,
  `buffered`, `endOfStream`, `changeType`, `abort`, `remove`,
  `sourceopen`/`sourceended`/`updateend`, and `URL.createObjectURL(mediaSource)`.
- **Paint**: decoded frames draw in the node-keyed canvas-image layer with
  `object-fit` (fill/contain/cover/none/scale-down; `video` defaults to
  `contain` in the UA sheet) and `object-position` (1–4 value forms;
  `getComputedStyle` reports real `objectFit`/`objectPosition` values).
- **Fixtures and tests**: `tests/fixtures/media/{clip.mp4,clip_frag.mp4}` are
  locally generated (2 s, 160x120, 15 fps, H.264 baseline + AAC 440 Hz, testsrc
  with timecode; no copyrighted media). Tests: `veyra-media` demux/decode, plus
  `veyra-engine/tests/media_playback.rs` and `media_style.rs` (direct src, MSE
  fMP4, seek/pause/rate, autoplay policy, computed style).
- **Audio output**: behind the optional `audio` cargo feature (`cpal` 0.15,
  default off). Not built or verified here: no ALSA/Pulse headers and no audio
  device. No sound was heard in any test.
- **Not supported**: WebM/VP8/VP9/Opus/AV1 and H.265
  (`MediaSource.isTypeSupported` returns false); no DRM/Widevine/EME
  (`navigator.requestMediaKeySystemAccess` is absent).
- **YouTube watch page (merged build, 1280x900)**: the page uses MSE and
  accepts `video/mp4; codecs="avc1.4D401E"` and
  `audio/mp4; codecs="mp4a.40.2"` (`addSourceBuffer` succeeds for both), while
  VP9/AV1/Opus probes return false. Unmuted `play()` is rejected
  `NotAllowedError` (no gesture). Playback does not start: the player does not
  call `appendBuffer` and load stalls in a player-script turn (details in
  `docs/HANDOFF.md` and `artifacts/youtube/`).

## Remaining

Ordered by how much they cost on real pages.

1. **Text stack approximations after Round 127 (FreeType + HarfBuzz).** The
   pure-Rust `fontdue` path and the old web-font hinted-advance gap are gone:
   native FreeType supplies hinted metrics/rasterisation and HarfBuzz shapes
   kerning, ligatures, Arabic joining and variable `wght`/`opsz`. Remaining
   approximations and gaps:
   - **Native library dependency.** Desktop builds link shared
     `libfreetype`/`libharfbuzz` (system packages on Linux/macOS; vcpkg DLLs
     staged for Windows). The Linux/macOS release archives do not bundle those
     shared libraries, so the runtime machine needs them installed. Android
     builds switch both crates to bundled sources and need the NDK C/C++
     compilers, but that path was not built here (no NDK/SDK/JDK). The
     Windows/macOS CI steps were not run here either.
   - **Font sources.** Only the bundled DejaVu Sans/Serif/Mono faces and
     downloaded `@font-face` faces are used; there is no system-font discovery
     beyond those, no color glyphs (COLR/sbix), no bitmap strikes and no
     vertical-text layout.
   - **OpenType controls.** HarfBuzz runs with its default features (turning
     `liga`/`clig` off under letter-spacing); `font-feature-settings`,
     `font-kerning` and `font-variant-*` are not plumbed into shaping.
     `font-variation-settings` is unsupported: only the `wght` and `opsz`
     design axes are set, all other axes keep their defaults.
   - **Faces and styles.** Missing bold/italic faces are synthesised in
     software (embolden/skew) rather than selected from a real face; runs split
     at face boundaries for fallback, so kerning/ligatures cannot span two
     faces. Antialiasing is grayscale only, not LCD subpixel.
   - **Hinting/rounding.** Advances are grid-fitted to whole CSS pixels to match
     Chromium's 1x FreeType layout; unusual fonts, variable-font instances or
     fractional-DPI/subpixel layouts can still differ by a fraction and wrap or
     space differently. All 155 layout-conformance cases, the details-marker
     text spans and the testsite metric rows currently match Chromium.
   - The old `shape.rs`/`arabic_tables.rs` modules stay compiled with their
     existing tests, but painting/shaping no longer uses their precomputed
     presentation-form substitution; HarfBuzz shapes original Unicode.
2. **Narrow grid leftovers.** Repeated tracks (`repeat(auto-fill|auto-fit,
   ...)`), `inline-grid` intrinsic/layout sizing, `minmax()` flex factors,
   percentage bounds and keyword maximums (`auto`, `min-content`, `max-content`),
   spanning-item intrinsic distribution with finite growth limits and keyword
   max tracks, resolved pixel track lists in `getComputedStyle`, automatic
   minimums for `1fr`/`auto`, and percentage `grid-template-rows` in
   indefinite-height grids are now implemented (see Completed). Remaining
   narrow cases: spanning items crossing flexible tracks are skipped during
   intrinsic span distribution, and the intrinsic phases use one max-content
   contribution per item instead of separate min-content/max-content phases
   (text spanning items' min-content differences remain approximate); keyword
   row tracks take content height and their fixed minimum but have no separate
   row min-content/max-content contribution; cyclic percentage rows use one
   content-height pass followed by resolving percentages and flexible rows
   (percentage rows whose content also depends on the resolved percentage can
   differ from a full iterative intrinsic sizing); positive explicit grid lines
   past the template create implicit tracks, but negative lines resolve only
   against the explicit template; `getComputedStyle(grid-template-columns/rows)`
   reports resolved tracks only for laid-out grids (pseudo-elements, subgrids and
   unlaid-out or detached elements fall back to declaration serialization); and
   repeat counts remain capped at 1000 tracks.
3. **SVG viewport leftovers.** Nested `<svg>` viewports/clipping, CSS units and
   percentages on shape geometry and `stroke-width`, full `preserveAspectRatio`
   alignment/meet/slice, dashed strokes, percentage opacities, CSS-unit
   `font-size`/`letter-spacing`/text positions, invalid percent/CSS-unit points
   and path data, external SVG images with only a `viewBox` or CSS-unit
   intrinsic sizes, and stylesheet-cascaded SVG presentation properties and
   shape geometry are now handled (see Completed). Remaining narrow cases:
   CSS-wide keywords (`inherit`, `initial`, `unset`, `revert`, `revert-layer`)
   in stylesheet SVG declarations are skipped, leaving the markup attribute or
   inline style; CSS `width`/`height` geometry supports px, percentages and
   zero-percent `calc()` only; an unresolvable or invalid `var()` and other
   unsupported functions (`calc()`, `min()`, `max()`, `clamp()`, `env()`,
   `color-mix()`, `light-dark()`) leave the markup attribute instead of
   resetting to the initial/inherited value; CSS geometry on nested `<svg>` is
   ignored as Chromium ignores it (shape geometry applies); a selector that
   depends on a symbol's original ancestor chain can apply to an injected
   symbol where Chromium's `<use>` shadow tree does not match it; CSS `d`
   accepts plain `path("...")` strings with simple escapes only, and open
   subpaths whose endpoints coincide are treated as closed for square caps;
   `visibility: hidden` keeps geometry boxes but still hides a whole painted
   subtree, so a descendant with `visibility: visible` does not override it;
   overflow values other than `visible` (including scroll/auto) clip like
   hidden; dash lengths, offsets, stroke widths and square caps under
   non-uniform/skewed transforms use the transform's maximum axis scale and
   device-space tangent rather than exact elliptical paths; path `d`/points
   units remain rejected as Chromium does; external SVG intrinsic CSS units
   resolve `em`/`ex`/`rem` against the initial 16px font because an image has
   no page font context; `getComputedStyle` for SVG text still does not
   serialize presentation-attribute `font-size` or `letter-spacing` (the
   rasteriser and DOM boxes do apply them); and Dawn's search-sprite icon could
   not be retested while `dawn.dev` DNS did not resolve.
4. **`compare_sites.mjs`** prints deltas but asserts nothing, so a rendering
   regression does not fail a run.
5. **CI packaging** (fixed this pass): the alpha workflow staged the fresh
   binary inside the repository's committed `dist/` and archived the directory,
   so every archive shipped the stale Windows binaries. It now stages outside
   the checkout, smoke-tests each freshly built binary (`veyra version`), checks
   that `Cargo.lock` was committed, and updates an existing tag release instead
   of failing with `already_exists`.

## Script execution and grid placement

Two defects made a large, ordinary page unusable; both are pinned by tests now.

- **`RegExp` ignored the sticky (`y`) flag.** `lastIndex` was consulted only for
  `g`, every `exec()` scanned forward from index 0, and a sticky match never
  advanced `lastIndex`. `@fluent/syntax`'s tokenizer — which MDN runs on its
  first message lookup — is a `while` loop over a sticky regex, so it re-read
  the same token forever: the page never reached `load` (still running after
  120 s, ~200k interpreter steps per second at one source offset). Sticky
  matching now anchors at `lastIndex`, advances it (one code point past an empty
  match, as the spec counts) and resets it to 0 on failure. MDN Web Docs now
  loads in 1.9 s.
- **Named-line grid placement.** `grid-template-*` names were parsed, but a
  named *row* (`grid-row: main`) was ignored, an end `span n`
  (`grid-column: 2 / span 3`) was dropped, a fixed row track grew to fit its
  items, and items were placed in document order instead of the spec's phases
  (definite row+column, row-locked, column-locked, auto). MDN's homepage put a
  full-bleed banner in the 16px gutter and stacked its footer, leaving the page
  324px shorter than Chromium. A single name now spans the matching
  `-start`/`-end` area like Chromium, a name that matches no line resolves to
  the last line (Chromium resolves one *past* it and opens an implicit track;
  only typos hit that, and nothing here relies on it), fixed tracks keep their
  size and let items overflow, column-locked items share one forward-only
  placement cursor, and a flexible row in an indefinite-height grid takes the
  same flex fraction as its siblings — `1fr 2fr` over 30px and 10px of content
  is 30px and 60px, per CSS Grid 12.7.1, not 30px and 10px. On a fixture of
  those rules every element matches Chromium to 0.1px, and the rules are pinned
  by `grid/grid-named-lines-rows`, `grid/grid-line-name-spans-area`,
  `grid/grid-fixed-row-keeps-height` and `grid/grid-fr-row-from-content` in
  `scripts/layout_conformance.mjs`.
- **Subgrid.** `grid-template-columns: subgrid` and `grid-template-rows:
  subgrid` share the parent grid's resolved tracks, gaps and line names for
  that axis, may span several parent tracks, and keep their own template on
  the other axis. Items lay out in the shared tracks (including spans across
  subgrid lines and normal self alignment); subgrid rows contribute to the
  parent's auto row sizing, and `subgrid [line]` names merge with inherited
  names. `subgrid` on masonry, `repeat()` in subgrid line-name lists, and
  subgrid intrinsic contributions to parent auto *column* sizing are deferred.

- **Anchor positioning.** `anchor-name` and `position-anchor` bind a
  positioned box to an anchor's border box, `anchor()` resolves
  `top`/`right`/`bottom`/`left`/`inset` and margin offsets (with length
  fallbacks when the anchor is missing), `anchor-size()` resolves width,
  height and min/max sizes, and `position-area` covers the nine 3x3 regions
  around the anchor (margins are included in the margin box placed in the
  area). `position-try-fallbacks` and the `position-try` shorthand try
  `@position-try --name` rules or flip keywords (`flip-inline`, `flip-block`,
  `flip-start`, `flip-end`) when the preferred placement overflows its
  containing block or the viewport; the fallback with the first fit wins and
  the preferred placement is kept if none fits. Two-pass layout collects
  anchor rects so anchored boxes paint and measure at their resolved
  positions, relayout on anchor changes, and update on page scroll (including
  fixed boxes). Deferred: `span-*`/`self-*` position-area forms,
  `position-try-order`, `position-visibility`, `anchor-scope`, and anchors
  whose position changes only inside an inner scroll container.

`scripts/compare_tree.mjs <url>` is the harness behind this: it walks the DOM in
Playwright Chromium and in Veyra, samples every element's client rect, and
prints the largest deltas with element paths (SVG children reported apart,
because they are rasterised with their root here). Run it with
`LD_LIBRARY_PATH=artifacts/sysroot/usr/lib/x86_64-linux-gnu
FONTCONFIG_FILE=artifacts/fonts.conf`.

## Geometry of generated and SVG boxes

`getBoundingClientRect()` is what a page's own scripts measure the world with,
so the boxes it reports are part of compatibility, not just an implementation
detail.

- **Elements inside an `<svg>` have real rects.** The SVG is laid out and drawn
  as one replaced image, so its children had no layout box and all measured
  `0x0`. The geometry now comes from the same walk the rasteriser makes
  (`veyra_paint::svg::element_boxes`): each element's fill geometry is mapped
  through its own `transform`, `<use>` resolves its target, and containers
  report the union of their contents, in document order, in the root's pixels.
  An element with an empty bounding box — `<title>`, an empty `<g>` — reports
  `0,0,0,0` at the origin, which is what Chromium does for an empty SVG box.
  `<text>`/`<tspan>` still measure empty: SVG text has no font metrics in the
  rasteriser yet, and MDN's decorative `<textPath>` ring is the largest group
  left in the harness.
- **Generated boxes belong to their host.** A `::before`/`::after` box carries
  the host's node id but no DOM node; its geometry is now unioned into the
  host's rect (an `<a>` whose only content is a `::before` icon measures 24x24,
  not 0x0). A generated box that is out of flow is excluded, like any
  out-of-flow child.
- **A lone `top` moves an absolutely positioned box.** `position: absolute;
  top: -320px` with an auto height was placed at the containing block's top,
  which is how a skip-link menu measured 320px too low. Bottom-only boxes are
  still positioned after their height is known.
- **The initial containing block is the client area.** With
  `scrollbar-gutter: stable` on `html` Chromium's fixed and absolutely
  positioned boxes size against the viewport minus the 15px classic scrollbar;
  they used the full viewport and came out 15px too wide.
- **`getComputedStyle` answers the properties scripts read.** `top`, `right`,
  `bottom`, `left`, `flex` (`0 1 auto` style serialization), `flexWrap`,
  `flexDirection`, `gridColumn` and `gridRow` were missing entirely (the read
  returned `undefined`); they now serialize the way Chromium does.

`scripts/compare_tree.mjs --svg` prints the SVG-child deltas separately, so a
page-layout regression does not hide behind the rasterised art.

Measured on the same pages, 1280x800: developer.mozilla.org 236 of 667 elements
off by 1px or more (was 241, 353 at the start of the previous pass) plus 129
SVG-child boxes (was 134); github.com 1603 of 2101 (unchanged — its remaining
deltas are a hydrated React tree, not layout rules). The conformance suite is
96/96 cases.

## Hydration, replaced sizing and implicit columns

- **A script is not killed for taking a long time.** Every event-loop turn had a
  30-second wall-clock cap, and GitHub's landing-page bundle needs about 190
  seconds for its first turn in this interpreter. React threw `RangeError:
  script exceeded its time limit` and then `Minified React error #327`, leaving
  the page half-hydrated: the marquee track was never built, the banner never
  got its second line, and the document was 87px shorter than Chromium's. A
  browser never interrupts a running script; the cap exists only so a runaway
  loop cannot wedge the process, so it now defaults to 300s
  (`VEYRA_JS_TIME_LIMIT_MS` overrides it). The interpreter's step budget, which
  is per turn as well, is what stops a spinning loop quickly.
- **`width: auto` overrides the `width` attribute, and the ratio fills in.** An
  `<img width=512 height=323>` uses its attributes as the used size (512x323,
  and `max-height: 128px` leaves 512x128 — the ratio is *not* re-applied to a
  definite width). With `width: auto; height: auto`, the attributes only supply
  the ratio, so the same image clamped by `max-height: 128px` is 202.9x128.
  `ComputedStyle::size_declared` records which of the two was declared; MDN's
  contributor logo was 512x128 instead of 202.9x128, which made its spotlight
  column 285px wide instead of 533.1 and pushed the whole footer down.
- **Implicit grid columns are `auto`, and column flow opens them.** A
  `grid-auto-flow: column` grid with no `grid-template-columns` creates one
  implicit column per item, each sized from its item's max-content; they were
  `1fr`, which divided the container between them. A row-locked item
  (`grid-row: 1 / span 2`, no column) was also clamped to the explicit column
  count, so GitHub's sixteen marquee cards all sat at x=0 stacked on each
  other. They now run 0, 314, 620, 844, 1106, ... in one row, as in Chromium.
- **A generated icon is a box, and so is `<br>`.** `content: ""` with a
  definite width and height (`display: block; width: 24px; height: 24px`) is
  how an icon link is drawn; with no text token the host had no line box at
  all and measured 0x0. It now contributes its own box, which sizes both the
  line and the host, and it does not sit on the baseline, so a 24px icon on a
  24px line stays 24px tall instead of 30.2. A `<br>` is Chromium's caret
  rectangle: zero wide, as tall as the font rather than the line box, and
  centred in the line by half-leading (`0x19` at y=10 on a 40px line).
- **SVG definition containers have no boxes.** `<defs>`, `<clipPath>`,
  `<mask>`, `<pattern>`, `<marker>`, `<symbol>` and gradients are definitions,
  not content: Chromium reports an empty rect for every element inside one.
  Measuring their shapes gave a `<path>` in `<defs>` a 623x623 rect. They still
  take slots in the pre-order so the DOM mapping stays aligned, and `<use>`
  still measures its target.
- **SVG text has real boxes.** `<text>`, `<tspan>` and `<textPath>` are
  measured with the page's own fonts: a run's box starts at its anchor, is as
  wide as its advance and as tall as ascent+descent above/below the baseline,
  `textLength` distributes extra space between glyphs, `text-anchor` shifts the
  run, and text on a path follows (and turns with) the path. Presented through
  `getBoundingClientRect`, the boxes that were `0x0` now match Chromium's
  sizes; positions of runs on MDN's decorative rings still drift because our
  glyph advances around the ring differ by about 10%.
- **`scripts/compare_tree.mjs --first=N`** lists the shallowest deltas in
  document order. A single box that is too tall pushes hundreds of descendants
  down, and the largest deltas are always that box's children; the first
  differing element is the one whose own height is wrong.

Measured with the harness after this pass, 1280x800: developer.mozilla.org 236
of 667 elements off by 1px or more (241 at the start of the pass, 353 two passes
ago) plus 124 SVG-child boxes (134). Its five icon-only footer links now
measure 24x24 at exactly Chromium's x, and the spotlight column is 533.1 wide.
What is left is mostly inherited: `mdn-placement-bottom` is a shadow-DOM host
whose 90px box comes from light-DOM content we do not render, which accounts
for 274px of the footer's height difference and most of the 224 y-deltas.
github.com: 1462 of 1901 matched elements (from 1603 of 1965 — its DOM differs
between runs, so the count is not a fixed target) plus 267 SVG-child boxes, and
the document is 8458px tall against 8545.3. React now hydrates to completion.
The conformance suite is 101/101 cases; `cargo test --release --workspace`
passes.

Still 0x0: an empty inline element that sits on a line with other content
(Chromium gives it a zero-width box as tall as the font), and any box that only
shadow DOM would create (`fullstory-capture`, `active-global-banners`).


## r153 incremental flush cuts (2026-12-21)

Two exact incremental paths reduce geometry flushes; both are restricted to
fixed-height block containers and fall back to full layout outside the proven
subset:
- Vertical-only padding change on a fixed border-box block patches padding,
  content box and child positions in place. In the deterministic geometry
  fixture this removes all 14 padding full flushes (full flushes 15 -> 1; the
  initial layout remains).
- Width-only change on a small fixed-height block (<= 32 layout boxes, no auto
  margins, unchanged min/max/border/box-sizing) relays out only that block.
  The fixture's 3-box `#stage` width change no longer rebuilds `<body>` (~407
  boxes).
The block child patch now uses a shallow candidate clone and DOM parent climbs
for text/image ownership instead of per-child subtree HashSets.

**Proven:** deterministic geometry fixture 9+9 checksum `-1171028155` identical,
full flushes 15 -> 1, boxes laid 17,292 -> 754, flush ms 165.792 -> 115.276
(spreads 8.929/8.853), read ms 171.654 -> 120.746 (spreads 9.558/9.504),
flush calls equal 202/202. Tests prove horizontal padding, content-box vertical
padding, large-subtree width changes, combined width+padding and changed
children still take the full pass/rebuild exact boxes. Composite gates: cargo
test workspace x2 (930 passed, 0 failed), conformance 155/155, testsite
164/164 both engines, testsite perf box diffs 0 (`errors=1` boom fixture only),
paint x3 diff 0, scroll_repaint 9/9, offline 9 runs watch/flex boxes stable
(27,611 / 24,039) and diff 0, live 6+6 12/12 valid.

**Unproven / left:** live wall did not separate (base median 53.19 s vs branch
64.21 s, spreads 24.40/24.13 s; no metric separated by larger spread), so no
live speed claim and no v0.2.0-alpha.5 cut. The per-flush mirror clone of ~400
children on child-set changes/padding and prefix traversal remain; an in-place
buffer-reuse attempt changed cached transform boxes and was not merged.
Approximation boundary: the fast paths only cover the block shapes listed above;
other shapes use full layout. Live and deterministic gains are not claimed
outside the measured fixtures.


## r154 flush-count cuts and wider block shapes (2026-12-21)

- **Quick cached reads for childList edits in fixed-size clipping block
  containers.** Pending element childList edits under a fixed-size block with
  clipped `overflow-y` and simple fixed-height block children are answered for
  that container's box/scroll metrics and for cached sibling rects without a
  layout. Any style/attribute layout change, auto-height container, pending
  transform epoch, text edit, descendant read or other shape still flushes.
  Pending transforms settle once per geometry epoch exactly as a real flush.
- **Horizontal padding-only fast path** for fixed border-box blocks; content-box
  and mixed horizontal+vertical padding still take the full pass.
- **Auto-height small width fast path**: accepted only when the measured height
  stays equal; a width change that wraps text and changes height takes the full
  pass (tested).
- **Transform cache test added** pinning cached transformed child boxes across
  padding/childList changes. Block patch still declines transformed children;
  in-place mirror-buffer reuse / shared-prefix / copy-on-write children were not
  merged (earlier reuse changed cached transform boxes; no neutral code kept).

**Proven:** deterministic 9+9 checksum `-1171028155` identical. Flush calls
202 -> 136 (spread 0), boxes 754 -> 655, flush ms 112.515 (spread 4.198) ->
60.044 (spread 2.525), read ms 117.780 (spread 4.452) -> 87.217 (spread 3.895),
layout-only ms 90.541 -> 55.464; full flushes 1 -> 1. The 66 removed flushes are
quick-path childList reads; the 33 real row-height changes, padding/style
flushes and transform epochs still flush. `flush_layout_full` remains 1
(initial layout).

**Unproven / left:** per-flush mirror clone/prefix traversal for ~400 children
on child-set changes/padding and prefix text grouping remains; transform-bearing
children still take the whole candidate path. Live 6+6 result is recorded in
`docs/HANDOFF.md` and `artifacts/youtube/r154/live-summary.txt`; no live claim
unless wall separates by larger spread; no v0.2.0-alpha.5 on that basis.


## r155: shared child/text mirror storage

- **Shared immutable prefix / copy-on-write children and text runs.**
  `LayoutBox.children` stores `ChildBox(Rc<LayoutBox>)` and `LayoutTree.texts` /
  `Engine.texts` store `Rc<TextFragment>`. A reused child in the block patch is
  shared by `Rc` clone; mutating a still-shared box/text goes through
  `Rc::make_mut` and is counted; `copy_paint_bounds` skips identical `Rc`
  subtrees. Deferred child/text shifts are applied after the old candidate
  drops, so reused entries translate in place with no copy. Zero shifts are
  skipped. Geometry equality uses `finish_root_geometry_eq` when shifts are
  deferred, keeping cached transformed sibling boxes exact.
- **Mirror copy counter** in fixture JSON: `mirror_copies` and
  `mirror_text_copies`. Deterministic 9+9: base 41,500 / 83,016 -> branch
  **0 / 0**; checksum `-1171028155` identical; flush calls 136 equal, boxes 655
  equal; flush ms 64.942 (spread 7.721) -> 52.538 (4.052), read ms 97.669
  (11.962) -> 82.382 (7.091), layout-only 59.894 -> 47.694; all separated by
  more than the larger spread.
- **Auto-height ancestor shrink fallback.** A row removal that shrinks an
  auto-height block below the `min-height:100vh` viewport clamp (outer
  800->780, body stays 800, below moves 60->40) used to leave stale bodyH 780
  incrementally. The incremental path now refuses patches where an auto-height
  ancestor shrink crosses the viewport clamp and falls back to full layout;
  pinned by `r155_auto_height_ancestor_shrink_matches_full_layout`. Other
  transform/flex shrink paths remain incremental and exact.
- **Gates:** workspace tests 936 passed x2, conformance 155/155, testsite
  164/164 both engines, testsite perf diffs 0 (`errors=1` boom only), paint x3
  clean, scroll_repaint 9/9, offline 9 runs boxes identical. Live 10+10:
  Live 10+10 (20/20 valid, alternating base/branch; per-pair deltas in
  `live-summary.txt`): wall median base 58,120 ms (spread 30,590) vs branch
  50,800 ms (spread 23,030), delta -7,320 ms; pair delta median -3,693 ms, range
  -21,300..+12,360 ms (p1 -2,916, p2 +8,501, p3 -21,300, p4 -4,469, p5 +12,360,
  p6 -15,350, p7 -13,480, p8 -963, p9 -6,329, p10 +7,582). Delta is NOT larger
  than the larger spread (30,590), so there is **no live wall claim**. Other
  medians (spreads): layout 15,000 (5,582) vs 15,260 (5,836); flush layout 17,820
  (15,680) vs 10,160 (13,730); script 3,375 (205) vs 3,435 (548); frame max 2,706
  (6,278) vs 2,442 (1,855); paint 666.5 (181) vs 680 (153); flush_layout_calls
  148.5 (33) vs 138 (29); boxes_laid 19,260 (3,795) vs 19,370 (2,280); full
  flushes 5 (1) vs 6 (1). None separates by the larger spread. **No v0.2.0-alpha.5
  cut; no live claim.**

## r156 geometry and paint after synchronous reads

The block patch still checks a child with a different computed style when
a dirty parent covers its own dirty root. Repeating the same inline declaration
preserves pending subtree work. The geometry mirror no longer advances the
painted text signatures, so the next repaint can detect text changes even
after multiple geometry reads.

The [r156 report](artifacts/youtube/r156/README.md) records all 5,400 matching
geometry values and the 9+9 timing gate. Median flush time fell from 66.582
to 46.975 ms and read time from 104.720 to 76.083 ms. Both changes exceeded
the larger range of the two samples. Workspace tests passed twice (940 passed,
one ignored), conformance matched 155/155, testsite passed 164/164 in both
engines, and paint, scroll and offline checks passed.

Live watch wall time remained within the measured variability over 10+10.
The release threshold was not met.
