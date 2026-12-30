# r194 layout: build-only batch (1 of 4 commits built)

Parent `1d94c902`; no measurement this round.
- `2ca23ab0` (cherry-pick of `5f044f8b`): reserve `layout_flow` `children`
  and `inline_items` from child count. Build passed; checksum 345824525,
  rows 400, reads 5400.
Not built this round (turn budget ended): tag string comparison, other child
vec reservations, per-node value cache. Next round: measure batch vs
`e462ab01` with paired `flush_ms` (20+ clean pairs), then decide.
