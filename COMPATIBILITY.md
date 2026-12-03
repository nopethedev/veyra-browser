# Compatibility status

A running record of what Veyra renders correctly, what it does not, and how each
claim was measured. Update it with every compatibility change, so the next pass
starts from facts instead of guesses.

## How to verify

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

JavaScript and CSS APIs:

- `CSS.supports()` answers from the same evaluator as `@supports`, so the two
  cannot disagree; `subgrid`, `color-mix()`, `oklch()`, anchors, view/scroll
  timelines, `font-variation-settings` and `&` nesting report unsupported.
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
- **`getAnimations()`** on an element and on `document` returns `[]`: Veyra runs
  no CSS animations or transitions yet, so there is never a running animation.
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

## Remaining

Ordered by how much they cost on real pages.

1. **Web-font advance widths at small sizes.** A variable font (`Mona Sans`,
   `@fontsource` wght axis) measured in both engines after the `file:` fix
   below: 16px/400 Chromium 544.0 → Veyra 535.9, 16px/700 554.0 → 561.9,
   32px/400 656.0 → 657.1. At 32px the two agree to 0.2%; at 16px they differ
   by ~1.5% because Chromium's FreeType path rounds hinted advances to whole
   pixels while Veyra keeps the font's fractional advances. Long lines can
   therefore wrap one word earlier or later. Most of what the ledger blamed on
   shaping was really the `file:` fallback: local pages fell back to DejaVu
   Sans and measured 6–17% wide.
2. **JavaScript module top-level `await`.** `await import('./chunk.js')` inside
   a module with top-level await aborts that module (`__Suspend: await`), so a
   framework entry module that lazily loads a chunk stops there. `import()`
   followed by `.then()` works.
3. **Missing globals.** There is no `WebSocket` global, so pages that feature-
   detect it take a fallback path (or none).
4. **Grid intrinsic sizing** still ignores `auto-fill`/`auto-fit` minimums (one
   repetition is assumed) and a `fr` track's automatic minimum when a grid is
   sized by its content.
5. **Collapsed table borders** are counted per cell (a 2px border adds 2px on
   every edge), so `border-collapse: collapse` tables come out a few pixels
   wide.
6. **`compare_sites.mjs`** prints deltas but asserts nothing, so a rendering
   regression does not fail a run.
7. **CI packaging** (fixed this pass): the alpha workflow staged the fresh
   binary inside the repository's committed `dist/` and archived the directory,
   so every archive shipped the stale Windows binaries. It now stages outside
   the checkout, smoke-tests each freshly built binary (`veyra version`), checks
   that `Cargo.lock` was committed, and updates an existing tag release instead
   of failing with `already_exists`.
