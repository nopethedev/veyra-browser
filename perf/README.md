# Performance benchmark

`scripts/perf_bench.mjs` is the repeatable benchmark for engine speed. It runs
the same local pages on every build and writes numbers that can be compared
across commits.

```bash
node scripts/perf_bench.mjs                          # 6 pages, 3 runs each
node scripts/perf_bench.mjs --baseline=perf/baseline.json
node scripts/perf_bench.mjs --write-baseline          # replace perf/baseline.json
node scripts/perf_bench.mjs --only=dom-large --repeat=5
node scripts/perf_bench.mjs --dump-pages --dump-dir=/tmp/pages   # inspect the pages
```

## What it measures

The benchmark runs `crates/veyra-engine/examples/perf_page` once per run in a
fresh process (cold caches), and keeps the minimum of each metric over the
repeats.

| metric | meaning |
|---|---|
| `cpu_cost_ms` | CPU time of the whole page run (load, settle, scroll frames). **Use this to compare builds.** |
| `cpu_load_ms` / `cpu_scroll_ms` | the same split into page load and the 48 scroll frames |
| `nav_to_first_paint_ms` | navigation start, through load, to the first full raster |
| `parse_ms` | HTML tokenizer and tree builder ("DOM build") |
| `style_ms` | cumulative cascade and computed style across rebuilds |
| `layout_ms` | cumulative layout across rebuilds |
| `first_paint_ms` | first full-viewport raster |
| `script_ms` | script evaluation, modules and the `DOMContentLoaded` dispatch |
| `frame_p95_ms` | 48 scroll frames: timers, one 120 px wheel notch, repaint |
| `peak_rss_mb` | peak resident memory (`VmHWM`) |

Wall-clock time on this VM moves with the other tenants of the shared 4-core
box (up to 40% between runs). CPU time, read from `/proc/self/task/*/schedstat`,
does not, so a change is only called faster when `cpu_cost_ms` moved.

`--alloc` in `perf_page` turns on a counting global allocator and reports
`allocs_load`, `alloc_kb_load` and `allocs_scroll`. The counters slow the run
down, so read allocations from an `--alloc` run and timings from a normal one.

## Pages

Six pages, all local so the bytes never change:

- `testsite` — the existing 161-case test page (`testsite/server.js`).
- `text-heavy` — 900 paragraphs of prose with inline markup (line breaking, shaping).
- `table-large` — 700 rows × 7 columns with automatic table layout.
- `dom-large` — 4,000 items (12,000 elements) under 800 selectors.
- `paint-heavy` — 900 cards with radii, gradients, shadows and a repeating image.
- `script-mutate` — 1,200 rows appended and restyled by a script after load.

## Files

- `perf/baseline.json` — the reference numbers, with `spread` (max − min over
  the repeats) per metric. `perf/baseline.md` is the same run as a table.
- `artifacts/perf/bench/bench.{json,md}` — the latest run (`--baseline` adds a
  change table; a `~` prefix means the delta is inside the run-to-run spread).

## Baseline provenance

`perf/baseline.json` was measured on build `684d10c` plus the benchmark
instrumentation only: the old per-frame link scan (`VEYRA_LEGACY_LINK_SCAN=1`)
and the old debug-string style comparison. Two runs were merged by taking the
minimum of each metric. Reproduce it by checking out that commit's engine
sources with the same flag; later commits are compared against it directly.
The switch itself was removed on 2026-12-10 (`986cd40`), so a rebuild of that
flag is no longer possible: compare a new build against the stored numbers,
or run two builds interleaved in one session with `--bin=` as the handoff
describes.

## Debug and comparison switches

- `VEYRA_NO_STYLE_CACHE=1` disables the style memo, so one binary can render a
  page with and without it for a pixel comparison.
- `VEYRA_DEBUG_STYLE_CACHE=1` prints why the memo was dropped (which sheet,
  viewport, container or cap) and how many entries went with it.
- `VEYRA_NO_INCREMENTAL=1` disables the incremental layout path.
- `VEYRA_DEBUG_INCREMENTAL=1` prints `accepted:` with the block, its old and new
  height, or the guard that declined, or why it was not attempted. Count the
  reasons to see which rule to look at next.
- `VEYRA_NO_SHADOW_RASTER=1` puts every blurred box shadow back on the old
  six-rect stack. That stack is what the box painted before the blurred raster
  existed, so this switch is the "before" side of a shadow A/B and of a
  before/after image pair.
- `VEYRA_NO_SHADOW_CACHE=1` rebuilds every shadow raster on every frame, so the
  cost of the cache itself can be seen.
- `VEYRA_DEBUG_SHADOW=1` prints one `SHADOW` line per paint region: shadow
  boxes, blur steps, pixels touched, the time inside the shadow path, and how
  many rasters were built versus served from the cache. `=2` adds a line per
  shadow (`SHADOWBOX`) and per step (`SHADOWSTEP`) with its box size, sigma,
  pixel count and time. `blur_ms` is the time inside the shadow path, not the
  whole frame.
- `node scripts/png_diff.mjs before.png after.png` prints how many pixels of
  two PNGs differ, the largest channel delta and the mean.
- `VEYRA_DEBUG_PUMP=1`, `VEYRA_DEBUG_REBUILD`, `VEYRA_DEBUG_PAINT_BOX=1`,
  `VEYRA_DEBUG_LOAD=1`, `VEYRA_DEBUG_DIRTY=1` print phase timings and dirty
  sources.
- `veyra shot --hover X,Y` and `veyra shot --focus SELECTOR` pin the `:hover`
  and `:focus` state for an image comparison; nothing sets those states on a
  normal load yet.

## Pixel fixtures for state-dependent styles

`perf/state-pages/` has two small pages with live-state, positional and sibling
rules (`hover-focus.html`, `structural.html`). Serve the directory and shoot a
page with and without `VEYRA_NO_STYLE_CACHE=1`; the md5s must match.
