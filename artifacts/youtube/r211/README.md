# r211 memory: StyleExtras refactor not started in code; tree kept clean

Branch `r177-cut` at `a62f92eb` (code `8936754d`). No code landed; tree and
`size_of::<ComputedStyle>()` = 3064 bytes unchanged. Layout r204 stays parked.

## Reconnaissance for the staged refactor
- 42 rare collection fields selected (grid tracks/lines/areas, anchor data,
  mask image/size/position/repeat, background layers/repeats/origins/sizes/
  positions, animation vectors, transition vectors, timeline vectors,
  box_shadows).
- Across `crates/**/*.rs` those fields have roughly 520 references, mostly
  reads in veyra-css (cascade/parser), veyra-engine, veyra-layout, veyra-paint.
- Only 12 `ComputedStyle { ... }` construction sites exist, including
  `ComputedStyle::initial`, `inherit_base`, and cascade keyframe style.
- Plan for stage 1: add `Rc<StyleExtras>` with a shared static empty default
  and `Deref<Target = StyleExtras>` on `ComputedStyle` so reads keep working;
  replace all struct-literal fields with `extras: Rc::clone(&EMPTY)`; convert
  write sites (`style.field = ...`) to `Rc::make_mut(&mut style.extras).field`.
  Then compile, fix errors, and run checksum + workspace tests. Stage 2:
  intern identical extras across styles. Stage 3: conformance/testsite + RAM.

Not started this turn because the write-site and constructor conversions could
not be completed and verified in the remaining budget; no partial or broken
edit was committed.
