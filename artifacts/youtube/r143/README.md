# r143 — Phase profile and geometry-read flush attack

Base: `3843df45` on `main` (r142). Branch: `r143-geometry-flush`.

## 1. Live watch phase profile (before)

Command (single diagnostic, `VEYRA_PROFILE_JS=1`):

```
perf_page 'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1
```

`profile-before.log` / `debug-before.*` are the base run; `profile-after.out`
and `profile-after.err` are the branch run with the same flags.

| Phase | Before total | Before calls / jobs | After total | After calls / jobs |
|---|---:|---:|---:|---:|
| Navigation/fetch (`net_fetch`) | 2,659.2 ms | 210 | 3,823.7 ms | 171 |
| Load wall | 10,425.0 ms | — | 13,625.5 ms | — |
| Parse | 3 ms | — | 3 ms | — |
| Style (rebuild + flush) | 1,621 + 2,189.2 ms | 282 restyle frames / 56,142 elements | 1,531 + 2,159.3 ms | 269 frames / 59,008 elements |
| Full layouts | 21,024 ms (`layout_ms`) | 8 | 24,485 ms | 7 |
| Subtree layouts | 14,708 ms | 28 | 15,456 ms | 30 |
| Geometry flush total | 31,892.0 ms | 156 calls / 42 full | 23,244.3 ms | 147 calls / 27 full |
| — of which flush layout only | 29,698.3 ms | 156 | 21,075.5 ms | 147 |
| Microtasks | 23,237.6 ms | 3,749 jobs / 107 batches | 19,633.2 ms | 3,332 jobs / 117 batches |
| Timer callbacks | 22,058.5 ms | 549 callbacks / 35 batches | 15,100.6 ms | 557 callbacks / 38 batches |
| Timer microtask drains | 17,135.0 ms | — | 15,641.1 ms | — |
| Script | 3,789 ms | 58 scripts | 5,591 ms | 58 scripts |
| Paint | 4,867 ms | 21 paints | 6,924 ms | 21 paints |
| Idle/blocked outside CPU (wall − process CPU) | 23,365 ms | — | 13,164 ms | — |
| **Wall** | **76,915.3 ms** | | **61,804.4 ms** | |

`work_cpu_ms` is the engine thread CPU counter (73,559 / 57,738 ms); process
CPU of active work is 53,550 / 48,640 ms. `wait_sleep_ms` is 6.3 ms both runs,
so the wall-minus-CPU gap is waiting on network/IO and scheduling, not the
fixed sleep.

### Where the ~50 s that is not `layout_ms` goes, ranked (before)

Wall 76.9 s − `layout_ms` 21.0 s leaves ~55.9 s. The top three phases there:

1. **Timer callbacks — 22.06 s / 549 callbacks.** The sampled JS profile shows
   the body of this time is geometry reads: `clientWidth` 14.974 s / 492 calls,
   `scrollTop` 9.551 s / 26 calls, `offsetWidth` 4.024 s / 30 calls and
   `getBoundingClientRect` 3.331 s / 23 calls. Those getters call
   `Page::flush_layout`, which is separate from `layout_ms`: flush total is
   31.89 s, with 42 of 156 calls doing a full document layout.
2. **Microtask drains — 23.24 s / 3,749 jobs.** 17.14 s is inside timer
   callbacks and 6.10 s is outside them; 107 batches.
3. **Paint — 4.87 s / 21 paints** (then script 3.79 s / 58, fetch 2.66 s / 210,
   style 1.62 s, and 23.4 s idle/blocked outside CPU).

The JS VM sampled 19.3 M instructions / 53.46 s inside the VM. The other native
calls above 0.4 s: `fetch` 2.758 s / 203, `set` 1.714 s / 27,089, `matches`
1.077 s / 12,609, `push` 0.969 s / 113,272, `asyncAwaitResume` 0.465 s / 246.

## 2. What changed (one geometry-read flush change)

Two parts of the same cost: geometry getters were doing unneeded layout work.

1. `scrollTop` / `scrollLeft` getters no longer call `Page::flush_layout`.
   They return the scroll offset already held in state; sizes and positions
   (`clientWidth`, `offsetWidth`, `getBoundingClientRect`, ...) still flush.
   This removed the 9.55 s/26-call `scrollTop` cost.
2. `Page::rebuild` now seeds `state.flush_tree` with a clone of the freshly
   built layout tree instead of clearing it. The first geometry read after a
   pump rebuild now runs the incremental subtree reflow against the current
   tree instead of starting with no tree and doing a full document layout.
   This cut geometry full flushes from 42/47 to 27 in the diagnostic. Layout
   tree clone cost is included in the after wall time; RSS stayed ~2.17 GB.

After diagnostic: wall 76.9 → 61.8 s, flush total 31.9 → 23.2 s, full flushes
42 → 27, timer callbacks 22.1 → 15.1 s. `scrollTop` dropped out of the native
hot list. Native after: `clientWidth` 14.705 s / 456, `fetch` 3.866 s / 164,
`offsetWidth` 3.372 s / 30, `getBoundingClientRect` 1.152 s / 14; VM 17.9 M
instructions / 43.24 s. Paint diff 0, errors 0, settled true, metaText 1226,
recs 4. Equality test `fixed_height_and_transform_ticks_match_full_layout_exactly`
still passes (`equality-test.log`).

### Remaining declines (item 3)

Left unchanged because they are not provable as cheap safe cases:

- `the candidate block has a transform` (4 before, 6 after): the candidate
  also carries a non-transform style or dirty-subtree change, so the
  transform-only proof does not cover it.
- `the candidate width inputs changed` (3 both): a width input change needs
  full width resolution and can reflow descendants, so it still takes full
  layout.

## 3. Histogram (debug incremental run)

| Decline / accepted | Before (`3843df45`) | After (branch) |
|---|---:|---:|
| fixed-height / absolute right-bottom / translucent declines | 0 / 0 / 0 | 0 / 0 / 0 |
| `the candidate block has a transform` | 4 | 6 |
| `the candidate width inputs changed` | 3 | 3 |
| **Declines total** | **7** | **9** |
| **Accepted total** (incl. transform-only) | **204** (4) | **199** (4) |

The extra two transform declines are new incremental flush attempts that were
previously hidden inside full flushes; the r142 total was 24 declines.

## 4. Offline benchmarks — min / median / spread, 5 runs each

| Fixture | Side | wall ms | layout ms | flush layout ms | full | flush full | boxes_laid |
|---|---|---|---:|---:|---:|---:|---:|---:|
| flex | base | 1934.9 / 2010.5 / 190.3 | 661 / 692 / 96 | 867.7 / 883.2 / 94.5 | 1 | 15 | 45,060 |
| flex | branch | 1704.2 / 1725.1 / 117.1 | 648 / 659 / 62 | 610.9 / 618.4 / 57 | 1 | **0** | 45,060 |
| watch-like | base | 2994.8 / 3059.4 / 176.6 | 972 / 990 / 67 | 1791.1 / 1833.3 / 99.7 | 1 | 15 | 27,611 |
| watch-like | branch | 2378.9 / 2427.8 / 168.8 | 1075 / 1111 / 70 | 950.1 / 998.1 / 114.7 | 1 | **0** | 27,611 |

Flex wall separates (285.4 ms > larger spread 190.3 ms); watch-like wall
separates (631.6 ms > larger spread 176.6 ms). Geometry-read full flushes drop
15 → 0 on both. Watch-like `layout_ms` is 121 ms higher than base, which is
more than its spread, but `layout_ms + flush layout` is lower (2823 → 2109 ms):
the removed scroll reads no longer force flush layouts during the timer loop,
so that layout work now happens in the rebuild. Full page passes (1) and
boxes_laid are equal; paint diff 0 and errors 0 on every run.

## 5. Live interleaved A/B — 8 base + 8 branch, strict alternating

Sequence `B A B A B A B A B A B A B A B A`. Command: `perf_page
'https://www.youtube.com/watch?v=dQw4w9WgXcQ' --width=1024 --height=768
--wait=6000 --frames=20 --paintcheck=1`. All 16 runs exited 0, paint diff 0,
errors 0, settled true, meta true, recs 4, metaText 1226. Loadavg was ~0.8–1.1
for every run and was logged before/after in `ab-progress.log`.

| Pos | Run | wall s | layout s | flush s / full | full | subtree | paint / errors | settled | probe meta / recs | load before → after |
|---:|---|---:|---:|---:|---:|---:|---|---|---|---|
| 1 | base-1 | 96.0 | 26.5 | 53.0 / 54 | 7 | 34 | 0 / 0 | true | true / 4 | 0.20 0.94 1.24 → 0.83 0.94 1.19 |
| 2 | branch-1 | 58.4 | 19.3 | 21.8 / 28 | 8 | 31 | 0 / 0 | true | true / 4 | 0.83 0.94 1.19 → 0.80 0.91 1.16 |
| 3 | base-2 | 54.7 | 20.5 | 26.7 / 39 | 8 | 28 | 0 / 0 | true | true / 4 | 0.80 0.91 1.16 → 0.97 0.95 1.15 |
| 4 | branch-2 | 61.3 | 25.7 | 25.1 / 27 | 8 | 28 | 0 / 0 | true | true / 4 | 0.97 0.95 1.15 → 1.00 0.96 1.14 |
| 5 | base-3 | 60.7 | 23.4 | 27.2 / 38 | 8 | 30 | 0 / 0 | true | true / 4 | 1.00 0.96 1.14 → 1.00 0.98 1.12 |
| 6 | branch-3 | 60.7 | 20.8 | 18.5 / 27 | 7 | 29 | 0 / 0 | true | true / 4 | 1.00 0.98 1.12 → 1.03 1.00 1.11 |
| 7 | base-4 | 61.0 | 17.9 | 19.8 / 34 | 7 | 29 | 0 / 0 | true | true / 4 | 1.03 1.00 1.11 → 1.01 1.00 1.10 |
| 8 | branch-4 | 73.8 | 24.4 | 27.6 / 27 | 7 | 28 | 0 / 0 | true | true / 4 | 1.01 1.00 1.10 → 1.05 1.02 1.09 |
| 9 | base-5 | 70.8 | 24.9 | 31.3 / 37 | 6 | 30 | 0 / 0 | true | true / 4 | 1.05 1.02 1.09 → 1.05 1.03 1.09 |
| 10 | branch-5 | 63.0 | 29.9 | 22.3 / 28 | 8 | 30 | 0 / 0 | true | true / 4 | 1.05 1.03 1.09 → 1.08 1.05 1.09 |
| 11 | base-6 | 65.2 | 16.7 | 29.0 / 45 | 8 | 29 | 0 / 0 | true | true / 4 | 1.08 1.05 1.09 → 1.05 1.05 1.09 |
| 12 | branch-6 | 58.3 | 18.9 | 21.9 / 26 | 7 | 29 | 0 / 0 | true | true / 4 | 1.05 1.05 1.09 → 1.01 1.04 1.08 |
| 13 | base-7 | 68.1 | 23.7 | 24.5 / 35 | 6 | 28 | 0 / 0 | true | true / 4 | 1.01 1.04 1.08 → 1.03 1.04 1.08 |
| 14 | branch-7 | 63.2 | 24.0 | 23.5 / 27 | 6 | 29 | 0 / 0 | true | true / 4 | 1.03 1.04 1.08 → 1.01 1.03 1.07 |
| 15 | base-8 | 74.7 | 20.1 | 35.1 / 46 | 8 | 29 | 0 / 0 | true | true / 4 | 1.01 1.03 1.07 → 1.02 1.03 1.07 |
| 16 | branch-8 | 68.3 | 24.7 | 20.8 / 29 | 8 | 28 | 0 / 0 | true | true / 4 | 1.02 1.03 1.07 → 0.97 1.02 1.06 |

Summary (min / median / spread):

| Metric | Base | Branch | Median difference | Larger spread | Separated? |
|---|---|---|---:|---:|---|
| wall s | 54.7 / 66.7 / 41.4 | 58.3 / 62.1 / 15.5 | 4.5 | 41.4 | no |
| layout s | 16.7 / 21.9 / 9.8 | 18.9 / 24.2 / 11.1 | 2.3 | 11.1 | no |
| flush s | 19.8 / 28.1 / 33.2 | 18.5 / 22.1 / 9.1 | 6.0 | 33.2 | no |
| flush full | 34.0 / 38.5 / 20.0 | 26.0 / 27.0 / 3.0 | 11.5 | 20.0 | no |
| full passes | 6.0 / 7.5 / 2.0 | 6.0 / 7.5 / 2.0 | 0 | 2.0 | no |
| subtree passes | 28.0 / 29.0 / 6.0 | 28.0 / 29.0 / 3.0 | 0 | 6.0 | no |

Live wall, layout, flush and full-pass medians do not separate by more than
the larger spread. The branch wall median is 4.6 s lower, flush median is
6.0 s lower and flush-full median is 11.5 lower, but the base spread (one
96 s outlier) is wider; the branch is not slower beyond spread. No live speed
claim is made.

## 6. Merge, release, gates

**Merge: yes** — merge commit `23a9fa2e007b5a7df551d598b2d7f1310966a33a`
(branch commit `db193d9`). Offline wall separates on both fixtures and the
branch is equal-or-faster on full passes, geometry full flushes and total
layout work; live is not slower beyond spread.

**Release `0.2.0-alpha.5`: no.** Live wall and layout medians do not separate
by more than the larger spread (wall 4.5 < 41.4; layout 2.3 < 11.1), so no
release was cut, no version bump was made and `0.2.0-alpha.4` remains latest.

### Gates on `main` (`23a9fa2`)

| Gate | Result | Log |
|---|---|---|
| `cargo test --workspace` run 1 | exit 0, 919 passed, 0 failed, 1 ignored (94 suites) | `gates-cargo-test-run1.log` |
| `cargo test --workspace` run 2 | exit 0, 919 passed, 0 failed, 1 ignored (94 suites) | `gates-cargo-test-run2.log` |
| `scripts/layout_conformance.mjs` | 155/155 match Chromium, exit 0 | `gates-layout-conformance.log` |
| `scripts/testsite_check.mjs` | Veyra 164/164, Chromium 164/164, exit 0 | `gates-testsite-check.log` |
| testsite perf (`--paintcheck --rowmut --boxcheck --bottomcheck --scrollcheck=24`) | paint diff 0, scroll maxdiff 0, row/table/metrics/text/image/content/exact diffs 0, bottom diff 0; errors 1 = expected `boom-test` timer | `gates-testsite-perf.log` |
| 3 clean watch evals | all exit 0, meta true, recs 4, zero timer/step/promise/Uncaught/error lines; metaText 1226 / 1226 / 1374, elements 3574 / 3575 / 3537 | `eval-clean-1..3.log` |
| 3 consecutive paint-diff-0 runs | all exit 0, paint diff 0, errors 0, settled true, meta true, recs 4; wall 62.3 / 59.9 / 67.9 s, layout 18.3 / 20.3 / 19.6 s, flush 24.2 / 18.9 / 25.3 s, full 7 / 7 / 8, flush full 28 / 26 / 29 | `paint-run-1..3.log` |

## 7. Disk

- Before cleanup after the gates: 58 GB free (`df -h /workspace`, 41 GB used;
  the r143 debug and release target dirs were 33 GB + 1.1 GB).
- Final after cleanup: **91 GB free** (`df -h /workspace`, 7.2 GB used, 8%).
  Removed the r143 build target dirs and copied CLI. Kept runtime sysroots,
  browser cache, the 872 KB r143 evidence directory, and the untracked
  alpha.4 APK.
