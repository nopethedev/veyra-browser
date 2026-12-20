# Veyra 0.2.0-alpha.3

Alpha release of the independent Veyra browser engine. Tag: `v0.2.0-alpha.3`.
`veyra version` reports `0.2.0-alpha.3`.

## Watch-page speed and correctness

- **Geometry reads no longer run a full layout inside every microtask.** Before, 139 synchronous flushes inside one watch diagnostic each called full `layout_document_at`: 41.8 s of flush time (1.9 s style, 39.9 s layout). Geometry flushes now keep their layout tree and use incremental subtree reflow with dirty roots scoped since the last flush. The same diagnostic dropped to 146 flushes (68 incremental, 78 full), 27.4 s flush time (2.0 s style, 25.4 s layout), and microtask job time fell from 42.8 s to 25.9 s. Mutation-observer hooks took 0.0 ms in both.
- **Fixed the stale-frame paint bug on the watch page.** `relayout_subtree_single` rebuilt `#movie_player` (`height: 100%`) without its parent's definite height, so its box flipped between 360 px and 60 px; incremental swaps then left stale pixels. The incremental pass now passes the parent definite height and refuses a fixed-height scroll container whose box changes. Three consecutive perf runs report `paint_check_diff=0`.
- **Absolute candidates reflow in place.** After scoping flush dirty roots, the top incremental decline was `candidate block is positioned (Absolute)` (21 of 54). Out-of-flow absolute candidates now reflow their own subtree without moving ancestors or siblings, and still decline when a changed box is anchored by right or bottom (1 left).

## Numbers (settle-gated `perf_page`, 3 runs each; median, spread in parentheses)

| config | load ms | wall ms | time_to_settled ms | layout ms | full/subtree layouts | paint_check_diff |
|---|---:|---:|---:|---:|---|---|
| baseline r133 | 21785 (5619) | 110400.6 (45007.3) | 102813.4 (46144.5) | 38733 (7067) | 36-45 / 0 | run 3 = 756 |
| fix branch r135 | 11435 (3297) | 61509.5 (22833.9) | 47964.3 (12064.2) | 21819 (3566) | 23-26 / 9-14 | 0, 0, 0 |
| main after merge (repeat) | 9773 (1300) | 70069.6 (16346.9) | 41601.3 (6755.9) | 17915 (5630) | 23-25 / 11-14 | 0, 0, 0 |

On the main repeat, load, time-to-settled and layout separate past the larger spread. Wall is 40.3 s lower than baseline, just short of the baseline's 45.0 s spread. The host is shared and noisy: a first post-merge batch under contention had a 105.8 s wall median; the repeated batch above is the one reported. Gate runs on main: workspace tests **918 passed, 0 failed, 1 ignored** (93 suites), layout conformance **155/155**, testsite check **164/164 in both engines**, testsite perf `paint_check_diff=0` and `scroll_check_maxdiff=0` (only the intentional `boom-test` timer error), and 5 clean full watch eval runs.

## Still slow

- 78 of 146 geometry flushes still fall back to full layout. Remaining incremental declines: clips overflow 14, fixed height 13, non-block ancestor 12, dirty roots meet only at the root 8, transform 5, width inputs 3, absolute anchored by right/bottom 1.
- Layout is still about 18-24 s on the watch load/settle path. Evloop and wall vary widely on shared hosts; paint and scroll stages dominate the rest of wall after settle.

## Artifacts

Desktop archives are built by `.github/workflows/build-alpha.yml` for Linux x86_64/arm64, Windows x86_64 and macOS arm64/x86_64. The Android APK is built with `scripts/android-apk.sh` and signed with the repository's development key (`android/veyra-release.keystore`, alias `veyra`), the same key as the previous alpha APK.
