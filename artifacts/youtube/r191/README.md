# r191 layout: first-load layout_element split landed; no structural cut

Branch `r177-cut`, parent `bd9756f0`. Not pushed, not merged; `main` stays
`15aca54`; checksum stays 345824525.

## Step 1 landed (prof only)

`layout_element` now times each call during the first-load pass, behind
`VEYRA_PROFILE_FLUSH`; new profile fields `full_style_ns` (style lookup) and
`full_children_ns` (total time inside nested `layout_element` calls, so own
box work is `full_boxes_ns - full_children_ns`). No behavior change.

## Split (geometry fixture, 5 full-flush samples, ms per fixture, mean)

| part | mean ms | share of layout_full_doc |
|---|---:|---:|
| layout_full_doc | 3.478 | 100% |
| layout_element total | 16.320 | 469.2% |
| style lookup | 0.011 | 0.3% |
| nested layout_element calls (children total) | 9.705 | 279.0% |
| own box work (total - children total) | 6.615 | 190.2% |
| box-path cache | 0.023 | 0.7% |
| finish_tree full | 0.105 | 3.0% |

Style lookup is a small share; the cost is spread across the own-box work of
the ~400 row boxes and the recursive calls, not one lookup. No structural cut
was landed in r191; the turn ended after step 1, as the guard rails allow.

## Verification and gates

Build passed; checksum 345824525 (rows 400, reads 5400) unchanged. Profiling
only, timers off by default: targeted build check only, no gate, no full
gates, no speed claim.
