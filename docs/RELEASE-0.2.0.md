# Veyra `0.2.0`

This is an independent browser engine under active development. Expect rough
edges.

The release tag is `v0.2.0`; the version string inside the build is `0.2.0` and
`veyra version` prints it.

Gates on the shipped tree: workspace suite **683 passed, 0 failed, 1 ignored**,
layout conformance **135/135** cases against Chromium, test page site
**161/161** in Veyra and **161/161** in Chromium.

## What changed since `0.1.0-alpha.3`

### Layout on real pages

The last two days were spent on pages that broke in the real world, ranked by
how many pages each cause hit, not by the worst single page.

- **`left: auto` absolute boxes.** Such a box took its static x as the
  containing block's x plus the parent content x, so every one of them sat one
  containing-block offset too far right. GOV.UK's hidden search label landed at
  x=1882 instead of 931. Five sites lost horizontal overflow when this was
  fixed.
- **Out-of-flow inline elements are blockified.** `position:absolute` on an
  inline element now makes it a block, as CSS Display 3 says. Debian's download
  link no longer breaks into line fragments that widened the page.
- **Scrollable overflow uses the transformed box.** Debian's button is
  `left:50%` plus `translateX(-50%)`: its layout rect ends at x=1106, its paint
  at x=937. Chromium measures what paints; now Veyra does too.
- **Adjacent atomic inlines wrap.** The line breaker needed a space token to
  allow a break, so two `inline-block`s with no whitespace could never wrap.
  Wikipedia's catlinks list is 16 such `<li>` and was one 4,323 px line;
  Chromium lays it 951×149, Veyra now 951×150.

Measured: 36-page breadth sweep took pages without horizontal scroll from
**26/36 to 35/36** and pages that parse from **34/36 to 36/36**. The 31-site
full-page pixel sweep median fell from **10.48 % to 8.16 %** at 1024×768 and
from **7.12 % to 5.99 %** at 1440×900. Raw data is in `artifacts/gap-sweep/`
and `artifacts/realpages-r18-1024`, `artifacts/realpages-r18-1440`.

### Text and speed

- Text advances and quirks-mode layout match Chromium on the probes; line
  heights quantise like Blink (43.2 px → 43.1875 px).
- Web fonts load in parallel and only for the code points the page uses.
- `opacity:0` subtrees skip painting (Rust Book scroll frame p95 170 → 8 ms).
- Class-level style invalidation (Dawn style time 1.8 s → 0.13 s).
- Blurred `box-shadow` is a real separable Gaussian; the six-rect stack is gone.
- Incremental testsite rebuilds and a style memo between passes.

### Shell

Chrome-style menu, settings page, zoom that reflows, find in page across inline
markup, print to PDF on paper geometry, offline save with assets, downloads
manager, view source, about, a real second window, a folder picker, and an
Android APK job in CI.

## Known gaps in this release

- **One page still scrolls horizontally** in the sweep: Wikipedia's navbox
  `th` is 1266 px wide inside a 968 px table. Chromium gives that cell 968 px.
  The cause is column/`colspan` distribution, not text.
- **Cloudflare bot walls** (`stackoverflow.com`, `voidhosting.vip`) serve a
  challenge whose script uses `BigInt(<string>)`; the page body is a challenge
  in Chromium too.
- **Shopify's challenge** page is served to Veyra for the Dawn demo store, so
  those two captures are excluded from the pixel numbers.
- **Slow pages** remain: usa.gov 88 s, YouTube 71 s, IANA 47 s, Grid by Example
  35 s, dominated by third-party scripts and interpreter step cost.
- **Glyph rasterisation** is fontdue coverage, not FreeType. A native font
  library needs explicit approval and is not in this release.
- **No Android APK in this release.** The repository has no
  `ANDROID_KEYSTORE_BASE64` secret, so the APK job stops at the keystore step
  with a plain error. The desktop binaries are unaffected.

## Artifacts in this release

Built by `.github/workflows/build-alpha.yml` from the tag:

- `veyra-linux-x86_64-alpha.tar.gz`
- `veyra-linux-arm64-alpha.tar.gz`
- `veyra-windows-x86_64-alpha.zip` (and a bare `veyra.exe` artifact)
- `veyra-macos-arm64-alpha.tar.gz`
- `veyra-macos-x86_64-alpha.tar.gz`
