# r190 layout: first-load sub-timers landed; full layout is 94% box-tree layout

Branch `r177-cut`, parent `a6138cfa` (code `cf7713f5`). Not pushed, not
merged; `main` stays `15aca54`; checksum stays 345824525.

## What landed

Profiling only: `layout_document_pass` now times its three parts when
`VEYRA_PROFILE_FLUSH` is on (flag set by `reset_full_doc_subphases` from the
engine flush path), exposed as `profile_full_doc_subphases()` and printed as
`full_boxes_ns`, `full_paths_ns`, `full_finish_ns` on the `PROF_FLUSH` line.
No layout behavior change; timers are off when profiling is off.

## Numbers (geometry fixture, 5 full-flush samples, ms per fixture)

| part | mean ms | share of layout_full_doc |
|---|---:|---:|
| layout_full_doc | 2.290 | 100% |
| box-tree layout (`layout_element(html)`) | 2.176 | 95.0% |
| box-path cache rebuild | 0.018 | 0.8% |
| finish_tree full | 0.070 | 3.1% |

So the first-load cost is one opaque box-tree layout loop: about 95% of
`layout_full_doc`. Paths and finish are 0.015 and 0.07 ms. No separable
sub-step exists yet; the next step must split inside `layout_element` (style
lookup, text measure/shaping, box allocation) before a structural cut can be
targeted.

## Verification

Build passed; checksum 345824525, reads 5400, rows 400 match. Full gates were
not run (profiling-only change, timers off by default); paired gate not run.
No speed claim.
