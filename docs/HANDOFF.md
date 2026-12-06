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

## Android

Veyra has a minimal, intentionally chrome-less Android app: one NativeActivity,
the real engine, a software RGBA surface, touch/scroll, text-field focus, and
Back for history. It is not the desktop shell ported to Android; `veyra-shell`
stays desktop-only (see the table below). The system soft keyboard is blocked by
the NativeActivity backend; the exact failure and the smallest unblockers are
recorded under "What is actually verified".

### Android target setup (reproducible)

Pinned versions: **NDK r27c**, API **24**, JDK **17**, Android SDK
**build-tools 34.0.0 / platform 34**, `cargo-apk 0.10.0`. The NDK archive URL
is immutable:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
curl -fL https://dl.google.com/android/repository/android-ndk-r27c-linux.zip -o /tmp/android-ndk-r27c-linux.zip
unzip -q /tmp/android-ndk-r27c-linux.zip -d /tmp
rm /tmp/android-ndk-r27c-linux.zip
export ANDROID_NDK_HOME=/tmp/android-ndk-r27c
source scripts/android-env.sh
```

`scripts/android-env.sh` checks for the pinned NDK and downloads/extracts it if
missing; `.cargo/config.toml` supplies the two target linkers and `CC`/`AR`.

JDK 17 and the Android command-line tools can be installed under `/tmp` (no root
needed):

```sh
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

cargo install cargo-apk --version 0.10.0 --locked
```

### Stage 1 cross-compile table

Measured with the pinned NDK, `cargo check -p <crate> --lib --target
aarch64-linux-android` (the root binary with `--bins`):

| Crate | Result | Exact blocker / note | Native dependency? |
| --- | --- | --- | --- |
| `veyra-common` | builds | — | Rust-only |
| `veyra-net` | builds | ring's C/asm is built by NDK clang; rustls roots are embedded | Native (ring), but cross-compiles |
| `veyra-dom` | builds | — | Rust-only |
| `veyra-html` | builds | — | Rust-only |
| `veyra-css` | builds | — | Rust-only |
| `veyra-layout` | builds | — | Rust-only |
| `veyra-paint` | builds | uses the repo's pure-Rust font raster path, not fontconfig/FreeType | Rust-only |
| `veyra-js` | builds | — | Rust-only |
| `veyra-engine` | builds | — | Rust + the above |
| `veyra-gpu` | builds | wgpu 31 compiles; the Vulkan loader is loaded at runtime, so this is not a device test | Native (wgpu/Vulkan), but cross-compiles |
| `veyra-shell` | **does not build** | `error[E0432]: unresolved import rustix::shm` at `wayland-cursor-0.31.14/src/lib.rs:62:5` — rustix gates `shm` out for Android | Native (minifb/winit + X11/Wayland + arboard) |
| root `veyra` binary | **does not build** | same `wayland-cursor` / `rustix::shm` error through `veyra-shell` | Native, via `veyra-shell` |
| `android` / `veyra-android` | builds (arm64 + x86_64) | new cdylib; depends on `veyra-engine`/`veyra-paint`, not `veyra-shell` | Android glue only |

`veyra-shell` is not stubbed or silently skipped: it is a desktop-only crate and
is excluded from the Android dependency graph. The Android app uses the existing
software raster/Canvas path directly, which is why no new rendering library was
added. Android-only dependencies are `android-activity` 0.6.1 (NativeActivity
lifecycle, input, IME), `android_logger`, and `log`; `ndk`/`ndk-sys` arrive
transitively with `android-activity` and are used for the window surface.

### Build and install the APK

From the repository root:

```sh
export ANDROID_NDK_HOME=/tmp/android-ndk-r27c
export JAVA_HOME=/tmp/jdk17
export ANDROID_HOME=/tmp/android-sdk
export ANDROID_SDK_ROOT=/tmp/android-sdk
./scripts/android-apk.sh
```

Output: `android/target/release/apk/veyra.apk`, a signed universal APK (~16 MB)
with `arm64-v8a` (phone) and `x86_64` (emulator) libraries. The script creates a
local self-signed key at `android/veyra-release.keystore` on first use and never
commits it; it is for sideloading, not Play Store distribution.

Manifest: package `org.veyra.browser`, activity
`android.app.NativeActivity`, `minSdkVersion 24` (Android 7.0), `targetSdkVersion
34` (Android 14), INTERNET permission. Launcher label **Veyra**.

Sideload over USB:

```sh
adb install -r android/target/release/apk/veyra.apk
adb shell am start -n org.veyra.browser/android.app.NativeActivity
```

Or copy `veyra.apk` to the phone and open it, allowing install from that file
manager. The first page is `https://example.com/`; tap a link to navigate, drag
to scroll, and Back to return through history. Tapping a text field focuses it,
but the system soft keyboard does **not** attach (see below).

### What is actually verified

The APK was installed and launched on a headless **Android 34 x86_64 emulator**
(API 34, AOSP image). It rendered `https://example.com/`, navigated by tapping
the IANA link, returned via Back, loaded IANA's Root Zone and Top-Level Domains
pages, and a vertical drag visibly scrolled the long TLD table. The engine's
background navigation kept the app alive while that multi-thousand-row page was
built. The APK has **not** been tested on a physical ARM phone. The emulator has
no ARM translation, which is why the APK carries an x86_64 library as well as
arm64.

**The soft keyboard is blocked by the NativeActivity backend.** Tapping the TLD
page's search box does focus the page input, but Android logs
`ImeTracker: ... onRequestHide ... HIDE_SAME_WINDOW_FOCUSED_WITHOUT_EDITOR` and
`mInputShown=false`: NativeActivity exposes no `InputConnection`/editor, so the
system IME refuses to stay up. Physical keyboards still work through key events,
and key events from a soft keyboard are mapped through `KeyCharacterMap`, but a
normal on-screen keyboard cannot be used. This is a platform limitation, not a
missing tap handler.

Known limits of this first shell: no URL bar, tabs, settings, zoom, fling,
persistence or loading indicator; tapping into a text field gives focus and a
caret but no usable system IME. The smallest unblocker for text entry is to move
the activity to `GameActivity` (AndroidX + Gradle) or add a Java `EditText` /
custom `InputConnection` bridge; NativeActivity alone cannot provide it. The next
smallest step to a browser a person recognizes remains an address bar plus a
visible loading/title state, then favicon and tab UI.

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
