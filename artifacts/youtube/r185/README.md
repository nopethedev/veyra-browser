# r185 layout: persisted relative text-ink cache not landed; no code changed

Branch `r177-cut`, HEAD `d02c3def` (code identical to r182 `cf7713f5`).
Not pushed, not merged; `main` stays `15aca54`. Checksum stays `345824525`.

No code change landed in r185. I did not start the cache edit because the
remaining turn budget could not cover the edit, the invalidation tests, the
interleaved profile, the strict gate, and the full gates. A half-tested cache
was not committed. The tree is identical to `d02c3def`.

## Design worked out for the persisted relative text-ink cache

- Per-node ink entry is `(right_rel, bottom_rel, union_rel)` relative to the
  lookup box's `b.rect.x/y` (`owner.or(node)` key, same as today).
- Lookups pass `b.rect` origin: `recompute_paint_box`, `walk_new_row`,
  `box_metrics_recompute`, `finish_tree::walk`, and the transform refresh
  path at line ~5527. Absolute `TextInk` builds keep zero origin.
- A delta shift of a rigid row moves its box rect and its text rects by the
  same `dy`, so its relative entry stays valid with no update. This is what
  removes the per-flush 800-fragment scan for skipped rigid children.
- Invalidation rules that must be tested:
  1. shift: entry unchanged, lookup adds new box origin.
  2. splice / text edit: every node in the inserted text range gets a fresh
     entry; old entries of removed nodes are dropped in the `old_nodes` loop.
  3. remove/reinsert: removed node entries dropped, reinserted fresh nodes
     rebuild.
  4. style change that changes font or metrics: row is non-rigid and walked,
     entry rebuilt; no stale reuse.
  5. transform / prepatched path: fall back to a full absolute ink build and
     rebuild the cache, because transformed box origins differ from layout
     rect origins.
- Open blocker found in the reading: the block-patch splice replaces all ~800
  fragments, so a fresh row's fragments are not distinguishable without a
  scan of the inserted range or a node-to-text index built during splice.
  The cache only wins if fresh-row ink is filled during the fresh layout or
  splice without a second 800-fragment pass. That part was not resolved.

## Gate and full gates

Tree byte-identical to `d02c3def` (r182 code `cf7713f5`), so r182 results
still apply and were not re-run:

- Gate vs base `15aca54`: rule (b) passed 4/4 blocks; rule (a) passed only
  quiet block 3 (paired −4.801 ms, 30/0, p 1.86e-9). Blocks 1, 2, 4 failed
  rule (a) on 5-29 ms spreads. Checksums −1171028155 / 345824525.
- Full gates: cargo test 941/0/1; conformance 155/155; testsite 164/164 both
  engines; offline 9/9 per fixture; live 4 runs clean.

## What is left

- Resolve where fresh-row ink is filled (layout time or splice range) without
  a second 800-fragment pass, then implement the cache with the five
  invalidation tests above.
- Fallback if that does not separate: dense NodeId-keyed boxes/metrics maps
  or a read-time row offset for the simple-shift loop.
