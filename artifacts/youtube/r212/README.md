# r212 memory: StyleExtras stage 1 (box_shadows + background collections)

Moved box_shadows, background_layers/repeats/origins/sizes/positions into
Rc<StyleExtras> with shared StyleExtras::empty() default, Deref reads, and
Rc::make_mut writes in style.rs. ComputedStyle 3064 -> 2928 B (-136).
Checksum 345824525 / 400 rows / 5400 reads. cargo test --workspace 941/0/1.
Offline bench 9 runs each fixture: paint diff 0, errors 0 on all runs.
Not done: conformance/testsite and RAM table (whole refactor unfinished).
Remaining groups: animation/transition, timeline, grid, anchor, mask.
