# r179 layout: fixed-height leaf-row patch inside the block-child patch

Branch `r177-cut`, parent r178 (`b44b02f8`). Not pushed, not merged; `main`
stays `15aca54`. Base for the strict gate is `15aca54` (`$H/r178bin/base/geometry_bench`).

## What the cut does

`try_patch_block_children` (`crates/veyra-layout/src/layout.rs`, around line
6240) now recognises a dirty direct child that is a leaf block:

- existing old box is `LayoutKind::Block`, same node, no pseudo, no child
  boxes, no `abs_cb`, no image/svg/form, no collapsed margins;
- old and new computed `height` are both finite `Length::Px`;
- new style has `min-height`/`max-height` auto, display block, static
  position, no float/clear/transform, opacity >= 0.999, overflow visible;
- no pseudo before/after content;
- old style with only `height` replaced by the new value equals the new
  computed style;
- the candidate has no image fragments.

Such a child reuses its old box (`shallow_clone`): the new style handle is
installed, `rect.h` and `content.h` move by the px delta, `scroll_size.h` keeps
the old content overflow, `paint_bounds = rect`, and the row's old text run is
copied with the existing text-shift mechanism. Later siblings shift through the
same `child_shifts` path, and `count_layout_boxes` is still added to
`fresh_boxes` so `boxes_laid` is unchanged (655).

**Stubbed / unproven:** nothing is stubbed and no rule is relaxed. The timing
winner is **unproven**: this removes 66 `layout_element` calls per fixture run
(`style_snapshots` 112 -> 46) with checksum unchanged, but paired medians do not
separate from noise. See the gate and profile below. It should stay unmerged
until a quieter measurement shows a real win.

## Profile, per phase (ms per fixture, best of 5 internal runs, `VEYRA_PROFILE_FLUSH=1`)

Back-to-back runs on the same host, r178 binary (`profile-before.err`) vs the
r179 binary (`profile-after.err`). Host load 0.69. Note that profiling itself
roughly doubles flush time (`layout_profiler_output_ns` 6.7 ms is probe print
time), and phases move together with host noise, so this run does not show a
separated phase change either.

| phase | r178 (`profile-before.err`) | r179 (`profile-after.err`) |
|---|---:|---:|
| layout_children | 5.12 | 5.35 |
| layout_finish_incr | 3.87 | 5.25 |
| layout_finish_full | 1.89 | 1.90 |
| layout_full_doc | 3.04 | 3.18 |
| fragment_group | 2.34 | 2.79 |
| layout_post_swap | 1.77 | 1.91 |
| layout_prepare | 1.04 | 1.18 |
| layout_analysis | 0.87 | 1.02 |
| layout_dispatch | 0.55 | 0.72 |
| layout_map | 0.89 | n/a |
| layout_other (probe print + residual) | 4.35 | n/a |
| style | 1.00 | 0.74 |
| profile total (5 runs' mean per fixture) | 35.69 | 38.54 |

Counter check on the fixture: checksum `-1171028155`, reads 5400, rows 400,
ticks 450, flushes 136 (1 full), boxes 655, errors 0, `patch_group_calls` 104,
`patch_group_skips` 47, `patch_incremental_finishes` 80, `style_snapshots`
112 -> 46.

## Strict gate (`flush_ms`, 30 clean pairs per block, load1 <= 1.3)

Command (per block):

```
node artifacts/youtube/r179/gate.mjs \
  --base=$H/r178bin/base/geometry_bench \
  --branch=<r179 geometry_bench> --block=N --pairs=30 --metric=flush_ms --max-wait=210
```

`gate.mjs` is `r178/gate.mjs` with the evidence dir changed to `r179` and rule
(b) checked at p < 0.01. Base is `15aca54` (sha 385d9e7d..., r179 geometry
binary sha ea725ad0...; see `binaries.sha256`).

| block | pairs (rej) | base med [min..max] spread | branch med [min..max] spread | paired med [min..max] | neg/pos | p (two-sided) | rule (a) | rule (b) |
|---|---:|---|---|---|---|---|---|---|
| 1 | 30 (1) | 22.1585 [18.941..98.36] 79.419 | 16.7295 [13.907..37.795] 23.888 | -5.172 [-60.565..12.646] | 28/2 | 8.68e-7 | FAIL | PASS |
| 2 | 30 (0) | 20.842 [18.985..43.007] 24.022 | 15.6955 [14.054..31.788] 17.734 | -5.155 [-18.779..-1.475] | 30/0 | 1.86e-9 | FAIL | PASS |
| 3 | 30 (0) | 20.5155 [18.527..27.549] 9.022 | 14.742 [13.179..22.755] 9.576 | -5.6795 [-12.606..-2.372] | 30/0 | 1.86e-9 | FAIL | PASS |

Rule (a) is `|paired median| > larger spread`; rule (b) is paired median < 0
and p < 0.01. All three blocks pass (b) and all three fail (a) (the branch
spread is 9.6-23.9 ms against a 5.2-5.7 ms drop). The paired drop of about
-5.2 ms is the same as r178 alone (-5.334 ms in r178 block 1): this round's
change adds no separated drop over r178. Unmerged per rule (a).

## Full gates on this tree (r179 build)

| gate | result |
|---|---|
| `RUST_TEST_THREADS=2 cargo test --workspace --no-fail-fast` | **941 passed / 0 failed / 1 ignored** (`cargo-test.log`) |
| `node scripts/layout_conformance.mjs` | **155/155** (`conformance.log`) |
| `node scripts/testsite_check.mjs` | **164/164 veyra, 164/164 chromium** (`testsite.log`) |
| geometry checksum | **-1171028155**, 5400 reads, 136 flushes, 1 full, 655 boxes, errors 0 |
| offline `watch_like_bench` (RUNS=9, WAIT=8000, FRAMES=20) | 27,611 boxes every run, paint diff 0, errors 0 (`offline-watch_like_bench.log`) |
| offline `flex_ancestor_bench` (same) | 24,039 boxes every run, paint diff 0, errors 0 (`offline-flex_ancestor_bench.log`) |
| live watch page (`perf_page` 1024x768, wait 6000, frames 20, paintcheck 1) | `live.jsonl`: 5 branch-only runs, 4 valid (attempt 1 had recs 3, the known watch-page variation); every run errors 0, paint diff 0, settled/watch/meta true. No timing claim (host noisy). |

Live run note: the live watch-page runs for this round used only the r179
branch binary (`$H/r179bin/perf_page`), not a paired base/branch sample, so
there is no live timing table. All 5 runs had errors 0, paint diff 0, settled
true, watch true, meta true; 4 of 5 had recs 4 (attempt 1 had recs 3).

## Commands used

Environment: `source $H/tools/env.sh`, `export CARGO_TARGET_DIR=$H/veyra-target`;
release build `CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo build --release -p veyra --bin veyra -p veyra-engine --example geometry_bench`
and `-p veyra-engine --example perf_page`. Disk kept at 18 GB free throughout.

Playwright env: `LD_LIBRARY_PATH=$SYSROOT/usr/lib/x86_64-linux-gnu:$H/pw-libs/gpu/usr/lib/x86_64-linux-gnu:$H/pw-libs/sysroot/usr/lib/x86_64-linux-gnu`,
`FONTCONFIG_FILE=$PWD/artifacts/fonts.conf`, `PLAYWRIGHT_BROWSERS_PATH=$H/pw-browsers`,
`VK_ICD_FILENAMES=$H/pw-libs/lvp_icd.x86_64.json`,
`PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1`. `target` symlink was created for
conformance/testsite and removed before commit.

## Files

- `gate.mjs`, `gate-block{1,2,3}-flush_ms.json`
- `profile-before.err`, `profile-after.err`, `build.log`, `binaries.sha256`
- `cargo-test.log`, `conformance.log`, `testsite.log`
- `offline-watch_like_bench.log`, `offline-flex_ancestor_bench.log`
- `live.jsonl`

## What is left

- A real structural cut that separates on this fixture: the dirty-row child
  loop (still ~5 ms per fixture in the profile) and the incremental finish walk
  plus text-ink rebuild (~3.9 ms) need an in-place / lazy-shift design rather
  than a per-patch rebuild, which this round did not land.
- Retest this leaf-row fast path against r178 with a quieter host or more
  pairs to see whether its small effect is real before merging.
- Live timing (paired base/branch) for this round was not measured.
