// Whole-document geometry classification for the real-page sweep.
//
//   node scripts/geometry_sweep.mjs --report=artifacts/realpages-text/report.json \
//     --out=artifacts/geometry-text
//
// For every stable capture in an existing sweep report this samples every
// element's client rect in Chromium and Veyra, matches them by child-index path,
// and assigns each *root* divergence (an off box whose parent is not off) to a
// geometry sub-class. It writes geometry.json / geometry.md with one dominant
// sub-class per capture and the per-class root counts.
//
// It uses the same `veyra eval` sampler shape as scripts/compare_tree.mjs.
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const hit = args.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.split('=').slice(1).join('=') : fallback;
};
const REPORT = flag('report', 'artifacts/realpages-text/report.json');
const OUT = flag('out', 'artifacts/geometry-text');
const WAIT = Number(flag('wait', 6000));
const ONLY = flag('only', '');
const MAX = Number(flag('max', 4000));
const MIN = Number(flag('min', 2));
if (!fs.existsSync(REPORT)) {
  console.error(`no sweep report at ${REPORT}`);
  process.exit(2);
}
const report = JSON.parse(fs.readFileSync(REPORT, 'utf8'));
const sites = report.sites.filter(
  (s) => s.name !== 'lite-cnn' && (!ONLY || ONLY.split(',').includes(s.name)),
);
fs.mkdirSync(OUT, { recursive: true });

const SAMPLER = `(function(){
  window.scrollTo(0, 0);
  const out = [];
  const rnd = (v) => Math.round(v * 10) / 10;
  const walk = (el, p) => {
    const kids = el.children;
    for (let i = 0; i < kids.length && out.length < ${MAX}; i++) {
      const c = kids[i];
      const cp = p === null ? '' + i : p + '/' + i;
      const r = c.getBoundingClientRect();
      const cs = getComputedStyle(c);
      out.push({
        p: cp,
        t: c.tagName.toLowerCase(),
        c: typeof c.className === 'string' ? c.className.slice(0, 60) : '',
        i: c.id || '',
        x: rnd(r.x), y: rnd(r.y), w: rnd(r.width), h: rnd(r.height),
        d: cs.display,
        pd: c.parentElement ? getComputedStyle(c.parentElement).display : '',
      });
      walk(c, cp);
    }
  };
  walk(document.body, null);
  return JSON.stringify({ url: location.href, count: document.querySelectorAll('body *').length, nodes: out });
})()`;

const UA =
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36';

const parentOf = (p) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '');
const indexOf = (p) => Number(p.slice(p.lastIndexOf('/') + 1));
const depth = (p) => p.split('/').length;
const label = (n) => `${n.t}${n.i ? '#' + n.i : ''}${n.c ? '.' + n.c.trim().split(/\\s+/).join('.') : ''}`;

function classifyRoot(root, byPathA, byPathB, tags) {
  const a = byPathA.get(root.path);
  const b = byPathB.get(root.path);
  if (!a || !b) return 'other';
  const d = root.d;
  const width = Math.abs(d.w) >= 1;
  const height = Math.abs(d.h) >= 1;
  const x = Math.abs(d.x) >= 1;
  const y = Math.abs(d.y) >= 1;
  let p = parentOf(root.path);
  let tablePath = null;
  while (p.length) {
    if (tags.get(p) === 'table') tablePath = p;
    p = parentOf(p);
  }
  const TABLE_PARTS = new Set(['table', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th', 'col', 'colgroup']);
  if (tablePath && TABLE_PARTS.has(a.t) && (width || x)) {
    // Column distribution is only a table-layout question when the table's own
    // width agrees. An auto table whose width changed is following its content
    // (often a text advance), not redistributing a fixed width.
    const ta = byPathA.get(tablePath);
    const tb = byPathB.get(tablePath);
    if (ta && tb && Math.abs(ta.w - tb.w) < 2) return 'table-column-width';
    return 'other';
  }
  const parent = byPathA.get(parentOf(root.path));
  const pd = parent ? parent.d : a.pd;
  if (/flex|grid/.test(pd) && (Math.abs(d.w) >= 2 || Math.abs(d.h) >= 2)) return 'flex-sizing';
  if (Math.abs(d.w) >= 2 && !height) return 'percentage-auto-width';
  if (y && !width && !height) {
    // A pure y shift with unchanged height is margin collapse when the gap to
    // the previous sibling also changed without that sibling moving or resizing.
    const sib = String(indexOf(root.path) - 1);
    const pp = parentOf(root.path);
    const prevPath = pp.length ? `${pp}/${sib}` : sib;
    const pa = byPathA.get(prevPath);
    const pb = byPathB.get(prevPath);
    if (pa && pb && Math.abs(pa.h - pb.h) < 1 && Math.abs(pa.y - pb.y) < 1) {
      const gapA = a.y - (pa.y + pa.h);
      const gapB = b.y - (pb.y + pb.h);
      if (Math.abs(gapA - gapB) >= 1) return 'margin-collapsing';
    }
    return 'vertical-offset';
  }
  return 'other';
}

const browser = await chromium.launch({ args: ['--no-sandbox', '--disable-gpu'] });
const captures = [];
for (const site of sites) {
  const vp = site.viewport.split('x').map(Number);
  const page = await browser.newPage({
    userAgent: UA,
    viewport: { width: vp[0], height: vp[1] },
    deviceScaleFactor: 1,
  });
  let theirs;
  try {
    await page.goto(site.url, { waitUntil: 'domcontentloaded', timeout: 60000 });
    await page.waitForTimeout(WAIT);
    theirs = JSON.parse(await page.evaluate(SAMPLER));
  } catch (e) {
    console.error(`skip ${site.name}@${site.viewport}: chromium ${e.message}`);
    await page.close();
    continue;
  }
  await page.close();
  let ours;
  try {
    const out = execFileSync(
      process.env.VEYRA_BIN || './target/release/veyra',
      ['eval', site.url, SAMPLER, '--wait', String(WAIT), '--width', String(vp[0]), '--height', String(vp[1])],
      { encoding: 'utf8', timeout: 270000, maxBuffer: 64 * 1024 * 1024 },
    );
    const line = out.split('\n').reverse().find((l) => l.startsWith('{"url"'));
    if (!line) throw new Error('no JSON result');
    ours = JSON.parse(line);
  } catch (e) {
    console.error(`skip ${site.name}@${site.viewport}: veyra ${e.message}`);
    continue;
  }
  const byA = new Map(theirs.nodes.map((n) => [n.p, n]));
  const byB = new Map(ours.nodes.map((n) => [n.p, n]));
  const tags = new Map(theirs.nodes.map((n) => [n.p, n.t]));
  let mismatched = 0;
  for (const [p, n] of byB) {
    const a = byA.get(p);
    if (a && a.t !== n.t) mismatched++;
  }
  if (mismatched > Math.max(3, theirs.nodes.length * 0.01)) {
    console.error(`skip ${site.name}@${site.viewport}: unstable DOM (${mismatched} tag mismatches)`);
    continue;
  }
  const off = [];
  const anyOff = [];
  for (const a of theirs.nodes) {
    const b = byB.get(a.p);
    if (!b) continue;
    // Table sections and empty inline markers can have no client rect in one
    // engine; that is not a column-width or sizing measurement.
    if (a.w === 0 || a.h === 0 || b.w === 0 || b.h === 0) continue;
    const d = { x: b.x - a.x, y: b.y - a.y, w: b.w - a.w, h: b.h - a.h };
    const worst = Math.max(Math.abs(d.x), Math.abs(d.y), Math.abs(d.w), Math.abs(d.h));
    if (worst >= 1) anyOff.push({ path: a.p });
    if (worst >= MIN) off.push({ path: a.p, el: label(a), d, worst, depth: depth(a.p) });
  }
  const offPaths = new Set(anyOff.map((e) => e.path));
  const roots = off
    .filter((e) => !offPaths.has(parentOf(e.path)))
    .sort((a, b) => a.depth - b.depth || b.worst - a.worst);
  const counts = {};
  for (const root of roots) {
    const name = classifyRoot(root, byA, byB, tags);
    counts[name] = (counts[name] || 0) + 1;
    root.class = name;
  }
  let dominant = 'other';
  let best = -1;
  for (const [name, n] of Object.entries(counts)) {
    if (n > best) {
      best = n;
      dominant = name;
    }
  }
  captures.push({
    name: site.name,
    viewport: site.viewport,
    url: site.url,
    counts,
    dominant,
    offElements: off.length,
    rootCount: roots.length,
    roots: roots.map((r) => ({
      path: r.path,
      el: r.el,
      class: r.class,
      d: r.d,
      worst: r.worst,
    })),
  });
  console.error(
    `${site.name}@${site.viewport}: ${dominant} roots=${roots.length} off=${off.length} ${JSON.stringify(counts)}`,
  );
}
await browser.close();

const classes = [
  'vertical-offset',
  'table-column-width',
  'flex-sizing',
  'percentage-auto-width',
  'margin-collapsing',
  'other',
];
const ranking = classes.map((name) => ({
  name,
  pages: captures.filter((c) => c.dominant === name).length,
  captures: captures.filter((c) => c.dominant === name).map((c) => `${c.name}@${c.viewport.split('x')[0]}`),
}));
ranking.sort((a, b) => b.pages - a.pages || a.name.localeCompare(b.name));
const out = {
  generatedAt: new Date().toISOString(),
  method:
    `Every matched element by child-index path; off >=${MIN}px. A root is an off element whose parent is not off. Table column width: width/x difference inside a table whose own width matches within 2px. Flex sizing: >=2px width/height difference under a flex/grid parent. Percentage/auto width: >=2px width-only difference elsewhere. Margin collapsing: pure y shift whose previous-sibling gap changed. Otherwise vertical offset or other. One dominant class per capture by root count.`,
  captures,
  ranking,
};
fs.writeFileSync(path.join(OUT, 'geometry.json'), JSON.stringify(out, null, 2));
fs.writeFileSync(
  path.join(OUT, 'geometry.md'),
  [
    '# Real-page geometry classification',
    '',
    `Generated ${out.generatedAt} from ${captures.length} stable captures.`,
    '',
    out.method,
    '',
    '## Ranking',
    '',
    '| sub-class | pages | pages hit |',
    '|---|---:|---|',
    ...ranking.map(
      (r) =>
        `| ${r.name} | ${r.pages} | ${r.captures.slice(0, 10).join(', ')}${r.captures.length > 10 ? ` … (+${r.captures.length - 10})` : ''} |`,
    ),
    '',
    '## Captures',
    '',
    '| page | viewport | dominant | roots | off elements | counts |',
    '|---|---|---|---:|---:|---|',
    ...captures.map(
      (c) =>
        `| ${c.name} | ${c.viewport} | ${c.dominant} | ${c.rootCount} | ${c.offElements} | ${Object.entries(c.counts).map(([k, v]) => `${k}=${v}`).join(', ')} |`,
    ),
    '',
  ].join('\n'),
);
console.log(`wrote ${path.join(OUT, 'geometry.json')} (${captures.length} captures)`);
for (const r of ranking) console.log(`  ${r.name}: ${r.pages} pages`);
