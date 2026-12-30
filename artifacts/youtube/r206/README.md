# r206 layout: watch-bench paired gate, partial; not ready

Branch `r177-cut` at `cff9fc79` (code `2ce3d1db`), parent binary
`$H/r182bin/perf_page`. Gate script `gate-watch.mjs`, 30-pair target per
block, load1 <= 1.3, 400 s wall cap; both metrics (`flush_layout_ms`,
`wall_ms`), rule (a) |paired median| > max spread, rule (b) median < 0 and
two-sided sign-test p < 0.01.

- Block 1: **24 clean pairs** (cap hit; not 30). PASS both rules/metrics.
  - flush: base median 1303.2 (spread 605.7), branch 217.7 (spread 230.6),
    paired delta -1056.7 [-1342.6..-831.5], neg/pos 24/0, p=1.19e-7, a/b true.
  - wall: base 3192.4 (1525.6), branch 985.0 (780.2), delta -2178.8
    [-2878.9..-1703.8], 24/0, p=1.19e-7, a/b true.
- Block 2: **23 clean pairs** (cap hit; not 30). Rule (b) true, rule (a) FALSE.
  - flush: base 1743.3 (spread 1612.6), branch 290.0 (spread 224.9),
    delta -1437.2 [-2200.4..-692.7], 23/0, p=2.38e-7, a false, b true.
  - wall: base 4306.8 (spread 3432.9), branch 1386.5 (1047.3),
    delta -2930.7 [-4227.6..-973.5], 23/0, p=2.38e-7, a false, b true.
  Base spread is over 5 ms, so this block must be re-run once (both runs
  reported); rule (a) fails because the noise spread exceeds the win.
- Block 3 started, stopped. Blocks 3-4, re-runs, 30-pair blocks, early stop
  (both rules 3 times), full `cargo test --workspace`, offline bench 9 runs,
  geometry checksum check: NOT DONE this round.

All 47 accepted pairs had paint diff 0, errors 0, and both checksums valid.
Conclusion: not ready. The win is large (flush ~-1.1 to -1.4 s, wall ~-2.2
to -2.9 s, 0/47 positive deltas), but the strict watch gate is not satisfied:
blocks did not reach 30 pairs, block 2 failed rule (a), and required re-runs
and full gates are pending.
