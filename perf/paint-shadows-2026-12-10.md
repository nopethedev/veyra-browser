# Blurred box shadows: real blur, cached raster, 2026-12-10 (chunk 4)

Before: `242436e`. After: this chunk. All numbers below were measured on this
box; none are estimates.

## What the cost was

`paint-heavy` is 900 cards with `box-shadow: 0 4px 12px rgba(0,0,0,.45)` and
`border-radius: 10px`. The "blur" was not a blur: it painted six translucent
rounded rects at growing sizes (`grow = blur * (1 - i/6) * 0.9`,
`alpha = color.a * 0.32`), and the outer shadow was split into four fills per
step to keep it out of the box. So one shadow was 24 rounded-rect fills, each
with a signed-distance square root per edge pixel.

`VEYRA_DEBUG_SHADOW=1` on the built binary, `perf_page --frames=48`:

### Before (legacy stack)

| pass | boxes | steps | pixels touched | time in shadow path |
|---|---:|---:|---:|---:|
| first full paint | 12 | 72 | 2,980,562 | 26.38 ms |
| scroll frame, min | 4 | 24 | 471,410 | 3.21 ms |
| scroll frame, median | 4 | 24 | 471,414 | 4.46 ms |
| scroll frame, max | 4 | 24 | 482,727 | 4.78 ms |

`cpu_scroll_ms` for those 48 frames was 452 ms, so shadows were about **half of
the scroll frame**, not the whole page: the rest is the card backgrounds
(gradients), text and image work.

### After (blurred raster, cached)

| pass | boxes | steps | pixels touched | time in shadow path |
|---|---:|---:|---:|---:|
| first full paint | 12 | 12 | 715,624 | 8.75 ms |
| scroll frame, cache hit | 4 | 4 | 233,688 | 0.58 ms |
| scroll frame, one new card | 4 | 4 | 233,688 | 1.43 – 1.50 ms |

A scroll frame reveals one new card, so most frames build one raster and hit the
rest (`raster_builds=1 raster_hits=3`); a frame that only moves already-built
cards is `raster_builds=0 raster_hits=4` at 0.58 ms. One frame in that run took
3.16 ms for the same work; the box is shared.

## What changed

1. **The blur is a real Gaussian.** The shape is rasterised into an alpha plane
   padded by 3 sigma, blurred by four box passes (horizontal and vertical per
   pass) and cut out under the border box. `sigma = blur / 2` per CSS. The pass
   radii are solved so the sum of the box variances equals `sigma^2`: four
   passes add `4 * ((2r+1)^2 - 1) / 12`, and the builder picks `r` and `r+1` per
   pass by an eight-case search for the closest total. For `sigma = 6` (this
   page's 12 px blur) that is radii `[5, 5, 6, 6]`, effective sigma 6.06.
2. **The raster is cached.** The key holds everything the pixels depend on: box
   size and sub-pixel phase, corner radius, sigma, the cut-out box and its
   radius — all in device pixels, quantized to 1/16 px, so the device scale is
   part of the key. The colour is applied at blit time, so it is not in the key.
   Nothing is invalidated by hand because nothing can go stale: a change to the
   box, sigma, radius, cut-out or scale is a different key. The cache is capped
   at 64 entries and cleared when full, so it cannot grow with the document.
   A scroll frame does not rebuild: the shadow's pixels do not depend on the
   scroll offset, only its blit position does. The raster stores its origin
   relative to `floor` of the shape, so one entry serves a box at any position.
3. **The blur is fast.** The cached build first cost ~3.5 ms per shadow, mostly
   per-pixel divisions and a strided column pass. `blur::box_passes` multiplies
   by the reciprocal window, reuses one scratch plane, and keeps one running
   sum per column so the vertical pass reads the plane in row order. The build
   dropped to ~1.1 ms with identical output.
4. **The ink reach grew to match.** A Gaussian reaches 3 sigma = 1.5 blur
   outside the shape. `paint_bounds`, `fixed_ink` and `ink_margin` used `blur`,
   which would clip the outermost, nearly-empty part of the falloff. They now
   use `blur * 1.5`. This only widens the cull, so no pixel moves.
5. **Small blurs use the exact kernel.** Below sigma 2 (`SMALL_SIGMA`) the blur
   is a true separable Gaussian kernel of at most thirteen taps, not box
   passes: three box passes match a Gaussian's variance but not its shape, and
   a 1 px blur at 1x is sigma 0.5, where the box version is a hard edge. The
   six-rect stack and its `VEYRA_NO_SHADOW_RASTER` switch are **deleted**; there
   is one shadow path.

## Quality

**Against a true Gaussian** (`the_blur_matches_a_true_gaussian`, 40x40 square,
sigma 4, reference is the 2D Gaussian CDF product evaluated at every pixel):
max channel delta **3/255**, mean **0.615/255**. Nothing at the raster edge is
non-zero, the shape centre is solid, and the cut-out removes the border box.

**Banding is gone.** `a_blurred_shadow_fades_in_small_steps_and_ends` walks a
column through the falloff: it is monotonic, no step is larger than 12/255, it
uses at least 20 of the 8-bit values, and it reaches the background before the
raster ends. The old six-rect stack produced six plateaus and then stopped.

## Pixels

Only `paint-heavy` changed. The other eight goldens are byte-identical:

| page | md5 |
|---|---|
| structural | `39497bc7fa487e0831b1162b9ac2fec0` |
| hover-focus plain | `584b26ea5df4e23a452fd5f6b4510706` |
| hover-focus hover | `a1f06239aaee98a292ad6e24f56fde2f` |
| hover-focus focus | `9f546d99b61ac2b12ec7f24905a990ef` |
| dom-large | `6f07ed40231cab39e9f676a992ade1fc` |
| text-heavy | `021834c5933d7fc6168df6bd9901eae8` |
| table-large | `3f7b1646870ac8fe5904f99e8595a366` |
| script-mutate | `45842b9d801032852c8c1d88f0e20805` |

paint-heavy:

| | md5 |
|---|---|
| before | `95d0da82fbb93489cfae10f1d31f7630` |
| after | `b493f3e6415a32a59309f6e26fd025bf` |

`node scripts/png_diff.mjs before.png after.png`:

```
1024x768: 89521 of 786432 pixels differ (11.38%), max channel delta 20/255, mean 1.583/255
```

The two images are in `perf/paint-shadows-2026-12-10/`:
[before](paint-shadows-2026-12-10/before.png) and
[after](paint-shadows-2026-12-10/after.png). The before image was shot from the
same binary with the old stack still in it (`VEYRA_NO_SHADOW_RASTER`, since
deleted), and its md5 equals the pinned golden, which is what makes the diff
trustworthy.

### hover-focus, after the stack was deleted

The follow-up chunk removed the stack entirely, so the `hover-focus` page moved
as well. Its shadow is `0 1px 2px rgba(0,0,0,.12)`.

| state | old md5 | new md5 | pixels changed | max delta | mean delta |
|---|---|---|---:|---:|---:|
| plain | `584b26ea5df4e23a452fd5f6b4510706` | `636e8102bab3ac411ba13918a54d1974` | 7,400 (0.94%) | 39/255 | 0.166/255 |
| `--hover 300,70` | `a1f06239aaee98a292ad6e24f56fde2f` | `43ed8988c2a843eb25a4c50b69712f65` | 7,400 (0.94%) | 39/255 | 0.166/255 |
| `--focus "#field"` | `9f546d99b61ac2b12ec7f24905a990ef` | `07aabfec0a544b6da855885c0324f4a5` | 7,400 (0.94%) | 39/255 | 0.166/255 |

The changed pixels have one bounding box for all three states: x 210, y 15,
604x213. That is the three cards' own rectangle, so only the shadow ring moved;
no glyph, border, link or input pixel moved. Images:
[plain before](paint-shadows-2026-12-10/hover-focus-plain-before.png) /
[plain after](paint-shadows-2026-12-10/hover-focus-plain-after.png),
[hover before](paint-shadows-2026-12-10/hover-focus-hover-before.png) /
[hover after](paint-shadows-2026-12-10/hover-focus-hover-after.png),
[focus before](paint-shadows-2026-12-10/hover-focus-focus-before.png) /
[focus after](paint-shadows-2026-12-10/hover-focus-focus-after.png).

The largest single change is 39/255 at (212, 78): 203 grey before, 242 after.
That is the band right under the card's edge, where the six stacked layers were
much darker than a correct Gaussian at sigma 1. The old shadow was too dark at
the box edge and stopped dead a few pixels out; the new one fades properly.

### Small shadows against a true Gaussian

`small_blurs_match_a_gaussian_at_1x_and_2x`, square shape, reference is the
shape's area coverage convolved with the exact Gaussian:

| blur | scale | sigma (device px) | passes | max delta | mean delta |
|---|---:|---:|---|---:|---:|
| 1 px | 1x | 0.5 | exact kernel | 22/255 | 1.903/255 |
| 2 px | 1x | 1.0 | exact kernel | 4/255 | 0.560/255 |
| 3 px | 1x | 1.5 | exact kernel | 2/255 | 0.400/255 |
| 1 px | 2x | 1.0 | exact kernel | 4/255 | 0.560/255 |
| 2 px | 2x | 2.0 | exact kernel | 2/255 | 0.307/255 |
| 3 px | 2x | 3.0 | box passes, radii 2.125 | 2/255 | 0.569/255 |

Scale only enters through `sigma = blur * scale / 2`, so 1 px at 2x is the same
job as 2 px at 1x and the numbers are identical. There is no per-device-pixel
threshold left to break.

**The one honest gap: a 1 px blur at 1x (sigma 0.5).** Max delta 22/255, mean
1.903/255. The cause is that the shape is rasterised as per-pixel area coverage,
which is itself a one-pixel box, so the result carries that extra blur on top of
the Gaussian (effective sigma 0.58 instead of 0.5). At that size one pixel of
softening is the whole feature: the shadow reads as a soft 3 px edge, not a
smudge. Rendered at 1x:
`box-shadow: 0 1px 2px rgba(0,0,0,.45)` gives the column under the box
`175, 220, 248, 255, 255…` (white is 255) — a visible falloff, not an invisible
or mushy band. A 1 px shadow cannot get sharper than its own anti-aliasing
without turning into a hard edge.

`scripts/png_diff.mjs` also prints the bounding box of the changed pixels now,
which is how the "only the shadow" claim above was checked.

## A/B

Same binary, same page, alternating runs: the old six-rect stack (then behind
`VEYRA_NO_SHADOW_RASTER`, now deleted) against the blurred raster. 3 sessions x
2 repeats each,
minimum of the session, with every session shown so the spread is visible.
`paint-heavy` at 1024x768, 48 scroll frames by 120 px.

| metric | before (min) | all before | after (min) | all after |
|---|---:|---|---:|---|
| `cpu_scroll_ms` | **423** | 479 / 423 / 564 | **203** | 286 / 259 / 203 |
| `cpu_cost_ms` (whole process) | **693** | 831 / 693 / 870 | **414** | 567 / 569 / 414 |
| `frame_p95_ms` | **11** | 12 / 11 / 19 | **5** | 10 / 9 / 5 |
| `cpu_load_ms` | 166 | 218 / 166 / 182 | 151 | 172 / 170 / 151 |
| `first_paint_ms` | 51 | 51 / 54 / 61 | 25 | 49 / 48 / 25 |

- **`cpu_scroll_ms`: 423 -> 203 ms, 52% less.** Every after session is below
every before session, so this is outside the drift.
- **`cpu_cost_ms`: 693 -> 414 ms, 40% less.** Same reading.
- **`frame_p95_ms`: 11 -> 5 ms.** The slowest frames were the ones that painted
  twelve shadows at once; with the cache they stop stacking up.
- **`cpu_load_ms` moved from 166 to 151 ms**, but the sessions overlap (218 /
  166 / 182 against 172 / 170 / 151), so I count it as inside the drift.
  `first_paint_ms` also moved at the minimum (51 -> 25) with overlapping
  sessions (51 / 54 / 61 against 49 / 48 / 25): not counted.

The instrumented shadow time agrees: 4.46 ms per scroll frame before, 0.58 ms on
a cache hit and 1.43-1.50 ms when one new card enters, after.

## Tests

- `shadows::tests::a_repeat_build_is_a_hit_and_every_input_invalidates_it` —
  the same shadow reuses one raster; a changed width, height, radius, sigma,
  sub-pixel phase, cut-out offset or cut-out radius each build again.
- The Gaussian test also moves the shape and checks that the same raster is
  reused at the new place and that its origin moves with it. That was a real
  bug until the origin became relative; `scroll_repaint` caught it as a stale
  pixel in a band repaint.
- `shadows::tests::the_blur_matches_a_true_gaussian` — the numbers above, plus
  empty raster edges, a solid centre and a correct cut-out.
- `painter::tests::a_scroll_only_repaint_reuses_the_shadow_raster` — the same
  page painted again builds nothing and hits three times; painting at a
  different scroll offset also builds nothing, and the image does move.
- `painter::tests::a_blurred_shadow_fades_in_small_steps_and_ends` — smooth,
  monotonic falloff that ends.
- `shadows::tests::small_blurs_match_a_gaussian_at_1x_and_2x` — the table above.

No test was deleted for the stack removal. The painter tests that covered it
(`renders_box_shadows_and_borders`, `a_blurred_shadow_fades_in_small_steps_and_ends`)
run on the one remaining path.
