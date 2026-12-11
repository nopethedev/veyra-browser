# Veyra `0.1.0-alpha.3`

This is an alpha of an independent browser engine. Expect rough edges.

The release tag is `v0.1.0-alpha-` followed by the short hash of the release
commit (`git describe --tags` names it). The version string inside the build is
`0.1.0-alpha.3`; `veyra version` prints it.

Gates on the shipped tree: workspace suite **661 passed, 0 failed, 1 ignored**,
extension suite **27 passed**, layout conformance **135/135**, testsite
**161/161**.

## What is real

- **A Chrome-style menu and a settings page.** The three-dot menu has New tab,
  Find, Print, Save page as, Save page with assets, View source, Downloads,
  History, Extensions, Settings and Help → About. `veyra://settings` has real
  controls: theme, text size, page zoom, search engine, scripts, find, PDF later,
  user scripts, extensions and about.
- **Page zoom that reflows.** Zoom changes the CSS viewport and the pixel
  density, so text and boxes are laid out again at the new size instead of
  stretched from a bitmap. 50 % to 500 %, per site, stored in `settings.tsv`.
- **Find in page.** `Ctrl+F` opens a find bar with counts and next/previous. A
  query can span inline markup (`hel<b>lo</b>` matches `hello`) and spaces
  between words match a gap in the layout.
- **A downloads manager.** `veyra://downloads` (Ctrl+J) lists every save and
  print, with Open and Reveal. The list lives in `downloads.tsv` and survives a
  restart.
- **Offline save with assets.** "Save page with assets" copies same-origin
  images, stylesheets, scripts, fonts, `<srcset>` candidates, inline `style`
  URLs and `<iframe src>`, and rewrites the links so the saved page opens from
  disk. `@import` chains are followed up to 8 stylesheets deep. Cross-origin
  links are counted and left alone.
- **Gaussian shadows.** `box-shadow` blur is a real separable Gaussian pass, and
  the whole shadow area is damaged on repaint.
- **Extensions.**
  - Unpacked packages: Manifest V2 and V3, with `name`, `version`,
    `description`, `icons`, `content_scripts` (`matches`, `js`, `css`,
    `run_at`), `background` / `background.service_worker`,
    `web_accessible_resources`, `permissions` and `action` / `browser_action`.
  - CRX3 install: the header is parsed, the RSA/SHA-256 signature is verified
    against the publisher key in the header, and the ID is re-derived from that
    key. A tampered package is rejected before anything is written. **CRX2 is
    refused** with a plain reason. The package is unpacked under the profile and
    its version is shown.
  - Content scripts inject in an isolated world at their `run_at` point, and
    their CSS is applied.
  - `web_accessible_resources` are served to pages; every other file in the
    package folder is not reachable from a page.
  - The Extensions pane in `veyra://settings` lists name, version, source
    (unpacked or CRX), a working enable toggle that survives a restart, a
    detail view, and Load folder / Install .crx actions that print the loader's
    reason on failure.

## Not done yet

- **No second window.** The shell has one window and one run loop, so `Ctrl+N`
  writes a sentence to the status line. A window manager comes later.
- **Print is paginated PNG sheets, not PDF.** `Ctrl+P` writes image pages. The
  PDF path is not started.
- **The Manifest V3 background is an emulation.** It runs as a cooperative
  event loop pumped by the frame loop, not as a real Worker. It is suspended
  after 30 s idle. There is no worker lifecycle, no separate process and no
  `importScripts` from the worker global.
- **`document_start` timing is approximate.** Such a script runs after the
  document is parsed and before `DOMContentLoaded`, not before the first page
  script byte.
- **`all_frames` and `use_dynamic_url` do nothing.** `all_frames` is stored but
  there is only the main frame; `use_dynamic_url` is parsed and ignored.
- **`@import` stops at depth 8.** A deeper chain keeps its absolute URL instead
  of a local file.
- **Find uses an ASCII-only fold.** Accented letters match only themselves.
- **No live display in this environment.** The menu, keys and settings were
  proved by unit tests and headless frames, not by a person clicking a running
  window. The proof frames are under `perf/`.

## Artifacts in this release

This build machine has no Windows toolchain and no JDK/Android SDK/NDK, so the
`.exe` and `.apk` could not be produced here. The repository's own CI builds
them from the same commit: `.github/workflows/build-alpha.yml` (Linux, Windows,
macOS; Windows ships as `veyra-windows-x86_64-alpha.zip` around `veyra.exe`) and
`.github/workflows/build-windows.yml` (a bare `veyra.exe` artifact). The Android
APK is built by `scripts/android-apk.sh` on a machine with JDK 17, Android SDK
34 and NDK r27c, which this VM does not have.
