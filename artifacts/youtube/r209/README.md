# r209 memory: RAM measurement pass

Branch `r177-cut` at `10f52789` (code `8936754d`). Nothing pushed or merged;
`main` stays `15aca54`. Layout r204 is parked: correct (941/0/1, checksum
345824525, offline 9/9, flush 324.4 ms, wall 1390.3 ms) and ready to merge
pending the unfinished paired watch gate. No layout work this round.

## RAM per page (engine process RSS, MB; 5 runs each)
Method: `memprobe` (release, one page per process, load + pump + paint);
10 tabs = `memtabs` example loading 10 pages in one process; video = `veyra
eval play.html ... --after 1500` with /proc RSS sampled. Blank is about:blank;
light is `flex_multi_dirty_coalesce.html`.

| case | runs (MB) | min | median | spread |
|---|---|---:|---:|---:|
| blank new tab | 42,42,42,42,42 | 42 | **42** | 0 |
| one light page | 40,40,40,40,40 | 40 | **40** | 0 |
| ten tabs light page | 137,137,137,137,137 | 137 | **137** | 0 |
| heavy watch_like | 78,78,77,77,77 | 77 | **77** | 1 |
| one video page (play.html) | 41,41,41,41,41 | 41 | **41** | 0 |

Video caveat: `play.html` calls `video.play()`; in this headless shell build
it rejects with `NotSupportedError` (`loadstart` only). The 41 MB row is the
loaded video page, NOT a playing video. The `veyra eval` run also reported
37 MB max RSS; 41 MB is the painted memprobe number used for the table.

## Owner breakdown (as far as the engine reports)
Counters for each case (first run; `memprobe.json`):
- blank: 85 DOM nodes, 42 computed styles, 4 pseudo styles, 0 images, 0
  custom-property entries; 42 MB baseline.
- light: 26 DOM nodes, 11 styles; 40 MB.
- watch_like: 6151 DOM nodes, 3946 computed styles, 0 images; 77 MB.
  `size_of::<ComputedStyle>() = 3064` bytes -> 3946 * 3064 = **12.1 MB** just
  for the raw ComputedStyle values, before heap growth/boxed strings.
- 10 tabs: one tab alone costs ~10 MB over blank/base (137/10 = 13.7 MB per
  tab incl. shared base; blank 42 -> ~9.5 MB/tab marginal). Shared process
  base ~30-40 MB covers code, JS runtime and thread stacks.
- viewport paint bitmap for 1024x768 RGBA = 3.0 MB per page (from 4 bytes x
  pixels); decoded images 0 MB on these fixtures; video decode was not
  running (see caveat).
- Engine exposes no counter for its JS heap bytes, display-list bytes, box
  tree bytes or allocator reserved vs in-use; those are not separable from
  the current build. RSS total is the real number.

## Top three holds (MB) and addressability
1. **Process + JS runtime baseline ~40 MB** (blank tab 42 MB). Addressable
   only by trimming startup/dependency buffers or lazy-init subsystems; no
   feature removal needed, but needs finer instrumentation.
2. **Computed styles on heavy page: >=12.1 MB raw (3946 x 3064 B)** of the
   +35 MB going from blank 42 to watch 77 MB. Addressable without removing
   features: 3064-byte struct per element is large; smaller/pooled style
   storage or not keeping full styles for all elements would cut this.
3. **Per-tab page state ~9.5 MB/tab** (10 light tabs 137 MB vs 42 MB base),
   plus viewport paint buffer 3 MB/page. Addressable: avoid duplicate
   per-tab paint/JS buffers and share immutable style/font data across tabs.

No cut landed this round (measurement pass). New measurement example
`crates/veyra-engine/examples/memtabs.rs` added to measure multi-tab RSS.
Next candidate: reduce the 3064-byte ComputedStyle footprint / avoid storing
full computed styles for every node on heavy pages (biggest measured hold).
