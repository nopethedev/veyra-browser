# Text rendering and metric parity

Measured against Chromium on the testsite at the end of the font/alignment chunk:

- The page text resolves to the same faces in both engines: `DejaVu Sans`,
  `DejaVuSans-Bold`, `DejaVuSansMono` and `DejaVuSerif`. There is no
  Arial/Liberation-vs-DejaVu substitution.
- Body 15px/400 runs and headings match Chromium's widths exactly. The
  remaining width mismatch is the 14px/600 table-header group: Chromium
  measures 354px where Veyra measures 346px for a long header (about 1.3%
  narrower in aggregate).
- The cause is hinted advances. Chromium uses FreeType's hinted integer
  advances at this size; Veyra rasterises with fontdue and rounds each
  unhinted advance. `word-break` and table layout are no longer involved.
- Masking text in the screenshot harness leaves 1.26% (1024x768) and 1.30%
  (1440x900) of pixels different; the rest is glyph rasterisation, not box
  placement or cumulative width drift.

## Future lever: FreeType advance metrics

The deferred option is to measure text with FreeType's hinted advances (or a
FreeType-backed text stack) instead of fontdue's unhinted metrics.

Tradeoff: this would remove the 14px/600 header width gap and move glyph
placement closer to Chromium, but it adds a native library and build
dependency. An advance-only integration would still leave fontdue's glyph
rasterisation different, so it buys a partial improvement rather than pixel
parity. Full FreeType rasterisation would be closer but is a much larger
change to the text stack. For now we accept the rasterisation difference and
keep the build dependency out; revisit this only if exact screenshot parity
becomes a product requirement.
