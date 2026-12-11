# Changelog

## 0.2.0 — 2026-12-11

Compatibility, layout, text metric and speed work on top of `0.1.0-alpha.3`.
Release notes: `docs/RELEASE-0.2.0.md`.

### Layout and compatibility (0.2.0)

- An out-of-flow box with no `left`/`right` no longer counts its containing
  block's x twice. The static x is the real page coordinate.
- An absolutely positioned inline element is blockified (CSS Display 3 §2.7),
  so it no longer breaks into line fragments that widen the page.
- Scrollable overflow is measured on the transformed box, so a
  `translateX(-50%)` button that paints inside the viewport no longer makes the
  document scroll.
- The line breaker breaks between adjacent atomic inlines even when no
  whitespace separates them; Wikipedia's catlinks list wraps like Chromium's.
- Real-site breadth sweep, 36 pages: pages with no horizontal scroll
  **26/36 → 35/36**; pages that parse **34/36 → 36/36**.
- 31-site pixel sweep medians: 1024×768 **10.48 % → 8.16 %**,
  1440×900 **7.12 % → 5.99 %**.

### Text and metrics

- Text advances and quirks-mode layout match Chromium on the probes; used
  line-heights are quantised the way Blink does it (unitless factors floor to
  1/64 px, lengths and percentages round).
- `line-height: normal` resolves from rounded font metrics.
- Observers are re-delivered after layout, and absolute boxes in auto-height
  blocks are placed correctly.

### Speed

- Web fonts are fetched in parallel and only for the code points a page uses.
- `opacity:0` subtrees skip painting; the Rust Book scroll frame p95 fell from
  170 ms to 8 ms.
- Class-level style invalidation and `PartialEq` style compares (Dawn's style
  time 1.8 s → 0.13 s).
- Blurred `box-shadow` is a real separable Gaussian in a cached raster.
- The test page and style memo are rebuilt incrementally.

### Shell and features

- Chrome-style menu and `veyra://settings` page (theme, text size, zoom, search
  engine, scripts, user scripts, extensions).
- Page zoom relayouts and re-rasterises instead of scaling a bitmap.
- Find in page (matches across inline markup and word gaps), print to PDF on
  paper geometry, save page with assets for offline use, downloads manager,
  view source, about page.
- A real second window.
- Extensions: unpacked MV2/MV3 and CRX3 install with signature check, content
  scripts in an isolated world, `web_accessible_resources`.
- A folder picker, and the Android APK job in the alpha workflow.

### Gates on the shipped tree

- `cargo test --release --workspace`: **683 passed, 0 failed, 1 ignored**.
- Layout conformance: **135/135** cases match Chromium.
- Test page site: **161/161** in Veyra and **161/161** in Chromium.

## 0.1.0-alpha.3 — 2026-12-11

See `docs/RELEASE-0.1.0-alpha.3.md`.
