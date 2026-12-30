# r208 layout: coalescing fix; full gates pass; watch gate unfinished

Code commit `8936754d` on `r177-cut` (parent `2cfa730c`); nothing pushed or
merged; `main` stays `15aca54`.

## Fix
In `relayout_subtree`, after candidates are resolved and merged, two or more
groups that are direct children of the same auto-height flex/grid container
are combined into one group whose candidate is that container. A single group
keeps its inner candidate. This restores one layout frame for two dirty roots
under one shared flex ancestor, while a single comment `.line` still resolves
to `.line` and never `<html>`.

## Correctness
- `flex_multi_dirty_coalesce`: 2 passed, 0 failed.
- `cargo test --workspace`: **941 passed, 0 failed, 1 ignored**.
- Geometry checksum **345824525**, 400 rows, 5400 reads.
- Offline bench 9 runs per fixture:
  - watch_like: paint diff 0, errors 0 on 9/9; flush_layout median 324.4,
    wall 1390.3, boxes_laid 43.
  - flex_ancestor: paint diff 0, errors 0 on 9/9; boxes_laid 15.
- Debug pick on watch_like: 0 `pick <html>`; even ticks accept `.line` and
  flush in 4.3-10.4 ms. Single paintcheck run: paint diff 0, errors 0,
  flush_layout 190.8 ms, wall 854.0 ms.

## Watch paired gate: NOT FINISHED
Runner started against parent `$H/r182bin/perf_page` and `/tmp/r208-perf`
with 30-pair target and max-wait 1500 s. Block 1 ran for 6+ minutes without
reaching 30 pairs (host load slowed pairs); it was stopped before writing a
block JSON. No block result was accepted. Blocks 2-4, re-runs and early stop
were not run.

Conclusion: full gates pass and the fix keeps the win, but the watch gate is
unfinished, so the change is not ready to merge yet.
