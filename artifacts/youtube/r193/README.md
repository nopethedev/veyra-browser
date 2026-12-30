# r193 layout: batch of one (child vec reserve), no separation, dropped

Parent `e462ab01`; batch head `5f044f8b` dropped. Tree ends identical to
`e462ab01`. Not pushed/merged; main `15aca54`; checksum 345824525 held.

- Commit 1 (reserve `layout_flow` children/inline_items): built, checksum
  345824525, rows 400 reads 5400. Paired vs parent, 20 pairs: base median
  19.831 (spread 14.670), branch median 19.687 (spread 14.938), paired median
  +0.010 ms, 10/20 negative, p 1.0, rules (a)/(b) fail. Dropped.
- Commit 2 (shaped-text reuse) skipped: fixture row text is `'row ' + i`,
  all 400 strings unique, so hit rate is zero on the full layout.
- Commits 3-5 not built: the turn budget ended after the batch check.
No gate, no full gates, no speed claim.
