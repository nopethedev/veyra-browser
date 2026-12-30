# r210 memory: ComputedStyle shrink analysis, no cut landed

Branch `r177-cut` at `5864f525` (code `8936754d`). Nothing pushed or merged;
`main` stays `15aca54`. Layout r204 stays parked pending the watch gate.

## Finding: under 1024 bytes needs a real side-table redesign, not a pack
`ComputedStyle` (`crates/veyra-css/src/style.rs:382`) has 159 fields.
42 of them are owned `String` or `Vec<_>` (each 24 bytes on x86_64):
font family, container name, grid tracks/lines/areas, anchor names,
background layers/sizes/positions, content, mask, animation and transition
vectors, timeline vectors, shadows, custom properties Rc, etc.

Those 42 headers alone are 42 * 24 = **1008 bytes**, before the other 117
fields (Lengths, enums, f32s, colours, flags) and alignment padding. So no
inline packing of enum fields or bools can reach <1024 bytes while any of
those 42 stay inline. `size_of::<ComputedStyle>()` remains 3064 bytes
(confirmed by r209 memprobe).

Doing this properly requires moving the rare groups (grid, anchor, mask,
animation, transition, timeline, background layers, shadows, plus
infrequently used scalars) into one `Rc<StyleExtras>` side table and updating
every read/write across veyra-css, veyra-engine, veyra-layout and veyra-paint,
then interning shared values. That is a multi-file refactor with high risk to
boxes and features; a partial move cannot satisfy <1024 bytes and would leave
the tree unverified. Not landed this round; no unverified code changes.

## RAM table unchanged from r209 (RSS MB, 5 runs each)
| case | min | median | spread |
|---|---:|---:|---:|
| blank new tab | 42 | 42 | 0 |
| one light page | 40 | 40 | 0 |
| ten light tabs | 137 | 137 | 0 |
| heavy watch_like | 77 | 77 | 1 |

No checks rerun because the tree is unchanged; r209 numbers and r204 gates
stand.

## Next candidate
Single mechanical change: move grid + anchor + mask + animation + transition +
timeline + background-layer/shadow Vec/String fields into one
`Rc<StyleExtras>` side table (default shared empty), keeping scalar fields and
custom properties inline. Expected inline size well under 1024 bytes because
the 42 String/Vec headers leave the inline struct. Then intern shared extras
across nodes/tabs. Verify with `cargo test --workspace`, conformance,
testsite, checksum, offline bench, and the r209 RAM table.
