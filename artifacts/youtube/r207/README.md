# r207 layout: full gates failed; not ready

No code change. Tree at `2ce3d1db` (`r177-cut`), HEAD before evidence
`f830b80b`; `main` stays `15aca54`; nothing pushed or merged.

## Geometry checksum
`345824525`, 400 rows, 5400 reads (ok).

## cargo test --workspace: FAILED
Stopped at:
`crates/veyra-engine/tests/flex_multi_dirty_coalesce.rs:65`
`two_dirty_roots_promoted_to_same_flex_ancestor_lay_out_once_and_match_full`

Assertion: `two dirty roots promoting to one flex ancestor must lay out once`
left: 2, right: 1.

What it shows: in `flex_multi_dirty_coalesce.html`, two dirty roots under the
same flex ancestor now each stop at their own inner flex child and cause
separate layout frames (2), instead of coalescing into one layout of the
shared flex ancestor (1). This is a direct consequence of the r204
direction-aware walk stopping at flex containers. Boxes still match full
layout in this test up to the frame-count assertion, but the coalescing
contract is broken.

Tests before the failure: 6+4+5+1 suites plus earlier packages passed; the
failing binary reported 1 passed, 1 failed. Workspace run aborted at that
point, so no total 941/0/1 result.

## Not run (stopped on full-gate failure)
- Offline bench 9 runs per fixture.
- Watch paired gate blocks (30 clean pairs, both metrics, re-runs).
