# r205 layout: r204 correctness and bench validation

Branch `r177-cut` at `2ce3d1db`; base `15aca54`.

## Browser setup
- Installed Playwright Chromium under `$HOME/.cache/ms-playwright`.
- Host lacks browser shared libs (`libnspr4`, `libnss3`, `libatk*`, `libx11`,
  `libxcb`, `libgbm`, `libasound`, `libglib`, etc.). `sudo` is blocked, so
  noble .deb files were downloaded with `apt-get download` (custom lists) and
  unpacked under `$HOME/chromium-libs`; used via `LD_LIBRARY_PATH`.
- Conformance needs `FONTCONFIG_FILE=$PWD/artifacts/fonts.conf`. Without it
  both branch and parent score 15/155 identically (font metrics).
- testsite WebGL needs a Vulkan ICD; this sandbox has none (swiftshader ICD
  given via `VK_ICD_FILENAMES` did not enable it in Veyra engine).

## Suites (branch 2ce3d1db)
- layout_conformance: **155/155** pass (`conformance.log`).
- testsite: veyra **163/164**, chromium **164/164**; only failure is
  `Graphics / WebGL context: FAIL (no WebGL)` (`testsite.log`).

## Same-window bench (5 runs each, interleaved, watch_like_bench)
| metric | branch median (min-max) | parent median (min-max) |
|---|---:|---:|
| flush_layout_ms | **237.1** (226.9-331.7) | 1496.8 (1315.6-1792.3) |
| layout_ms | 382 (374-581) | 1848 (1580-1967) |
| wall_ms | **1117.5** (1062.0-1643.5) | 3917.9 (3358.7-4326.1) |
| boxes_laid | 43 | 27611 |
paint diff 0 and errors 0 on all 10 runs (`bench.json`).

## Strict gate (geometry flush_ms, 30 pairs per block)
- block 1: paired median -6.83 ms, 27/30 negative, p=8.4e-6, rule b true;
  rule a false (delta 6.83 < spread 29.6). base 28.49, branch 22.49.
- block 2: paired median -4.80 ms, 30/30 negative, p=1.9e-9, rule b true;
  rule a false (delta 4.80 < spread 6.23). base 18.08, branch 13.21.
- Blocks 3-4, full `cargo test --workspace`, offline bench 9 runs per fixture:
  not run this round.
