# r135 watch-page fixes

Branch: fix/youtube-watch-perf. All numbers from settle-gated `perf_page` (`--width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`), 3 runs each; min / median / max (spread).

## Step 1: paint regression

Cause: `relayout_subtree_single` rebuilt a percentage-height candidate (`#movie_player`, `height:100%`) with `cb_height=None`, so its height flipped 360 <-> 60 px, and incremental swaps left stale pixels. Fix: pass the parent's definite content height (Px/Calc/Clamped or aspect-ratio) as `cb_height`, and restore the fixed-height scroll-box box-change decline.

Step 1 validation: 3 consecutive perf runs `paint_check_diff=0`, `settled:true`, `errors:0` (`perf-paintclean.log`); 5 watch eval runs full (`metaText:1247`, `recs:4`), exit 0, 0 uncaught timer/step/promise errors (`five-runs-paintclean.log`).

## Step 2: checkpoint instrumentation and change

Diagnostic (frames=1, `VEYRA_DEBUG_FLUSH=1`):
- Before (`checkpoint-before.err`): 139 synchronous full layout flushes inside geometry reads: 41.78 s total (style 1.85 s, layout 39.93 s). 15 microtask checkpoints, 2077 jobs, 42.84 s job time (interpreter/binding work excluding the full layouts ~1.06 s), 15 mutation hooks taking 0.0 ms (`hook_true=0`). No mutation-observer rescan cost.
- Change: synchronous geometry flushes keep their layout tree (`DomState.flush_tree`) and use the incremental subtree reflow path (`relayout_subtree`) for consecutive flushes, with flush-only dirty roots (`flush_dirty`) scoped since the last flush. Cache is cleared on every pump rebuild.
- After (`checkpoint-after.err`, `checkpoint-after.out`): 146 flushes (68 incremental, 78 full), 27.43 s total (style 1.98 s, layout 25.45 s); microtasks 25.88 s job time, hook 0.0 ms; `paint_check_diff=0`.

## Step 3: decline log and most common fix

Decline logs are in `declines-before-fix.err`, `declines-cache-scoped.err`, and `checkpoint-after.err`.
- After scoping cache dirty roots, the most common decline was `the candidate block is positioned (Absolute)` (21 of 54).
- Change: allow an absolute candidate to reflow its own subtree in place when it is out of flow; skip ancestor/sibling shift; still decline if a changed box is anchored by right/bottom.
- Final diagnostic declines: clips overflow 14, fixed height 13, non-block ancestor 12, dirty roots meet at root 8, transform 5, width inputs 3, absolute anchored by right/bottom 1 (`checkpoint-after.err`).

## 3-run perf tables (ms unless noted)

| config | load | wall | time_to_settled | evloop | layout | full/subtree layouts | paint_check_diff |
|---|---|---|---|---|---|---|---|
| baseline r133 med (spread) | 21785 (5619) | 110400.6 (45007.3) | 102813.4 (46144.5) | - | 38733 (7067) | 36-45 / 0 | run3=756 |
| step1 r135 med (spread) | 12643 (1677) | 81266.0 (47173.0) | 54202.1 (16314.8) | 56445 (24892) | 24727 (17483) | 21-27 / 8-14 | 0,0,0 |
| final r135 med (spread) | 11435 (3297) | 61509.5 (22833.9) | 47964.3 (12064.2) | 50052 (12977) | 21819 (3566) | 23-26 / 9-14 | 0,0,0 |

Final vs baseline: wall median separates by 48,891 > larger spread 45,007; time_to_settled by 54,849 > 46,145; load by 10,350 > 5,619; layout by 16,914 > 7,067. Win by the stated rule.
Final vs step1: medians are lower (wall -19,757, time_to_settled -6,238, layout -2,908, load -1,208) but do not separate by the larger spreads (host is noisy); not claimed as a step-over-step median win.

## Gates

- `cargo test --release --locked --workspace -- --test-threads=1`: exit 0 (`gates-cargo-test.log`)
- `node scripts/layout_conformance.mjs`: 155/155 (`gates-layout-conformance.log`; generated JSON reverted)
- `node scripts/testsite_check.mjs --port=7088`: 164/164 both engines (`gates-testsite-check.log`)
- testsite perf: exit 0, `paint_check_diff=0`, `scroll_check_maxdiff=0`, only intentional `boom-test` error (`gates-testsite-perf.log`)
- 5 final watch eval runs: all full (`metaText:1247`, `recs:4`), exit 0, 0 matching uncaught timer/step/promise errors (`five-runs-final.log`)

## Still slow

- Repeated full layouts still dominate: 78 of 146 flushes fall back to full `layout_document_at` because incremental declines (clips overflow, fixed height, non-block ancestors, root-only dirty roots). Layout is still ~22-25 s across watch load/settle.
- Evloop/wall still vary widely on this shared host; paint and scroll stages dominate the rest of wall after settle.
