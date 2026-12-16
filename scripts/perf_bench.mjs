// The repeatable performance benchmark.
//
// Unlike `perf_sweep.mjs` (31 live pages, network noise, a handful of
// seconds of page time each), this runs a fixed set of local pages that the
// script itself generates, plus the existing testsite. Same bytes every run,
// same engine build, so two runs differ only in the engine.
//
//   node scripts/perf_bench.mjs                          # print a table
//   node scripts/perf_bench.mjs --repeat=3               # minimum of 3 runs
//   node scripts/perf_bench.mjs --baseline=perf/baseline.json
//   node scripts/perf_bench.mjs --write-baseline         # replace the baseline
//
// Metrics per page (all from the engine's own timings, one fresh process):
//   wall_ms                active work: load + settle work + first paint + scroll
//   wait_wall_ms           the settle wait window (fixed sleep), reported apart
//   work_cpu_ms            engine-thread CPU of active work
//   style/layout_cpu_ms    CPU of style and layout phases
//   paint_cpu_ms           CPU of rasterisation, first_paint_cpu_ms and scroll_paint_cpu_ms split
//   cpu_cost_ms            alias of work_cpu_ms
//   nav_to_first_paint_ms  navigation start -> load finish -> first raster
//   parse_ms               HTML tokenizer + tree builder ("DOM build")
//   style_ms               cumulative cascade/computed style across rebuilds
//   layout_ms              cumulative layout across rebuilds
//   first_paint_ms         first full-viewport raster
//   script_ms              script evaluation + DOMContentLoaded + event pump
//   frame_p95_ms           scroll frames: timers + 120 px wheel + repaint
//   peak_rss_mb            peak resident set size
//
// Each metric reports the minimum, the median and the spread (max-min) over
// the kept runs. The minimum is the least noise-contaminated number on a
// shared machine; the median plus the spread decides a win.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};
const has = (name) => args.includes(`--${name}`);

// Runs per page. The first WARMUP runs are thrown away: the first process of
// a page pays for the file cache and for the engine's own startup writes, and
// on this shared VM one run can land while another tenant is busy.
const RUNS = Math.max(1, Number(flag('runs', flag('repeat', 18))));
const WARMUP = Math.max(0, Number(flag('warmup', 3)));
// Pause between builds in an A/B page, so the next build starts from a
// quieter machine. Milliseconds; 0 disables it.
const COOLDOWN = Math.max(0, Number(flag('cooldown', 400)));
const load1 = () => Math.round(os.loadavg()[0] * 100) / 100;
// Two builds, run alternately, so machine noise hits both equally:
//   --ab=target/release/examples/perf_page,/tmp/old/perf_page
const AB = flag('ab', '')
  .split(',')
  .map((v) => v.trim())
  .filter(Boolean);
const VIEWPORT = flag('viewport', '1024x768');
const [WIDTH, HEIGHT] = VIEWPORT.split('x').map(Number);
// Big sample by default: a 12 s timed loop plus 200 scroll frames per run,
// with 21 samples a side and the first 3 dropped.  The work per sample must
// dwarf the host's timing noise for small engine wins to show up.
const WAIT = Number(flag('wait', 12000));
const FRAMES = Number(flag('frames', 200));
const ONLY = flag('only', '');
const OUT = flag('out', 'artifacts/perf/bench');
const BASELINE = flag('baseline', 'perf/baseline.json');
const WRITE = has('write-baseline');
const BIN = flag('bin', path.join('target', 'release', 'examples', 'perf_page'));
const TESTSITE_PORT = Number(flag('testsite-port', 7013));
const SERVE_LOG = process.env.PERF_SERVE_LOG === '1';

// Kept in the report for diagnosis, not compared in the table.
const DIAG = [
  'rebuilds', 'paints', 'damage_paints', 'dcl_ms', 'fetch_ms', 'load_ms', 'evloop_ms',
  'process_wall_ms', 'load_wall_ms', 'settle_work_wall_ms', 'scroll_wall_ms',
  'wait_sleep_ms', 'waited_cpu_ms', 'waited_proc_cpu_ms', 'load_cpu_ms',
  'settle_work_cpu_ms', 'scroll_cpu_ms', 'cpu_load_ms', 'cpu_scroll_ms',
  'cpu_total_ms', 'proc_user_ms', 'proc_sys_ms', 'paint_ms',
];

const METRICS = [
  // wall_ms is active work: load + active settle work + first paint + the
  // timed scroll/paint sequence. The fixed settling sleep is wait_wall_ms.
  // work_cpu_ms is the engine-thread CPU of that active work; proc_cpu_ms is
  // process user+system CPU with the wait window subtracted. Per-phase CPU
  // (style, layout, first paint, scroll paint) is what isolates a cache.
  'work_wall_ms',
  'wait_wall_ms',
  'work_cpu_ms',
  'proc_cpu_ms',
  'style_cpu_ms',
  'layout_cpu_ms',
  'first_paint_cpu_ms',
  'scroll_paint_cpu_ms',
  'paint_cpu_ms',
  'cpu_cost_ms',
  'nav_to_first_paint_ms',
  'parse_ms',
  'style_ms',
  'layout_ms',
  'first_paint_ms',
  'script_ms',
  'frame_p95_ms',
  'peak_rss_mb',
];

const AB_METRICS = [
  'work_wall_ms', 'wait_wall_ms', 'work_cpu_ms', 'proc_cpu_ms',
  'style_cpu_ms', 'layout_cpu_ms', 'first_paint_cpu_ms', 'scroll_paint_cpu_ms',
  'paint_cpu_ms', 'cpu_cost_ms', 'nav_to_first_paint_ms', 'first_paint_ms',
  'style_ms', 'layout_ms', 'frame_p95_ms',
];

// --- deterministic page generator ------------------------------------------

// mulberry32: same seed, same words, every run on every machine.
function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const WORDS = (
  'layout paint engine cascade selector tokenizer paragraph margin border shadow ' +
  'font glyph advance line box block inline flex grid table column cell text run ' +
  'cache rebuild damage frame scroll viewport memory allocation string node tree'
).split(' ');

function sentence(r, n) {
  const out = [];
  for (let i = 0; i < n; i++) out.push(WORDS[Math.floor(r() * WORDS.length)]);
  // A capital and a full stop, so the line breaker sees real sentences.
  out[0] = out[0][0].toUpperCase() + out[0].slice(1);
  return `${out.join(' ')}.`;
}

const PAGES = {
  // Long prose with inline markup: line breaking, shaping and cascade on text.
  'text-heavy': () => {
    const r = rng(11);
    const body = [];
    for (let i = 0; i < 900; i++) {
      body.push(
        `<p class="para">${sentence(r, 28)} <em>${sentence(r, 8)}</em> ` +
          `${sentence(r, 18)} <a href="#x${i}"><code>${sentence(r, 3)}</code></a> ${sentence(r, 14)}</p>`,
      );
      if (i % 40 === 0) body.push(`<h2 id="h${i}">Section ${i}</h2>`);
    }
    return `<!doctype html><html><head><meta charset="utf-8"><title>text-heavy</title>
<style>
  body { margin: 0; font: 16px/1.5 sans-serif; color: #222; }
  main { width: 720px; margin: 0 auto; padding: 24px; }
  p.para { margin: 0 0 12px; }
  em { font-style: italic; }
  code { font-family: monospace; background: #f4f4f4; padding: 1px 3px; }
  a { color: #0645ad; }
  h2 { font-size: 22px; margin: 24px 0 12px; }
</style></head><body><main>${body.join('\n')}</main></body></html>`;
  },

  // A long article: many paragraphs with inline runs, fixed text width and no
  // script. Scrolling changes only the viewport, so paint and layout caches
  // get a fair chance to reuse their work here.
  'article': () => {
    const r = rng(41);
    const parts = [];
    for (let i = 0; i < 320; i++) {
      if (i % 20 === 0) parts.push(`<h2 id="s${i}">Section ${i / 20 + 1}: ${sentence(r, 4)}</h2>`);
      parts.push(
        `<p>${sentence(r, 18)} <em>${sentence(r, 7)}</em> ${sentence(r, 13)} ` +
          `<a href="#note-${i}">${sentence(r, 5)}</a> ${sentence(r, 12)} ` +
          `<strong>${sentence(r, 6)}</strong> ${sentence(r, 11)}</p>`,
      );
      if (i % 31 === 0) parts.push(`<blockquote><p>${sentence(r, 12)} <em>${sentence(r, 5)}</em>.</p></blockquote>`);
    }
    return `<!doctype html><html><head><meta charset="utf-8"><title>article</title>
<style>
  body { margin: 0; font: 17px/1.55 sans-serif; color: #222; background: #fff; }
  article { width: 720px; margin: 0 auto; padding: 32px 0 96px; }
  h2 { font-size: 24px; margin: 28px 0 12px; }
  p { margin: 0 0 14px; }
  em { font-style: italic; }
  strong { font-weight: 700; }
  a { color: #0645ad; text-decoration: underline; }
  blockquote { margin: 16px 0; padding: 4px 16px; border-left: 3px solid #ccc; color: #444; }
  blockquote p { margin: 0; }
</style></head><body><article>${parts.join('\n')}</article></body></html>`;
  },

  // Table layout: automatic columns over a wide grid, the slowest layout path.
  'table-large': () => {
    const r = rng(23);
    const rows = [];
    for (let i = 0; i < 700; i++) {
      const cells = [];
      for (let c = 0; c < 7; c++) {
        const wide = c === 2 || c === 5;
        cells.push(`<td>${wide ? sentence(r, 6) : Math.floor(r() * 100000)}</td>`);
      }
      rows.push(`<tr class="${i % 2 ? 'odd' : 'even'}">${cells.join('')}</tr>`);
    }
    const head = ['id', 'code', 'description', 'count', 'ratio', 'notes', 'status']
      .map((h) => `<th>${h}</th>`)
      .join('');
    return `<!doctype html><html><head><meta charset="utf-8"><title>table-large</title>
<style>
  body { margin: 0; font: 14px/1.4 sans-serif; }
  table { border-collapse: collapse; width: 960px; margin: 16px auto; }
  th, td { border: 1px solid #ccc; padding: 4px 8px; text-align: left; }
  th { background: #eee; }
  tr.odd { background: #fafafa; }
</style></head><body>
<table><thead><tr>${head}</tr></thead><tbody>${rows.join('\n')}</tbody></table>
</body></html>`;
  },

  // Many elements and many rules: selector matching and per-node style cost.
  'dom-large': () => {
    const rules = [];
    for (let i = 0; i < 400; i++) {
      rules.push(`.item.c${i % 40} span.k${i % 20} { padding-left: ${i % 3}px; }`);
      rules.push(`section.block-${i % 50} .item:nth-child(${i % 7 === 0 ? 'odd' : 'even'}) { color: #${(i * 7919 % 0xffffff).toString(16).padStart(6, '0')}; }`);
    }
    const items = [];
    for (let i = 0; i < 4000; i++) {
      items.push(
        `<div class="item c${i % 40}"><span class="k${i % 20}">row ${i}</span>` +
          `<b>${i * 3 % 997}</b></div>`,
      );
    }
    return `<!doctype html><html><head><meta charset="utf-8"><title>dom-large</title>
<style>
  body { margin: 0; font: 13px/1.4 sans-serif; }
  main { display: flex; flex-wrap: wrap; width: 1000px; margin: 0 auto; }
  .item { width: 190px; margin: 2px; border: 1px solid #ddd; }
  ${rules.join('\n  ')}
</style></head><body><main>${items.join('')}</main></body></html>`;
  },

  // Paint cost: radii, shadows, gradients and a repeated raster image.
  'paint-heavy': () => {
    const r = rng(37);
    const cards = [];
    for (let i = 0; i < 900; i++) {
      const hue = Math.floor(r() * 360);
      cards.push(
        `<div class="card" style="--h:${hue}"><img src="logo.svg" alt="" width="16" height="16">` +
          `<h3>${sentence(r, 3)}</h3><p>${sentence(r, 10)}</p></div>`,
      );
    }
    return `<!doctype html><html><head><meta charset="utf-8"><title>paint-heavy</title>
<style>
  body { margin: 0; font: 14px/1.4 sans-serif; background: #20242c; }
  main { display: flex; flex-wrap: wrap; width: 1000px; margin: 0 auto; padding: 8px; }
  .card { width: 300px; margin: 8px; padding: 12px; border-radius: 10px;
          background: linear-gradient(140deg, hsl(var(--h), 60%, 92%), hsl(var(--h), 55%, 74%));
          box-shadow: 0 4px 12px rgba(0,0,0,0.45); }
  .card h3 { margin: 6px 0; font-size: 16px; }
  .card img { border-radius: 4px; float: right; }
</style></head><body><main>${cards.join('')}</main></body></html>`;
  },

  // Script + incremental layout: a page that mutates the DOM after load, so
  // script time, restyle and damage rectangles are all exercised.
  'script-mutate': () => `<!doctype html><html><head><meta charset="utf-8"><title>script-mutate</title>
<style>
  body { margin: 0; font: 14px/1.4 sans-serif; }
  ul { width: 800px; margin: 8px auto; padding: 0; list-style: none; }
  li { border: 1px solid #ddd; padding: 3px 6px; margin: 2px 0; }
  li.hot { background: #ffe9b0; border-color: #c90; }
</style></head><body>
<ul id="list"></ul>
<script>
  const list = document.getElementById('list');
  const frag = document.createDocumentFragment();
  for (let i = 0; i < 1200; i++) {
    const li = document.createElement('li');
    li.textContent = 'item ' + i;
    li.setAttribute('data-i', String(i));
    frag.appendChild(li);
  }
  list.appendChild(frag);
  const all = list.children;
  for (let round = 0; round < 3; round++) {
    for (let i = 0; i < all.length; i += 3) all[i].className = 'hot';
  }
</script>
</body></html>`,
};

// --- servers ---------------------------------------------------------------

function serve(pages, port) {
  const server = http.createServer((req, res) => {
    const name = (req.url || '/').split('?')[0].replace(/^\//, '') || 'index';
    const body = pages[name];
    if (SERVE_LOG) console.error(`REQ ${req.url} -> ${name} ${body ? body.length : 'MISS'}`);
    if (!body) {
      res.writeHead(404, { 'content-type': 'text/plain' });
      res.end('not found');
      return;
    }
    res.writeHead(200, {
      'content-type': name.endsWith('.svg') ? 'image/svg+xml' : 'text/html; charset=utf-8',
      'content-length': Buffer.byteLength(body),
    });
    res.end(body);
  });
  return new Promise((resolve) => server.listen(port, '127.0.0.1', () => resolve(server)));
}

async function waitFor(url, tries = 40) {
  for (let i = 0; i < tries; i++) {
    const ok = await new Promise((resolve) => {
      const req = http.get(url, (res) => {
        res.resume();
        resolve(true);
      });
      req.on('error', () => resolve(false));
      req.setTimeout(1000, () => {
        req.destroy();
        resolve(false);
      });
    });
    if (ok) return true;
    await new Promise((r) => setTimeout(r, 150));
  }
  return false;
}

// --- run one page ----------------------------------------------------------

// Async on purpose: the benchmark's own page server runs inside this Node
// process, and a synchronous spawn would block the event loop so the engine's
// request could never be answered (it timed out after 25 s instead).
function runOnce(url, bin = BIN) {
  return new Promise((resolve) => {
    const started = process.hrtime.bigint();
    const child = spawn(
      bin,
      [url, `--width=${WIDTH}`, `--height=${HEIGHT}`, `--wait=${WAIT}`, `--frames=${FRAMES}`],
      { stdio: ['ignore', 'pipe', 'pipe'] },
    );
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => child.kill('SIGKILL'), 300000);
    child.stdout.on('data', (d) => (stdout += d));
    child.stderr.on('data', (d) => (stderr += d));
    child.on('close', (code) => {
      clearTimeout(timer);
      const process_wall_ms = Math.round(Number(process.hrtime.bigint() - started) / 1e6 * 10) / 10;
      const line = stdout.split('\n').find((l) => l.startsWith('PERF '));
      if (!line) {
        resolve({ error: stderr.split('\n').filter(Boolean).slice(-1)[0] || `exit ${code}`, process_wall_ms });
        return;
      }
      try {
        // Keep the child's wall_ms (active work); the outer spawn time,
        // including startup and the wait, is recorded separately.
        resolve({ ...JSON.parse(line.slice(5)), process_wall_ms });
      } catch (e) {
        resolve({ error: `bad json: ${e}`, process_wall_ms });
      }
    });
  });
}

const round = (n) => (n == null ? null : Math.round(n * 10) / 10);
const median = (v) => {
  if (!v.length) return null;
  const s = [...v].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
};

function summarise(all) {
  const runs = all.slice(Math.min(WARMUP, Math.max(0, all.length - 1)));
  const ok = runs.filter((r) => !r.error);
  if (!ok.length) return { error: runs[runs.length - 1]?.error || 'no run' };
  const row = { runs: ok.length, elements: ok[0].elements, document_height: ok[0].document_height };
  row.spread = {};
  for (const key of [...METRICS, ...DIAG]) {
    const values = ok.map((r) => r[key]).filter((v) => typeof v === 'number');
    if (!values.length) continue;
    // The median is the number to compare: one slow run cannot move it, the
    // spread says how far the kept runs were from each other, and the minimum
    // is the least noise-contaminated value.
    row[key] = round(median(values));
    row[`${key}_min`] = round(Math.min(...values));
    row[`${key}_max`] = round(Math.max(...values));
    row.spread[key] = round(Math.max(...values) - Math.min(...values));
  }
  const loads = ok.map((r) => r.loadavg).filter((v) => typeof v === 'number');
  if (loads.length) {
    row.load_median = Math.round(median(loads) * 100) / 100;
    row.load_max = Math.round(Math.max(...loads) * 100) / 100;
  }
  // One whole-page CPU number: user+system time from /proc/self/stat when the
  // child reports it, otherwise the older schedstat reading. Copy min/spread
  // so the A/B table has data for this alias too.
  for (const [alias, src] of [['cpu_cost_ms', 'work_cpu_ms'], ['cpu_cost_ms', 'proc_cpu_ms'], ['cpu_cost_ms', 'cpu_total_ms']]) {
    if (typeof row[alias] === 'number') break;
    if (typeof row[src] === 'number') {
      row[alias] = row[src];
      row[`${alias}_min`] = row[`${src}_min`];
      row[`${alias}_max`] = row[`${src}_max`];
      row.spread[alias] = row.spread[src];
      break;
    }
  }
  return row;
}

// --- main ------------------------------------------------------------------

const generated = { 'logo.svg': fs.readFileSync('testsite/public/logo.svg', 'utf8') };
for (const [name, make] of Object.entries(PAGES)) generated[name] = make();

fs.mkdirSync(OUT, { recursive: true });
if (has('dump-pages')) {
  // Keep a copy of the exact bytes a run measured, for inspecting a page.
  const dir = flag('dump-dir', 'artifacts/perf-pages');
  fs.mkdirSync(dir, { recursive: true });
  for (const [name, body] of Object.entries(generated)) {
    fs.writeFileSync(path.join(dir, name.endsWith('.svg') ? name : `${name}.html`), body);
  }
  console.log(`pages written to ${dir}`);
  process.exit(0);
}
// Port 0: let the OS pick a free port. A fixed port can collide with another
// chat's server on this shared VM.
const server = await serve(generated, Number(flag('port', 0)));
const port = server.address().port;
if (has('serve-only')) {
  console.log(`http://127.0.0.1:${port}/text-heavy`);
  await new Promise(() => {});
}

// The testsite is part of the corpus: it is the one page every other suite
// already measures, so a perf number and a 161/161 result describe it too.
const testsite = spawn('node', ['testsite/server.js'], {
  env: { ...process.env, SERVER_PORT: String(TESTSITE_PORT) },
  stdio: 'ignore',
});
const testsiteUp = await waitFor(`http://127.0.0.1:${TESTSITE_PORT}/`);

const corpus = [
  ...(testsiteUp
    ? [{ name: 'testsite', url: `http://127.0.0.1:${TESTSITE_PORT}/` }]
    : [{ name: 'testsite', error: 'testsite server did not start' }]),
  ...Object.keys(PAGES).map((name) => ({ name, url: `http://127.0.0.1:${port}/${name}` })),
].filter((p) => !ONLY || ONLY.split(',').includes(p.name));

const sha = (() => {
  const head = spawnSync('git', ['rev-parse', '--short', 'HEAD'], { encoding: 'utf8' }).stdout.trim();
  const dirty = spawnSync('git', ['status', '--porcelain'], { encoding: 'utf8' }).stdout.trim() !== '';
  return dirty ? `${head}-dirty` : head;
})();

const report = {
  generatedAt: new Date().toISOString(),
  build: sha,
  viewport: `${WIDTH}x${HEIGHT}`,
  settings: {
    runs: RUNS,
    warmup: WARMUP,
    cooldown_ms: COOLDOWN,
    ab: AB,
    wait_ms: WAIT,
    frames: FRAMES,
    env: Object.fromEntries(
      Object.entries(process.env).filter(([k]) => k.startsWith('VEYRA_')),
    ),
  },
  method:
    'Local deterministic pages (plus the testsite) through examples/perf_page, one fresh process per run, ' +
    'minimum of each timing over the runs kept with median and spread beside it (the first warmup run of ' +
    'each page is dropped, and a delta counts only when the medians separate by more than the larger spread). ' +
    'wall_ms (work) = load + active settle work + first paint + timed scroll/paint sequence, excluding the ' +
    'fixed settling sleep; wait_wall_ms = the settle wait window reported on its own. work_cpu_ms = ' +
    'CLOCK_THREAD_CPUTIME_ID CPU of active work; style_cpu_ms/layout_cpu_ms = CPU of those phases across ' +
    'rebuilds; paint_cpu_ms = all rasterisation CPU, split into first_paint_cpu_ms and scroll_paint_cpu_ms; ' +
    'proc_cpu_ms = process user+system CPU from /proc/self/stat with the wait window subtracted; ' +
    'process_wall_ms = outer spawn wall time including startup; nav_to_first_paint_ms = navigation start to ' +
    'load finish plus first raster; parse_ms = HTML parse; style_ms/layout_ms = cumulative across rebuilds; ' +
    'script_ms = script evaluation + DOMContentLoaded + event pump; frame_p95_ms = the scroll frames of ' +
    'timers + one 120 px wheel notch + repaint; peak_rss_mb = VmHWM.',
  rows: [],
};

for (const page of corpus) {
  process.stdout.write(`\n=== ${page.name} `);
  if (page.error) {
    console.log(`SKIP: ${page.error}`);
    report.rows.push({ name: page.name, error: page.error });
    continue;
  }
  const runs = [];
  const abRuns = AB.length === 2 ? [[], []] : null;
  const total = RUNS + WARMUP;
  for (let i = 0; i < total; i++) {
    if (abRuns) {
      // Alternate the two builds run by run so both see the same machine.
      abRuns[0].push({ ...(await runOnce(page.url, AB[0])), loadavg: load1() });
      if (COOLDOWN) await new Promise((r) => setTimeout(r, COOLDOWN));
      abRuns[1].push({ ...(await runOnce(page.url, AB[1])), loadavg: load1() });
      if (COOLDOWN) await new Promise((r) => setTimeout(r, COOLDOWN));
    } else {
      runs.push({ ...(await runOnce(page.url)), loadavg: load1() });
    }
  }
  if (abRuns) {
    const [a, b] = abRuns.map((r) => summarise(r));
    report.rows.push({ name: page.name, url: page.url, ...a });
    report.ab = report.ab || { a: AB[0], b: AB[1], rows: [] };
    report.ab.rows.push({ name: page.name, a, b });
    const stat = (row, key) => (typeof row[key] === 'number'
      ? `${row[`${key}_min`] ?? row[key]}/${row[key]}±${row.spread?.[key] ?? '?'}`
      : '—');
    const line = (row) =>
      `wall ${stat(row, 'work_wall_ms')} / wait ${stat(row, 'wait_wall_ms')} / ` +
      `cpu ${stat(row, 'work_cpu_ms')} (proc ${stat(row, 'proc_cpu_ms')}) / ` +
      `style ${stat(row, 'style_cpu_ms')} / layout ${stat(row, 'layout_cpu_ms')} / ` +
      `paint ${stat(row, 'paint_cpu_ms')} (first ${stat(row, 'first_paint_cpu_ms')}, ` +
      `scroll ${stat(row, 'scroll_paint_cpu_ms')})`;
    console.log(
      `min/median±spread  A ${line(a)} (load ${a.load_median ?? '?'})  ` +
        `B ${line(b)} (load ${b.load_median ?? '?'})`,
    );
    fs.writeFileSync(path.join(OUT, 'bench.json'), JSON.stringify(report, null, 2));
    continue;
  }
  const row = { name: page.name, url: page.url, ...summarise(runs) };
  report.rows.push(row);
  if (row.error) console.log(`FAILED: ${row.error}`);
  else {
    console.log(
      `work wall ${row.work_wall_ms}ms (wait ${row.wait_wall_ms}ms), work_cpu ${row.work_cpu_ms}ms ` +
        `(proc ${row.proc_cpu_ms}ms), style_cpu ${row.style_cpu_ms}ms, layout_cpu ${row.layout_cpu_ms}ms, ` +
        `paint_cpu ${row.paint_cpu_ms}ms (first ${row.first_paint_cpu_ms}, scroll ${row.scroll_paint_cpu_ms}), ` +
        `frame p95 ${row.frame_p95_ms}ms, ${row.peak_rss_mb}MB, ${row.elements} elements`,
    );
  }
  fs.writeFileSync(path.join(OUT, 'bench.json'), JSON.stringify(report, null, 2));
}

fs.writeFileSync(path.join(OUT, 'bench.json'), JSON.stringify(report, null, 2));
server.close();
testsite.kill();

// --- compare / write -------------------------------------------------------

function loadBaseline() {
  if (!fs.existsSync(BASELINE)) return null;
  return JSON.parse(fs.readFileSync(BASELINE, 'utf8'));
}

const lines = [];
lines.push('# Veyra performance benchmark', '');
lines.push(`Generated ${report.generatedAt} from build \`${report.build}\`, viewport ${report.viewport}.`);
lines.push(`Settings: ${RUNS} run(s) per page plus ${WARMUP} warmup (min / median / spread shown), ${COOLDOWN} ms cooldown between A/B builds, wait ${WAIT} ms, ${FRAMES} scroll frames.`);
if (Object.keys(report.settings.env).length) {
  lines.push(`Engine environment: ${Object.entries(report.settings.env).map(([k, v]) => `\`${k}=${v}\``).join(', ')}.`);
}
lines.push('', report.method, '');

const byName = new Map(report.rows.filter((r) => !r.error).map((r) => [r.name, r]));
const base = loadBaseline();
const header = ['page', ...METRICS.map((m) => m
  .replace('work_wall_ms', 'work_wall').replace('wait_wall_ms', 'wait')
  .replace('_ms', '').replace('_mb', ''))];
lines.push(`| ${header.join(' | ')} |`, `|${header.map(() => '---').join('|')}|`);
const sorted = [...byName.values()].sort((a, b) => b.nav_to_first_paint_ms - a.nav_to_first_paint_ms);
for (const row of sorted) {
  lines.push(`| ${row.name} | ${METRICS.map((m) => row[m] ?? '—').join(' | ')} |`);
}

lines.push(
  '', '## Diagnostics', '',
  '| page | wait wall | wait CPU | load wall | scroll wall | rebuilds | paints | damage paints | DCL | event loop |',
  '|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|',
);
for (const row of sorted) {
  lines.push(
    `| ${row.name} | ${row.wait_wall_ms ?? '—'} | ${row.waited_cpu_ms ?? '—'} | ` +
      `${row.load_wall_ms ?? '—'} | ${row.scroll_wall_ms ?? '—'} | ${row.rebuilds ?? '—'} | ` +
      `${row.paints ?? '—'} | ${row.damage_paints ?? '—'} | ${row.dcl_ms ?? '—'} | ${row.evloop_ms ?? '—'} |`,
  );
}

if (base) {
  const b = new Map(base.rows.filter((r) => !r.error).map((r) => [r.name, r]));
  lines.push('', '## Change against the baseline', '');
  lines.push(`Baseline build \`${base.build}\` from ${base.generatedAt}.`);
  lines.push('', 'Values are medians. A delta is called a change only when it is larger than the spread of that metric over the kept runs.');
  lines.push('', `| page | metric | baseline | now | delta | spread |`, `|---|---|---:|---:|---:|---:|`);
  for (const row of sorted) {
    const old = b.get(row.name);
    if (!old) continue;
    for (const m of METRICS) {
      if (typeof row[m] !== 'number' || typeof old[m] !== 'number') continue;
      const delta = row[m] - old[m];
      const pct = old[m] ? (delta / old[m]) * 100 : 0;
      const hasSpread =
        typeof row.spread?.[m] === 'number' && typeof old.spread?.[m] === 'number';
      const spread = hasSpread ? Math.max(row.spread[m], old.spread[m]) : null;
      const significant = hasSpread && Math.abs(delta) > spread;
      lines.push(
        `| ${row.name} | ${m} | ${old[m]} | ${row[m]} | ${significant ? '' : '~'}` +
          `${delta > 0 ? '+' : ''}${round(delta)} (${pct > 0 ? '+' : ''}${round(pct)}%) | ${hasSpread ? round(spread) : '—'} |`,
      );
    }
  }
}

if (report.ab) {
  // Two builds, alternating: a win needs the medians to separate by more than
  // the larger spread of the two.
  lines.push('', '## A/B over two builds', '');
  lines.push(`A \`${report.ab.a}\`, B \`${report.ab.b}\`, alternating run by run, ${report.settings.cooldown_ms} ms cooldown between builds. Each cell shows min / median / spread; the minimum is the headline and a verdict needs the medians to separate by more than the larger spread.`);
  lines.push(`Machine load average (1 min) during each page: ` +
    report.ab.rows.map((r) => `${r.name} A ${r.a.load_median ?? '?'} / B ${r.b.load_median ?? '?'}`).join('; ') + '.');
  lines.push('', '| page | metric | A min | A median | A spread | B min | B median | B spread | verdict |');
  lines.push('|---|---|---:|---:|---:|---:|---:|---:|---|');
  for (const r of report.ab.rows) {
    if (r.a.error || r.b.error) continue;
    for (const m of AB_METRICS) {
      if (typeof r.a[m] !== 'number' || typeof r.b[m] !== 'number') continue;
      const hasSpread =
        typeof r.a.spread?.[m] === 'number' && typeof r.b.spread?.[m] === 'number';
      let verdict = 'no data';
      if (hasSpread) {
        const spread = Math.max(r.a.spread[m], r.b.spread[m]);
        const delta = r.b[m] - r.a[m];
        verdict = Math.abs(delta) > spread ? (delta < 0 ? 'B faster' : 'A faster') : 'same';
      }
      const fmt = (row) => (typeof row.spread?.[m] === 'number' ? row[`${m}_min`] ?? row[m] : '—');
      const fmtSpread = (row) => (typeof row.spread?.[m] === 'number' ? row.spread[m] : '—');
      lines.push(
        `| ${r.name} | ${m} | ${fmt(r.a)} | ${r.a[m]} | ${fmtSpread(r.a)} | ` +
          `${fmt(r.b)} | ${r.b[m]} | ${fmtSpread(r.b)} | ${verdict} |`,
      );
    }
  }
}

const totals = {
  nav_to_first_paint_ms: sorted.reduce((a, r) => a + (r.nav_to_first_paint_ms || 0), 0),
  parse_ms: sorted.reduce((a, r) => a + (r.parse_ms || 0), 0),
  style_ms: sorted.reduce((a, r) => a + (r.style_ms || 0), 0),
  layout_ms: sorted.reduce((a, r) => a + (r.layout_ms || 0), 0),
  first_paint_ms: sorted.reduce((a, r) => a + (r.first_paint_ms || 0), 0),
  script_ms: sorted.reduce((a, r) => a + (r.script_ms || 0), 0),
};
lines.push('', '## Totals over the corpus', '');
lines.push(Object.entries(totals).map(([k, v]) => `${k} **${round(v)}**`).join(' · '));

fs.writeFileSync(path.join(OUT, 'bench.md'), lines.join('\n') + '\n');
console.log(`\n${lines.slice(lines.indexOf('## Totals over the corpus')).join('\n')}`);
console.log(`\nreport: ${path.join(OUT, 'bench.md')}`);

if (WRITE) {
  fs.mkdirSync(path.dirname(BASELINE), { recursive: true });
  fs.writeFileSync(BASELINE, JSON.stringify(report, null, 2));
  const md = lines.join('\n') + '\n';
  fs.writeFileSync(BASELINE.replace(/\.json$/, '.md'), md);
  console.log(`baseline written: ${BASELINE}`);
}
