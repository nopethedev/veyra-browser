# r155: shared child/text mirror storage and auto-height ancestor exactness

Branch: `r155-child-cost` (from `main` `429e9e0`, the r154 merge).
Pull check: `cloud_git fetch` returned `origin/main` at `cf641f3`, an ancestor of
local `main` (r141 evidence commits); local `main` is ahead. No remote work was
overwritten or reverted. Push hold kept; nothing pushed.

## What changed

1. **Shared immutable prefix / copy-on-write child and text-run storage.**
   `LayoutBox.children` is now `Vec<ChildBox>` where `ChildBox(Rc<LayoutBox>)`
   clones by sharing the `Rc`; deref-mut uses `Rc::make_mut`, so a copy happens
   only when that box is still shared and actually changes. `LayoutTree.texts`
   and `Engine.texts` are `Vec<Rc<TextFragment>>` with the same share-on-clone
   rule. Reused children in `try_patch_block_children` push `Rc::clone` of the
   old child box and text run instead of cloning the subtree/fragments; fresh
   children are wrapped once. `copy_paint_bounds` skips recursively when old and
   new child point to the same `Rc`.
2. **Deferred child/text shifts.** The block patch returns child y-shifts and
   text shifts instead of translating shared boxes/fragments before the swap.
   Zero shifts are skipped. After the old box is replaced, reused boxes are
   uniquely owned, so translating them mutates in place (no mirror copy). When
   deferred shifts exist, the candidate geometry equality check is not forced
   true; `finish_root_geometry_eq` decides, so the transform-bearing sibling
   metrics are refreshed by `finish_tree` (r154 cached-transform test stays
   exact).
3. **Mirror copy counters in fixture output.** `reset_mirror_copy_counters()`,
   `mirror_box_copy_count()` and `mirror_text_copy_count()` are thread-local.
   `geometry_bench` resets at run start and prints `mirror_copies` and
   `mirror_text_copies` in GEOM JSON. `geometry_reads_bench.mjs` prints and
   summarizes both fields.
4. **Auto-height ancestor shrink guard (test first).**
   New failing test `r155_auto_height_ancestor_shrink_matches_full_layout`:
   removing a row from an auto-height block shrinks body below its
   `min-height:100vh` viewport clamp (outer 800->780, full body stays 800, below
   rises 60->40); the incremental box algebra produced bodyH 780. The
   incremental path now declines when a shrink through auto-height ancestors
   would cross the viewport clamp and takes the full pass. Narrowed to that
   clamp case so existing incremental transform/flex shrink tests stay
   incremental and exact.
5. New sharing test
   `r155_shared_child_and_text_mirror_entries_are_not_copied` (80 rows, forced
   real flush on childList removal and padding change; asserts mirror box/text
   copies 0 and exact boxes) and r154 transform-cache test both pass.

## Profile of the 136 flushes at the start of r155 (r154 base)

Temporary opt-in probes (removed before commit), 5 internal rounds, probes add
overhead so absolute values are inflated; shares are what matter. Per-run
inside-flush patch breakdown: `try_patch_block_children` 37.0 ms, of which

| piece | ms/run (probed) | share of patch |
|---|---|---|
| text group + text fragment clone | 10.15 | 27% |
| mirror child clone + translate | 8.45 | 23% |
| style diff | 11.10 | 30% |
| fresh child layout | 1.25 | 3% |
| setup | 1.05 | 3% |
| dirty check | 0.75 | 2% |
| remainder (paths/maps/splice/finish) | 4.25 | 12% |

Other measured parts per run: copy-back ~4-5 ms clean, `finish_tree` ~6-8 ms,
style recalc inside flush ~0.6 ms (most restyle happens in the quick getter
before flush). The single biggest piece was mirror/text cloning for ~400
children (group + mirror = 18.60 ms/run, 50% of patch). That is what was cut;
nothing else was cut. Remaining biggest internal piece after the cut is style
diff (~11.1 ms/run, unchanged) plus the rest of the relayout path.

After the cut, clean `VEYRA_PROFILE_FLUSH=1` per incremental flush average
(5x136 flushes, instrumented): total 0.745 -> 0.578 ms, layout 0.525 -> 0.414,
copy-back 0.169 -> 0.110, other 0.052 -> 0.053. Final clean 9+9: flush ms
64.942 -> 52.538, read ms 97.669 -> 82.382.

## Deterministic geometry fixture (9+9)

`RUNS=9 BASE_BIN=$HOME/r155-base-geom BRANCH_BIN=$HOME/r155-branch-geom-final
node scripts/geometry_reads_bench.mjs`, log in `geometry-bench.log`. Base timing
binary is clean r154; mirror copy counts for base come from the separately
built r154+counter instrumentation (`mirror-counts.log`, deterministic count,
not used for timing). Checksums `-1171028155` both (equal).

| metric | base median (spread) | branch median (spread) | delta | separated |
|---|---|---|---|---|
| flush calls | 136 (0) | 136 (0) | 0 | no (equal) |
| full flushes | 1 (0) | 1 (0) | 0 | no (equal) |
| boxes laid | 655 (0) | 655 (0) | 0 | no (equal) |
| mirror copies | 41,500 (deterministic) | 0 (0) | -41,500 | yes (strictly lower) |
| mirror text copies | 83,016 (deterministic) | 0 (0) | -83,016 | yes (strictly lower) |
| flush ms | 64.942 (7.721) | 52.538 (4.052) | -12.404 | yes |
| flush cpu ms | 64.941 (7.740) | 52.515 (4.039) | -12.426 | yes |
| read ms | 97.669 (11.962) | 82.382 (7.091) | -15.287 | yes |
| layout-only ms | 59.894 (7.025) | 47.694 (3.452) | -12.200 | yes |

An earlier clean 9+9 run on the same branch code (before the narrow auto-height
guard) was base flush 59.321 (1.495) vs branch 49.669 (1.541), read 86.029
(2.300) vs 76.528 (3.071): same separation, lower absolute load. The official
gate log above was rerun after the final guard change and still separates by
more than the larger spread on flush ms and read ms.

Gate: checksum identical; flush calls and boxes equal (not lower this round);
mirror copies and mirror text copies strictly lower (41,500/83,016 -> 0);
flush ms and read ms better by more than the larger spread. The 135
incremental flushes remain (the r154 quick path already removed the 66
reads); this round removes the mirror/text copy cost inside them.

## Gates (all rc=0)

- `cargo test --workspace` twice: **936 passed, 0 failed** each run
  (`gates-cargo-test-run1.log`, `gates-cargo-test-run2.log`; +2 tests vs r154's
  934: auto-height shrink and shared mirror test).
- Conformance: **155/155**.
- Testsite: **164/164 Veyra, 164/164 Chromium**.
- Testsite perf: all `ROWCHECK` `boxes_diff=0`, `table_diff=0`,
  `exact_diff=0`, `metrics_diff=0`, `content_diff=0`; `BOTTOMCHECK
  differing_bytes=0`; `paint_check_diff=0`; `errors=1` (boom fixture only).
- Paint x3: each `paint_check_diff=0`, `errors=0`, settled/meta true.
- `scroll_repaint`: **9/9**.
- Offline 9 runs (base r154 vs branch): watch_like_bench boxes **27,611**
  identical all 9 runs both sides; flex_ancestor_bench boxes **24,039**
  identical all 9 runs both sides; `paint_check_diff=0`, `errors=0`; layout
  full/subtree counts equal (1 full + 15 subtree, 16 layout frames).
  `offline-*.log`.

## Live 10+10

Live 10+10 (20/20 valid, alternating base/branch; per-pair deltas in
`live-summary.txt`): wall median base 58,120 ms (spread 30,590) vs branch
50,800 ms (spread 23,030), delta -7,320 ms; pair delta median -3,693 ms, range
-21,300..+12,360 ms (p1 -2,916, p2 +8,501, p3 -21,300, p4 -4,469, p5 +12,360,
p6 -15,350, p7 -13,480, p8 -963, p9 -6,329, p10 +7,582). Delta is NOT larger
than the larger spread (30,590), so there is **no live wall claim**. Other
medians (spreads): layout 15,000 (5,582) vs 15,260 (5,836); flush layout 17,820
(15,680) vs 10,160 (13,730); script 3,375 (205) vs 3,435 (548); frame max 2,706
(6,278) vs 2,442 (1,855); paint 666.5 (181) vs 680 (153); flush_layout_calls
148.5 (33) vs 138 (29); boxes_laid 19,260 (3,795) vs 19,370 (2,280); full
flushes 5 (1) vs 6 (1). None separates by the larger spread. **No v0.2.0-alpha.5
cut; no live claim.**

## Left / next

- Style diff in `try_patch_block_children` (~11.1 ms/run) is now the biggest
  measured internal piece; not cut this round.
- Auto-height shrink guard is conservative only for the viewport clamp; other
  min-height floors were not independently tested.
- Remaining relayout bookkeeping (paths/maps/text splice) and copy-back are
  still in the per-flush path.
- No push; no release.
