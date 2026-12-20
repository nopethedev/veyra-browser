# YouTube watch page — r146 incremental flush cost

Base: `main` `67d2a9f`. Branch: `r146-incremental-flush`.
Live diagnostic:
`perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`
with `VEYRA_PROFILE_JS=1 VEYRA_DEBUG_FLUSH_COST=1 VEYRA_DEBUG_FLUSH=1 VEYRA_DEBUG_INCREMENTAL=1`.
Offline diagnostic: the same command on
`file://$PWD/tests/fixtures/watch_like_bench.html`.
Raw profiles: `profile-live.out/.err` (base, before fixes) and
`profile-offline.out/.err`. The temporary timers/cause maps used only for these
two profiles were removed before the final build; the final tree has no
profiling instrumentation.

## 1. Per-flush incremental cost

### Live, base, top 10 incremental flushes

129 incremental flushes and 9 full flushes in the profile run. `root` is the
shallowest dirty root recorded by the instrumentation; `kinds` counts the dirty
notifications (childList / attribute / style). Boxes are
`candidate subtree / whole layout tree`.

| Seq | ms | Getter | Top dirty root | Dirty kinds | Dirty roots | Boxes | Candidate |
|---:|---:|---|---|---|---:|---:|---|
| 7558 | 2132.6 | clientWidth | ytd-watch-next-secondary-results-renderer | childList:2 attr:16 style:0 | 14/18 | 565/766 | ytd-page-manager |
| 7488 | 1498.9 | getBoundingClientRect | ytd-watch-next-secondary-results-renderer | childList:0 attr:15 style:0 | 13/15 | 559/760 | ytd-page-manager |
| 8076 | 964.4 | getBoundingClientRect | div#contents | childList:20 attr:0 style:3 | 2/23 | 698/899 | ytd-page-manager |
| 7415 | 772.4 | clientWidth | div#contents | childList:20 attr:0 style:3 | 2/23 | 559/760 | ytd-page-manager |
| 7228 | 758.7 | offsetWidth | div.ytp-spinner-rotator | childList:20 attr:1 style:6 | 6/27 | 517/718 | ytd-page-manager |
| 6948 | 751.7 | clientWidth | head | childList:1 attr:0 style:0 | 1/1 | 669/669 | html |
| 2053 | 596.7 | clientWidth | html | childList:48 attr:6 style:1588 | 39/1642 | 234/234 | html |
| 6588 | 512.2 | offsetWidth | script | childList:27 attr:4 style:51 | 19/82 | 727/727 | html |
| 1895 | 492.5 | offsetWidth | div | childList:9 attr:1 style:2 | 5/12 | 249/250 | body |
| 1510 | 487.9 | clientWidth | html | childList:119 attr:2 style:1211 | 51/1332 | 203/203 | html |

`Dirty roots` is deduplicated / raw from the instrumentation. The per-root
cause map was recorded after the shallowest-root name was taken in the base
profile, so the table reports the flush's notification counts rather than a
single kind per root.

Distribution of the 129 incremental live flushes: 39 at <= 5 ms (21 with 1–5
boxes), 27 at 5–20 ms, 36 at 20–100 ms, 19 at 100–500 ms, 8 above 500 ms.
Candidate tags: ytd-page-manager 53, div 47, html 10, body 3, ytd-masthead 3,
empty 11. The expensive tail is dominated by ytd-page-manager (500–900 boxes)
re-laid after its inner flex content changes height, often several times in one
flush.

### Offline watch-like, base, distribution

15 incremental flushes, 0 full; total incremental flush time 928.3 ms:

| Pattern | Flushes | ms each | Boxes | Candidate | Top root | Causes |
|---|---:|---|---:|---|---|---|
| Whole-document reflow | 7 | 126.4–132.6 | 3941/3941 | html | h1#title | childList:2 attr:1 |
| Small inner relayout | 8 | 3.6–4.1 | 1/3941 | div | h1#title | childList:1–3 attr:2 |

All 15 flushes read `clientWidth`. Box buckets: 8 with 1–5 boxes, 7 with > 600
boxes. Total boxes laid 27,595.

## 2. Cost inside the path, ranking and fix

Live incremental breakdown (129 flushes, total 16,228.6 ms):

| Stage | ms | Share |
|---|---:|---:|
| Subtree layout / box-tree rebuild | 14,532.7 | 89.6% |
| Style resolution | 1,579.9 | 9.7% |
| Finish / post-order maps | 23.8 | 0.15% |
| Candidate selection walks | 2.8 | 0.02% |
| Collect / import / bookkeeping remainder | 89.4 | 0.55% |

Offline breakdown (15 flushes, 928.3 ms): layout 847.3 ms (91.3%), style
3.5 ms, finish 16.0 ms, collect/other 61.5 ms.

The top cost is layout of a rebuilt candidate subtree. The root cause on the
live page is candidate height: a change inside a flex item promotes the
candidate to the outermost safe flex ancestor (`ytd-page-manager`, 500–1000
boxes), and multiple dirty groups in one flush repeat that work. In a diag-
nostic run with flex-chain logging, 29 page-manager candidate layouts occurred;
25 had a non-zero height delta and 4 had delta 0.

Changes made:

1. **Coalesce repeated candidate work per flush.** `layout.rs` now records each
   candidate path rebuilt during a flush in `laid_paths_this_flush`; a later
   group whose candidate path starts with an already rebuilt path is skipped
   (its layout already used the current document and styles). Exact by
   construction; test `two_dirty_roots_promoted_to_same_flex_ancestor_lay_out_once_and_match_full`.
2. **Inner-first candidate trial.** `relayout_subtree_single` takes
   `allow_flex_promotion`. The caller first tries the inner candidate without
   flex promotion; only if that cannot be proven exact does it retry with
   promotion enabled. Same-height updates inside flex items now stay on the
   inner block instead of rebuilding the flex ancestor. Exactness is the
   existing box/metrics/text/content check plus the new `__same` assertion in
   the same test.
3. **Unchanged transform candidate.** A candidate block with a transform is no
   longer declined unconditionally. It is accepted only when the candidate's
   transform and transform origin are unchanged; the reflow stays in local
   coordinates and `last_damage_full` is set so paint refreshes transformed
   bounds. Width inputs, clipping/scrollbar inputs and ancestor propagation are
   still checked by the existing guards. Test
   `unchanged_transform_candidate_lays_out_incrementally_and_matches_full`.

Left out (not provable with a cheap rule):

- **Non-zero height delta through a nested flex chain.** In the diagnostic,
  most promoted page-manager layouts had real height deltas (e.g. 120.5 px as
  recommendations load). Propagating that delta analytically through nested
  flex row/column ancestors needs the full flex algorithm (wrap, stretch,
  alignment, scrollbars); it was not narrowed. Inner-first only avoids the
  promotion when the inner layout is already exact.
- **Standalone reflow of an auto-height clipping flex container** (tried for
  the offline whole-document ticks). Laying the container out without its
  parent's allocated flex height changes its outer height (e.g. 200 -> 152 in a
  fixture), so the candidate is not equal to the in-tree result unless parent
  allocation is modelled. The experiment was reverted and no test/rule for it
  remains.
- Width-input changes, rigid following-sibling shifts and other existing
  declines remain unchanged.

## 3. Correctness tests

Focused tests run on the final tree:

`cargo test --release -p veyra-engine --test flex_multi_dirty_coalesce --test fixed_height_incremental --test layout_flush --test geometry_flush_full_restyle`

All pass: `flex_multi_dirty_coalesce` 2/2 (new), `fixed_height_incremental`
1/1, `layout_flush` 6/6, `geometry_flush_full_restyle` 1/1. Every new test
calls `box_check` and requires `exact_diff=0 boxes_diff=0 metrics_diff=0
text_diff=0 content_diff=0`. Fixtures:
`tests/fixtures/flex_multi_dirty_coalesce.html`,
`tests/fixtures/transform_candidate_incremental.html`.

## 4. Transform declines on ytd-page-manager

r145 recorded 11 transform declines, 10 reached through promoted
`ytd-page-manager`. In this r146 base profile, transform declines appear in the
full flush at seq 7332 (image `src`/childList) alongside `an ancestor is not a
plain block` and `flex-reject ytd-page-manager`; the flush remains full because
of those other declines. The cheap provable part — an unchanged transform on
an otherwise-valid candidate — is now accepted and tested. A rule covering
transforms on the promoted flex ancestor itself was not added: the flex
promotion guard intentionally requires a transform-free flex box, and relaxing
it would need transform-origin/containing-block proof for every descendant.
Left out.

## 5. Offline — `scripts/offline_bench.mjs`, 5 runs each

`RUNS=5 WAIT=8000 FRAMES=20`; fixtures `watch_like_bench.html` and
`flex_ancestor_bench.html`; min / median / spread. Logs:
`offline-<fixture>-<side>.log`, `offline-progress.log`.

| Fixture | Side | wall ms | layout ms | flush layout ms | full | flush full | boxes laid | paint diff / errors |
|---|---|---|---:|---:|---:|---:|---:|---:|---|
| watch-like | base | 2639.7 / 2794.3 / 269.8 | 1182 / 1237 / 124 | 1059.0 / 1129.4 / 126.5 | 1 | 0 | 27,611 | 0 / 0 |
| watch-like | branch | 2420.6 / 2729.2 / 392.8 | 1087 / 1208 / 192 | 978.7 / 1113.1 / 215.0 | 1 | 0 | 27,611 | 0 / 0 |
| flex | base | 2052.6 / 2230.2 / 255.2 | 768 / 829 / 86 | 739.6 / 795.1 / 92.5 | 1 | 0 | 45,060 | 0 / 0 |
| flex | branch | 1244.0 / 1345.5 / 222.3 | 409 / 438 / 67 | 362.9 / 376.2 / 38.2 | 1 | 0 | 24,039 | 0 / 0 |

Both fixtures have 15 flush calls, 0 flush-layout full flushes, and the one
initial full layout. **Flex is a clear win:** flush layout median 795.1 ->
376.2 ms (-52.7%), layout median 829 -> 438 ms (-47.2%), boxes laid 45,060 ->
24,039 (-46.7%), wall median 2230.2 -> 1345.5 ms (-39.7%, 884.7 ms difference,
larger than the base 255.2 ms spread). Watch-like is neutral: wall median
2794.3 -> 2729.2 ms (-65.1 ms, inside the larger 392.8 ms spread), layout
median 1237 -> 1208 ms, boxes laid unchanged 27,611. Paint diff/errors are 0
on every run. Loadavg during the sequence was about 0.4–3.2 on 4 CPUs.

## 6. Live interleaved A/B — 8 base + 8 branch, strict alternating

Command: `perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ'
--width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1`.
Strict alternation `B A B A B A B A B A B A B A B A`; loadavg and `nproc` (4)
logged per attempt in `ab-progress.log`. Logs:
`ab-<side>-<idx>-pos<pos>.log`.

All 16 runs were valid on attempt 1: settled true, meta true, recs 4, paint diff 0, errors 0, nproc 4. `ab-progress.log` logs loadavg and nproc before/after each run (1-minute loadavg 0.37–1.03 during the sequence). One base run had a smaller metadata text length (`base-6`, metaText 1194 vs 1247 in the other 15); recs were 4 and layout structure was otherwise the same. All other runs had metaText 1247.

| Pos | Run | wall s | layout s | flush s / full | full passes | subtree | load s | worst stall s | flush calls | recs | paint / errors |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 1 | base-1 | 65.3 | 19.4 | 20.3 / 9 | 8 | 29 | 9.0 | 2.5 | 150 | 4 | 0 / 0 |
| 2 | branch-1 | 64.3 | 16.4 | 16.3 / 6 | 4 | 32 | 13.5 | 4.2 | 149 | 4 | 0 / 0 |
| 3 | base-2 | 71.8 | 31.2 | 25.7 / 7 | 6 | 30 | 12.5 | 6.2 | 143 | 4 | 0 / 0 |
| 4 | branch-2 | 76.0 | 17.1 | 28.0 / 7 | 5 | 33 | 15.9 | 3.2 | 162 | 4 | 0 / 0 |
| 5 | base-3 | 66.4 | 24.3 | 22.2 / 9 | 9 | 29 | 13.7 | 5.2 | 147 | 4 | 0 / 0 |
| 6 | branch-3 | 54.1 | 15.8 | 13.8 / 6 | 4 | 32 | 12.2 | 2.7 | 144 | 4 | 0 / 0 |
| 7 | base-4 | 57.0 | 21.2 | 20.4 / 8 | 6 | 29 | 7.7 | 3.6 | 148 | 4 | 0 / 0 |
| 8 | branch-4 | 58.1 | 14.2 | 18.9 / 6 | 4 | 32 | 10.6 | 2.2 | 160 | 4 | 0 / 0 |
| 9 | base-5 | 64.7 | 24.3 | 18.1 / 7 | 7 | 29 | 8.6 | 4.8 | 144 | 4 | 0 / 0 |
| 10 | branch-5 | 56.3 | 15.5 | 13.2 / 6 | 5 | 30 | 8.2 | 4.6 | 153 | 4 | 0 / 0 |
| 11 | base-6 | 61.3 | 24.9 | 14.0 / 8 | 7 | 28 | 8.2 | 5.2 | 161 | 4 | 0 / 0 |
| 12 | branch-6 | 49.4 | 13.1 | 13.9 / 6 | 4 | 33 | 8.1 | 2.1 | 163 | 4 | 0 / 0 |
| 13 | base-7 | 52.6 | 21.1 | 20.8 / 9 | 9 | 28 | 7.8 | 6.4 | 152 | 4 | 0 / 0 |
| 14 | branch-7 | 58.8 | 15.7 | 25.2 / 7 | 5 | 33 | 10.7 | 2.7 | 166 | 4 | 0 / 0 |
| 15 | base-8 | 65.8 | 19.6 | 22.3 / 8 | 8 | 29 | 8.5 | 4.2 | 156 | 4 | 0 / 0 |
| 16 | branch-8 | 47.3 | 9.8 | 16.2 / 3 | 2 | 37 | 6.4 | 1.8 | 122 | 4 | 0 / 0 |

Summary (min / median / spread):

| Metric | Base | Branch | Median difference | Larger spread | Separated? |
|---|---|---|---:|---:|---|
| wall s | 52.65 / 65.02 / 19.13 | 47.27 / 57.16 / 28.72 | -7.86 | 28.72 | no |
| layout s | 19.39 / 22.74 / 11.80 | 9.82 / 15.59 / 7.24 | -7.15 | 11.80 | no |
| flush s | 13.95 / 20.58 / 11.73 | 13.20 / 16.24 / 14.84 | -4.34 | 14.84 | no |
| flush-full passes | 7.0 / 8.0 / 2.0 | 3.0 / 6.0 / 4.0 | -2.0 | 4.0 | no |
| full passes | 6.0 / 7.5 / 3.0 | 2.0 / 4.0 / 3.0 | -3.5 | 3.0 | **yes** |
| subtree passes | 28.0 / 29.0 / 2.0 | 30.0 / 32.5 / 7.0 | +3.5 | 7.0 | no |
| load (1 min) s | 7.74 / 8.51 / 5.99 | 6.38 / 10.69 / 9.56 | +2.18 | 9.56 | no |
| worst stall s | 2.55 / 5.02 / 3.86 | 1.76 / 2.66 / 2.87 | -2.35 | 3.86 | no |
| flush calls | 143 / 149 / 18 | 122 / 156.5 / 44 | +7.5 | 44 | no |

Full layout passes separate (median 7.5 → 4.0, difference 3.5 > larger spread 3.0), and every pair is lower or equal in full passes (6/8 pairs lower, 2 equal). Wall, layout, flush, flush-full, load, stall and flush-call medians do not separate.

### Per-pair deltas (branch − base)

| Pair | wall s | layout s | flush s | flush full | full passes |
|---|---:|---:|---:|---:|---:|
| 1 | -1.0 | -3.0 | -4.0 | -3 | -4 |
| 2 | +4.2 | -14.1 | +2.4 | 0 | -1 |
| 3 | -12.3 | -8.4 | -8.4 | -3 | -5 |
| 4 | +1.1 | -7.0 | -1.6 | -2 | -2 |
| 5 | -8.4 | -8.8 | -4.9 | -1 | -2 |
| 6 | -11.8 | -11.8 | -0.0 | -2 | -3 |
| 7 | +6.2 | -5.4 | +4.5 | -2 | -4 |
| 8 | -18.5 | -9.8 | -6.1 | -5 | -6 |
| **Sum** | **-40.5** | **-68.3** | **-18.1** | **-18** | **-27** |
| **Median** | **-4.7** | **-7.7** | **-2.8** | **-2.0** | **-3.5** |
| **Branch lower count** | **5/8** | **8/8** | **5/8** | **7/8 (1 tie)** | **8/8** |

Layout is lower in all 8 pairs (median -7.7 s), flush lower in 5/8, full passes lower in 8/8. Outliers reported plainly: branch-2 is the wall/load outlier (76.0 s wall, 15.9 s load, 28.0 s flush) and branch-7 has a 25.2 s flush; base-2 is the base layout outlier (31.2 s). Wall median is lower by 7.86 s but the branch spread (28.72 s) is larger than the difference, so no wall speed claim is made.


## 7. Merge, release, gates

**Merge: yes.** Offline flex improves clearly beyond spread (flush layout median 795.1 → 376.2 ms, boxes laid 45,060 → 24,039, wall 2230.2 → 1345.5 ms), watch-like is neutral inside spread, and live layout is lower in 8/8 pairs and not slower beyond spread on any metric (full passes separate lower; wall/layout/flush medians are inside the larger spread). The branch is merged into `main` with a real merge commit.

**Release `0.2.0-alpha.5`: no.** Neither wall nor layout median separates by more than the larger spread (wall -7.86 vs larger spread 28.72; layout -7.15 vs larger spread 11.80), so no version bump or release was cut. `0.2.0-alpha.4` remains the latest release.

### Gates on `main` after merge

Merge commit on `main`: `b63dde1` (`r146-incremental-flush` commit `b8d0f59`, rebased onto latest `main` `bcc00e2` before the merge; `r145` evidence kept). All gates ran on `main` after the merge (`gates-progress.log`, logs in `artifacts/youtube/r146/`):

- `cargo test --workspace` run 1: rc 0; run 2: rc 0. Both logs have 96 `test result: ok` lines and no failed test.
- Layout conformance: `TOTAL 155/155 cases match Chromium (tolerance 1.5px)`, rc 0.
- Testsite check: `veyra: 164/164 pass, 0 fail`, `chromium: 164/164 pass, 0 fail`, `RESULT: OK (164/164 in both engines)`, rc 0.
- Testsite perf (`--rowmut=1 --boxcheck=1 --bottomcheck=1 --scrollcheck=24`, 200 frames): rc 0. ROWCHECK insert/remove/settle `boxes_diff=0 table_diff=0 metrics_diff=0 text_diff=0 image_diff=0 content_diff=0 exact_diff=0 max_delta=0.0000`; `BOTTOMCHECK differing_bytes=0`; `paint_check_diff=0`; `scroll_check_maxdiff=0`. The single `errors=1` entry is the testsite's intentional `boom-test` timer error, same as r145.
- Clean-HOME watch evals: `eval-clean-2.log`, `eval-clean-3.log` and rerun `eval-clean-1b.log` each rc 0 with `WATCH_PROBE` `meta=true recs=4 metaText=1247` and no console errors. The first `eval-clean-1.log` also exited 0 with the same probe but logged one page-script `Uncaught (in promise) Error: Bj`; it was replaced by the clean rerun `eval-clean-1b.log` and the log is kept for transparency.
- Paint runs 1–3: all rc 0, settled true, meta true, metaText 1247, recs 4, `paint_check_diff=0`, `errors=0` (flush-full 6/6/7, full passes 5/4/4).



## 8. Disk and cleanup

Removed `$HOME/target-r146` (34G) and `$HOME/target-r146-base` (1.1G) and all temporary clean-HOME directories after the gates; also removed untracked intermediate profiles not referenced here. End state: `df -h /workspace` -> `/dev/vdc 99G 7.7G 91G 8% /workspace` (91G free). Only pre-existing untracked `veyra-android-v0.2.0-alpha.4.apk` remains outside the committed evidence; the working tree is otherwise clean on `main` at the merge plus evidence commits.

