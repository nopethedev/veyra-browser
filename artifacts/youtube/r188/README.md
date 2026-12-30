# r188 layout: row-skip generation tag implemented, measured as noise, reverted

Branch `r177-cut`, HEAD `bbfacc41` (code `cf7713f5`). Not pushed, not merged;
`main` stays `15aca54`; checksum stays `345824525`; tree clean.

## Edit implemented

- `Document::content_epoch()` added (child, shadow, attribute and new text
  epochs mixed); `set_text_content` bumps the text epoch.
- `FragmentGroupPlan` stores the content epoch and content rect a plan's row
  boxes were built for.
- In `try_patch_block_children`, when the plan hits, child order is unchanged,
  no child is dirty, the candidate style is unchanged, and the content epoch
  and content rect match, the function returns a fast path that copies the
  existing child row boxes, texts and images and skips the ~400-row rebuild
  loop. Any shift, splice, text edit, style change, dirty child or content
  size change misses the fast path and runs the normal loop.

Build passed; checksum 345824525, reads 5400, rows 400 match.

## Interleaved profile (5 runs per side, order reversed each pair, best side)

| phase | before ms | after ms | delta ms |
|---|---:|---:|---:|
| layout_children (touched) | 1.898 | 1.823 | −0.075 |
| fragment_group (untouched) | 0.994 | 0.956 | −0.038 |
| layout_finish_incr (untouched) | 1.765 | 1.689 | −0.076 |
| layout_post_swap (untouched) | 0.965 | 0.927 | −0.038 |
| layout_full_doc (untouched) | 2.063 | 2.115 | +0.052 |
| layout_ns | 14.907 | 14.463 | −0.444 |
| total_ns | 17.150 | 16.700 | −0.450 |

Touched phase −0.075 ms is under the 0.15 ms noise line, and untouched phases
moved in the same direction by similar amounts (host drift). No paired gate
was run because the per-phase result is already noise. Reverted; no speed
claim. Likely cause: the geometry fixture's block patches almost always have
a dirty row, so the fast path rarely fires.

## Gate and full gates

Tree byte-identical to `bbfacc41` / `cf7713f5`; r182 gate (rule (b) 4/4,
rule (a) quiet block 3 only: paired −4.801 ms, 30/0, p 1.86e-9) and r182 full
gates (cargo 941/0/1, conformance 155/155, testsite 164/164, offline 9/9
each, live 4 runs clean) still apply.
