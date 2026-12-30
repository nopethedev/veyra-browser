# r214 memory: StyleExtras grid, anchor and mask groups

Moved grid collections (tracks/lines/areas/subgrid, grid_area), anchor data
(names, position_anchor/area, try fallbacks, inset/margin anchor funcs,
anchor-size funcs) and mask fields (image/size/position/repeat) into
Rc<StyleExtras>. Reads via Deref; writes via Rc::make_mut in style.rs and
the RTL flip path in layout.rs. ComputedStyle 2400 -> 1096 bytes (-1304).
Checksum 345824525 / 400 rows / 5400 reads. cargo test --workspace 941/0/1.
Offline bench 9 runs each fixture: paint diff 0, errors 0 on all runs.
Still 72 bytes over the 1024 target; next stage: move container_name, content,
transform_functions and font_family into shared extras.
Not run this round: conformance, testsite, r209 RAM table.
