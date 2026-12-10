# Persistent style memo and incremental layout, 2026-12-10 (chunk 2)

Two binaries (`0a84a57` before, this chunk after), interleaved, 2 sessions ×
2 repeats, minimum of each metric kept. CPU is the whole-page cost.

| page | CPU before | CPU after | style before | style after |
|---|---:|---:|---:|---:|
| testsite | 3,393 ms | 3,180 ms | 428 ms | 174 ms |
| text-heavy | 408 ms | 405 ms | 16 ms | 16 ms |
| table-large | 304 ms | 285 ms | 6 ms | 6 ms |
| dom-large | 465 ms | 453 ms | 65 ms | 65 ms |
| paint-heavy | 682 ms | 651 ms | 16 ms | 12 ms |
| script-mutate | 228 ms | 205 ms | 13 ms | 8 ms |
| total | 5,480 ms | 5,179 ms | | |

The box drifts between sessions: `dom-large` (−2.6%) and `text-heavy` (−0.9%)
are inside that drift, so read them as unchanged. The testsite style time
falling from 428 to 174 ms, and `script-mutate` from 228 to 205 ms, are bigger
than any drift seen while measuring this chunk.

Re-checked on the final tree (the reflow-changes-nothing case now declines, so
one accept rule went away), testsite only, base binary and final binary
interleaved: base 3,056 ms, style 368 ms; final 2,770 ms, style 139 ms.

## The two changes, separated

The same binary with and without the incremental path
(`VEYRA_NO_INCREMENTAL=1`), interleaved, testsite only:

| testsite | CPU | style |
|---|---:|---:|
| incremental off | 3,302 / 3,428 ms | 196 ms |
| incremental on | 3,096 / 3,228 ms | 166 ms |

So about 200 ms of the testsite win is the incremental path; the rest is the
memo surviving the restyle after a DOM change.

## Which rebuilds the incremental path now takes

`VEYRA_DEBUG_INCREMENTAL=1 veyra eval http://127.0.0.1:7060/ 1 --console --after 40000`

| result | count | why |
|---|---:|---|
| accepted | 55 | the panel grew by 34 or 68 px; the block was laid out again and its following siblings were shifted |
| declined: dirty node has no box | 15 | the changed node has no layout box (text in an empty element) |
| declined: a following sibling cannot be shifted rigidly | 3 | an out-of-flow box inside a following sibling anchors above it |

Before this chunk: 0 accepted, 135 declined "the lca box is not a block",
21 "dirty node has no box", 1 "not the last child".

## Pixels (1024x768, `veyra shot`)

Same md5 from the `0a84a57` binary and this one:

| page / state | md5 |
|---|---|
| `perf/state-pages/structural.html` | `39497bc7fa487e0831b1162b9ac2fec0` |
| `perf/state-pages/hover-focus.html` | `584b26ea5df4e23a452fd5f6b4510706` |
| `perf/state-pages/hover-focus.html --hover 300,70` | `a1f06239aaee98a292ad6e24f56fde2f` |
| `perf/state-pages/hover-focus.html --focus "#field"` | `9f546d99b61ac2b12ec7f24905a990ef` |
| `dom-large` | `6f07ed40231cab39e9f676a992ade1fc` |
| `text-heavy` | `021834c5933d7fc6168df6bd9901eae8` |
| `table-large` | `3f7b1646870ac8fe5904f99e8595a366` |
| `paint-heavy` | `95d0da82fbb93489cfae10f1d31f7630` |

## Correctness

- `incremental_relayout_matches_a_full_layout` (veyra-layout): grows one block
  and compares every box rect, every text fragment and every image placement
  against a full `layout_document` pass. They are equal.
- `warm_restyles_match_a_cold_pass` (veyra-css): mutates a class, an attribute,
  the child list and a text node, restyles through the warm memo, then compares
  every element's computed style against a cold pass over the same DOM.
- `script-mutate.html` rendered with and without `VEYRA_NO_INCREMENTAL=1`:
  md5 `45842b9d801032852c8c1d88f0e20805` both ways.
- Conformance 135/135, testsite 161/161.
