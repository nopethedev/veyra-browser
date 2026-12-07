// Repeatable page-load and scroll performance sweep.
//
// Runs one fresh Veyra process per page (cold caches) through
// `target/release/examples/perf_page`, which reports the engine's own phase
// timings plus per-frame scroll costs. The page set and viewports come from
// `scripts/sites.mjs`, the same list the compatibility sweep uses, so a perf
// number and a pixel number always describe the same page.
//
//   node scripts/perf_sweep.mjs                       # 31 pages, 1024x768
//   node scripts/perf_sweep.mjs --viewports=1024,1440
//   node scripts/perf_sweep.mjs --set=core --only=example
//   node scripts/perf_sweep.mjs --repeat=2            # min over two runs
//
// Fixed settings, kept identical between baseline and after runs:
//   * one process per page, no concurrency (timings are CPU-bound and the VM
//     has 4 cores; parallel pages would measure contention, not the engine)
//   * --wait=6000, the compatibility sweep's settling window
//   * one wheel notch per frame (120 px), timers + scroll + paint, 48 frames
//   * 1024x768 first (the mobile-ish viewport), 1440x900 when asked
//   * whole-pixel scroll offsets, bouncing top<->bottom instead of jumping
//
// Output: artifacts/perf/report.json and report.md. `--repeat` keeps the
// minimum of each metric, the least noisy estimator for CPU time; the report
// records how many runs each row came from.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { allSites, VIEWPORTS } from './sites.mjs';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};

const SET = flag('set', 'wide');
const ONLY = flag('only', '');
const WAIT = Number(flag('wait', 6000));
const FRAMES = Number(flag('frames', 48));
const REPEAT = Math.max(1, Number(flag('repeat', 1)));
const TIMEOUT = Number(flag('timeout', 240000));
const BIN = flag('bin', path.join('target', 'release', 'examples', 'perf_page'));
const OUT = flag('out', path.join('artifacts', 'perf'));
fs.mkdirSync(OUT, { recursive: true });

const sites = allSites({ wide: SET !== 'core' }).filter(
  (s) => !ONLY || ONLY.split(',').includes(s.name),
);
const viewports = VIEWPORTS.filter(
  (v) => !flag('viewports', '') || flag('viewports', '').split(',').includes(String(v.width)),
);

const sha = (() => {
  try {
    const head = spawnSync('git', ['rev-parse', '--short', 'HEAD'], { encoding: 'utf8' }).stdout.trim();
    const dirty = spawnSync('git', ['status', '--porcelain'], { encoding: 'utf8' }).stdout.trim() !== '';
    return dirty ? `${head}-dirty` : head;
  } catch {
    return 'unknown';
  }
})();

function runPage(site, viewport) {
  const started = Date.now();
  const run = spawnSync(
    BIN,
    [
      site.url,
      `--width=${viewport.width}`,
      `--height=${viewport.height}`,
      `--wait=${WAIT}`,
      `--frames=${FRAMES}`,
    ],
    { encoding: 'utf8', timeout: TIMEOUT, maxBuffer: 16 << 20 },
  );
  const wall = Date.now() - started;
  if (run.error) return { error: String(run.error).split('\n')[0], wall_ms: wall };
  const line = (run.stdout || '').split('\n').find((l) => l.startsWith('PERF '));
  if (!line) {
    const why = (run.stderr || '').split('\n').filter(Boolean).slice(-1)[0] || `exit ${run.status}`;
    return { error: why, wall_ms: wall };
  }
  try {
    return { ...JSON.parse(line.slice(5)), wall_ms: wall };
  } catch (e) {
    return { error: `bad json: ${String(e)}`, wall_ms: wall };
  }
}

// Minimum of each timing metric over the repeat runs; the row itself (page,
// viewport) comes from the last successful run.
const MIN_KEYS = [
  'fetch_ms', 'dcl_ms', 'dcl_total_ms', 'parse_ms', 'load_ms', 'load_wall_ms',
  'style_ms', 'layout_ms', 'first_paint_ms', 'paint_ms',
  'frame_p50_ms', 'frame_p95_ms', 'frame_max_ms', 'rss_mb', 'peak_rss_mb',
];
function mergeRuns(runs, viewport) {
  const ok = runs.filter((r) => !r.error);
  if (!ok.length) return { error: runs[runs.length - 1]?.error || 'no run', runs: runs.length };
  const row = { ...ok[ok.length - 1], runs: ok.length, repeats: runs.length, viewport: `${viewport.width}x${viewport.height}` };
  for (const key of MIN_KEYS) {
    const values = ok.map((r) => r[key]).filter((v) => typeof v === 'number');
    if (values.length) row[key] = Math.min(...values);
  }
  return row;
}

const report = {
  generatedAt: new Date().toISOString(),
  build: sha,
  method:
    'One fresh Veyra process per page through examples/perf_page. fetch_ms = navigation to document bytes; ' +
    'dcl_ms = bytes to DOMContentLoaded (engine); parse_ms = HTML tokenizer/tree builder; style_ms and layout_ms are ' +
    'cumulative across rebuilds; first_paint_ms = full viewport rasterisation; frame_* = per-frame timers + one 120 px ' +
    'wheel notch + repaint while bouncing top<->bottom, 48 frames. Scroll jank is frame_p95_ms.',
  settings: { wait_ms: WAIT, frames: FRAMES, repeat: REPEAT, set: SET, viewports: viewports.map((v) => `${v.width}x${v.height}`) },
  rows: [],
};

for (const site of sites) {
  for (const viewport of viewports) {
    process.stdout.write(`\n=== ${site.name} ${viewport.width}x${viewport.height} `);
    const runs = [];
    for (let i = 0; i < REPEAT; i++) runs.push(runPage(site, viewport));
    const row = { name: site.name, label: site.label, category: site.category, ...mergeRuns(runs, viewport) };
    if (row.error) console.log(`FAILED: ${row.error}`);
    else {
      console.log(
        `dcl ${row.dcl_total_ms}ms (fetch ${row.fetch_ms}, parse ${row.parse_ms}) ` +
        `style ${row.style_ms} + layout ${row.layout_ms}ms, paint ${row.first_paint_ms}ms, ` +
        `frame p95 ${row.frame_p95_ms}ms, ${row.peak_rss_mb}MB`,
      );
    }
    report.rows.push(row);
    // Partial results survive a killed sweep; the summary is rewritten too.
    fs.writeFileSync(path.join(OUT, 'report.json'), JSON.stringify(report, null, 2));
    writeMarkdown(report);
  }
}

function median(values) {
  const v = values.filter((n) => typeof n === 'number').sort((a, b) => a - b);
  if (!v.length) return null;
  const mid = Math.floor(v.length / 2);
  return v.length % 2 ? v[mid] : (v[mid - 1] + v[mid]) / 2;
}
function round(n) {
  return n == null ? '—' : Math.round(n * 10) / 10;
}

function writeMarkdown(r) {
  const ok = r.rows.filter((row) => !row.error);
  const byViewport = {};
  for (const row of ok) (byViewport[row.viewport] ||= []).push(row);
  const lines = [
    '# Veyra performance sweep',
    '',
    `Generated ${r.generatedAt} from build \`${r.build}\`. ${r.method}`,
    '',
    `Settings: wait ${r.settings.wait_ms} ms, ${r.settings.frames} scroll frames, ` +
      `${r.settings.repeat} run(s) per page (minimum kept), page set \`${r.settings.set}\`.`,
    '',
    '| viewport | pages | median DCL | median parse | median style+layout | median first paint | median frame p95 | median peak RSS |',
    '|---|---:|---:|---:|---:|---:|---:|---:|',
  ];
  for (const [viewport, rows] of Object.entries(byViewport)) {
    lines.push(
      `| ${viewport} | ${rows.length} | ${round(median(rows.map((x) => x.dcl_total_ms)))} ms | ` +
      `${round(median(rows.map((x) => x.parse_ms)))} ms | ` +
      `${round(median(rows.map((x) => x.style_ms + x.layout_ms)))} ms | ` +
      `${round(median(rows.map((x) => x.first_paint_ms)))} ms | ` +
      `${round(median(rows.map((x) => x.frame_p95_ms)))} ms | ` +
      `${round(median(rows.map((x) => x.peak_rss_mb)))} MB |`,
    );
  }
  lines.push(
    '',
    '| page | viewport | fetch | DCL | parse | style | layout | first paint | frame p50 | frame p95 | peak RSS | document | elements |',
    '|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|',
  );
  const sorted = [...ok].sort((a, b) => b.dcl_total_ms - a.dcl_total_ms);
  for (const row of sorted) {
    lines.push(
      `| ${row.name} | ${row.viewport} | ${round(row.fetch_ms)} | ${round(row.dcl_total_ms)} | ` +
      `${round(row.parse_ms)} | ${round(row.style_ms)} | ${round(row.layout_ms)} | ` +
      `${round(row.first_paint_ms)} | ${round(row.frame_p50_ms)} | ${round(row.frame_p95_ms)} | ` +
      `${round(row.peak_rss_mb)} | ${Math.round(row.document_height)} | ${row.elements} |`,
    );
  }
  for (const row of r.rows.filter((x) => x.error)) {
    lines.push('', `- **${row.name} ${row.viewport}**: ${row.error}`);
  }
  lines.push('', `JSON with every field: \`${path.join(OUT, 'report.json')}\`.`);
  fs.writeFileSync(path.join(OUT, 'report.md'), lines.join('\n') + '\n');
}

writeMarkdown(report);
console.log(`\nreport: ${path.join(OUT, 'report.json')}`);
