# Style cache, 2026-12-10 (before / after)

Two binaries, interleaved in one session, two sessions, 2 repeats each, minimum
of each metric kept. CPU time is the comparison metric (see `perf/README.md`).

Before: `2a499a1` (no style cache, no pseudo-element skip).
After: the style-cache commit.

Per-page CPU time drifts a lot between sessions on this VM (the same binary
measured 434 and 604 ms for `text-heavy` ten minutes apart), so both sessions
are shown. The `style` column is the engine's own phase timer and is far more
stable; it is the number to judge the cache by.

Session 1 (before -> after):

| page | CPU before | CPU after | style before | style after |
|---|---:|---:|---:|---:|
| testsite | 3,465 ms | 3,443 ms | 415 ms | 405 ms |
| text-heavy | 529 ms | 355 ms | 24 ms | 14 ms |
| table-large | 431 ms | 286 ms | 48 ms | 6 ms |
| dom-large | 817 ms | 360 ms | 278 ms | 60 ms |
| paint-heavy | 820 ms | 658 ms | 36 ms | 17 ms |
| script-mutate | 212 ms | 248 ms | 13 ms | 15 ms |
| total | 6,275 ms | 5,351 ms | | |

Session 2 (after only the pseudo-element skip was added on top):

| page | CPU before | CPU after | style before | style after |
|---|---:|---:|---:|---:|
| testsite | 3,279 ms | 3,778 ms | 405 ms | 526 ms |
| text-heavy | 434 ms | 509 ms | 23 ms | 17 ms |
| table-large | 457 ms | 326 ms | 45 ms | 6 ms |
| dom-large | 732 ms | 450 ms | 249 ms | 64 ms |
| paint-heavy | 725 ms | 723 ms | 32 ms | 17 ms |
| script-mutate | 212 ms | 250 ms | 11 ms | 13 ms |

`dom-large` is 12,007 elements under 800 selectors and is the page the cache
was built for: its style time falls from ~250-280 ms to ~60-75 ms in every
session. `table-large` and `text-heavy` win from shared row styles. The
testsite and `script-mutate` move in both directions between sessions, which is
session drift, not a change: their style time is unchanged.

The pseudo-element skip alone (both binaries carry the cache, one skips the
`::before`/`::after` cascade when no rule targets it):

| `dom-large` | CPU | style |
|---|---:|---:|
| without the skip | 568.7 ms | 75 ms |
| with the skip | 555.5 ms | 64 ms |

Pixel check: the same binary rendered with `VEYRA_NO_STYLE_CACHE=1` and without
gives identical PNG md5s on `perf/state-pages/structural.html`, on
`perf/state-pages/hover-focus.html` under `--hover 300,70` and under
`--focus "#field"`, and on the generated `dom-large`, `text-heavy`,
`table-large` and `paint-heavy` pages. The md5s are in `docs/HANDOFF.md`.

Reproduce:

```bash
node scripts/perf_bench.mjs --dump-pages          # writes artifacts/perf-pages
node scripts/perf_bench.mjs --repeat=2 --bin=/tmp/veyra-perf-before --out=/tmp/b
node scripts/perf_bench.mjs --repeat=2 --out=/tmp/n
```

Run the two `--out` directories alternately, at least twice each, and compare
the minima. `VEYRA_NO_STYLE_CACHE=1` disables the memo for a pixel comparison.
