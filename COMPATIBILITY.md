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
- **Tables** [5/5], **positioning** [7/7], **viewport units** [5/5],
  **media queries** [7/7] including `aspect-ratio`/`min-aspect-ratio`.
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

Real sites at 1280×800 (Chromium → Veyra, in CSS px):

| site | element | Chromium | Veyra | delta |
| --- | --- | --- | --- | --- |
| github.com | `body` | 8502.3 | 8526.2 | +23.9 |
| github.com | `main` | 7403.1 | 7421.4 | +18.3 |
| github.com | `footer` | 1031.2 | 1036.8 | +5.6 |
| github.com | `h1` | – | – | exact |

## Remaining

Ordered by how much they cost on real pages.

1. **Web-font advance widths.** For variable webfonts (`Mona Sans`), Veyra's
   HarfBuzz port applies kerning and variation deltas that Chromium does not
   apply to the same instance, so text runs come out up to ~3% wider and lines
   wrap earlier. Static fonts match. This is the main remaining source of
   height drift on Wikipedia and MDN, where long articles gain lines.
2. **JavaScript module top-level `await`.** `await import('./chunk.js')` inside
   a module with top-level await aborts that module (`__Suspend: await`), so a
   framework entry module that lazily loads a chunk stops there. `import()`
   followed by `.then()` works.
3. **Missing globals.** There is no `WebSocket` global and no
   `Element.prototype.getAnimations`.
4. **Element metrics.** `clientWidth`/`clientHeight` include borders and
   `scrollWidth`/`scrollHeight` are not overflow extents, so virtualised lists
   and sticky headers that measure the DOM get the wrong numbers.
5. **Positioned pseudo boxes in block containers** are excluded from the flow
   but not yet given an absolute layout pass outside flex containers, so a
   block's `::after` icon does not paint.
6. **`getComputedStyle(el, '::after')`** returns the element's own style, not
   the pseudo's, so page code that inspects generated content is misled.
7. **Grid intrinsic sizing** still ignores `fr`/`auto-fill` minimums and
   `grid-auto-flow: column` when a grid is sized by its content.
8. **Collapsed table borders** are counted per cell (a 2px border adds 2px on
   every edge), so `border-collapse: collapse` tables are a few pixels wide.
9. **`compare_sites.mjs`** prints deltas but asserts nothing, so a rendering
   regression does not fail a run.
