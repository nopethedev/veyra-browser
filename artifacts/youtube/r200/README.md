# r200 layout: flush coalescing already present; dirty-root sort no win, reverted

Tree unchanged (`e462ab01`). No code landed.

Finding: the 15 flushes on `watch_like_bench` are the fixture's 15 script
ticks (each mutates title text, a chip class/text, and a comment line
text/style, then forces a geometry read). They are not scroll-only and are
not duplicate roots. `Page::flush_layout` already drains the root set,
dedupes it, drops roots inside another dirty root, and relayouts them in one
call per flush. Skipping scroll-only flushes cannot help this fixture.

Edit tried: sort the merged dirty roots by NodeId for determinism. Build
passed, checksum 345824525 (400 rows, 5400 reads). 5 offline watch_like_bench
runs, load1 0.86-1.58, paint diff 0, errors 0: flush_layout_calls 15/15,
flush_layout_ms min 930.1 med 975.8 max 1087.4, layout_ms 1062/1183/1255,
wall_ms 2349.1/2492.9/2676.8. Same-session parent binary gave 15 flushes,
flush_layout 1107-1148, wall 2802-2817; r199's 3007/7017 was a slow-window
run. Paired gate on geometry fixture vs parent binary, 20 pairs: base median
15.4135 (spread 6.30), branch 15.8205 (spread 7.78), paired median +0.546 ms,
7/20 negative, p 0.263, rules (a)/(b) fail. Flush count did not fall and the
sort did not separate, so it was reverted. No gate/full gates; no speed
claim.

Next: the flush count cannot drop below one per tick without changing when
reads see new boxes; to cut the 15 flushes the per-flush cost must drop (each
tick rebuilds ~1.7k boxes). Profile one tick's relayout (title, chip, comment
row) next.
