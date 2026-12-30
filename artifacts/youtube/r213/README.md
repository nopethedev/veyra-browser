# r213 memory: StyleExtras stage 2 (animation, transition, timeline vectors)

Moved the 22 animation, transition and timeline Vec fields into
Rc<StyleExtras>, with shared empty default, Deref reads, Rc::make_mut writes
in style.rs. ComputedStyle 2928 -> 2400 bytes (-528).
Checksum 345824525 / 400 rows / 5400 reads. cargo test --workspace 941/0/1.
Offline bench 9 runs each fixture: paint diff 0, errors 0 on all runs.
Not done: conformance/testsite and RAM table (whole refactor unfinished).
Remaining groups: grid tracks/lines/areas, anchor, mask.
