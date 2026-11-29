// Compare real sites in Playwright Chromium vs the release veyra binary.
// Run: node scripts/compare_sites.mjs
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

const SITES = [
  { name: 'example', url: 'https://example.com/' },
  { name: 'youtube', url: 'https://www.youtube.com/' },
];
const SELECTORS = ['body', 'h1', 'main', 'ytd-app', '#page-manager', 'ytd-rich-item-renderer'];
const PROPS = ['display', 'position', 'color', 'backgroundColor', 'fontSize', 'zIndex', 'overflow'];
const SAMPLE = `(function(){
  const sels = ${JSON.stringify(SELECTORS)};
  const props = ${JSON.stringify(PROPS)};
  const out = { url: location.href, viewport: [innerWidth, innerHeight], nodes: {} };
  for (const sel of sels) {
    const els = [...document.querySelectorAll(sel)];
    const el = els[0];
    let entry = { count: els.length };
    if (el) {
      const r = el.getBoundingClientRect();
      entry.tag = el.tagName.toLowerCase();
      entry.rect = { x: r.x, y: r.y, width: r.width, height: r.height };
      const cs = getComputedStyle(el);
      entry.styles = {};
      for (const p of props) entry.styles[p] = cs[p];
    }
    out.nodes[sel] = entry;
  }
  return JSON.stringify(out);
})()`;

const pw = await chromium.launch({ args: ['--no-sandbox'] });
const report = { generatedAt: new Date().toISOString(), sites: [] };

for (const site of SITES) {
  const entry = { name: site.name, url: site.url, playwright: null, veyra: null, diffs: [], error: null };
  try {
    const page = await pw.newPage({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 });
    await page.goto(site.url, { waitUntil: 'networkidle', timeout: 90000 });
    await page.waitForTimeout(3000);
    entry.playwright = JSON.parse(await page.evaluate(SAMPLE));
    await page.close();
  } catch (e) { entry.error = 'playwright: ' + String(e).split('\n')[0]; }

  try {
    const out = execFileSync('./target/release/veyra', ['eval', site.url, SAMPLE, '--wait', '6000', '--width', '1280', '--height', '800'], { encoding: 'utf8', timeout: 120000 });
    const line = out.split('\n').reverse().find(l => l.startsWith('{"url"'));
    entry.veyra = line ? JSON.parse(line) : null;
    if (!entry.veyra) entry.error = (entry.error ? entry.error + '; ' : '') + 'veyra: no JSON result';
    entry.veyraErrors = out.split('\n').filter(l => l.startsWith('error:')).slice(0, 10);
  } catch (e) { entry.error = (entry.error ? entry.error + '; ' : '') + 'veyra: ' + String(e).split('\n')[0]; }

  if (entry.playwright && entry.veyra) {
    for (const sel of SELECTORS) {
      const a = entry.playwright.nodes[sel]; const b = entry.veyra.nodes[sel];
      if (!a || !b) continue;
      if (a.count !== b.count) entry.diffs.push({ selector: sel, kind: 'count', playwright: a.count, veyra: b.count });
      if (!a.rect || !b.rect) { if (!a.rect !== !b.rect) entry.diffs.push({ selector: sel, kind: 'presence', playwright: !!a.rect, veyra: !!b.rect }); continue; }
      for (const k of ['x', 'y', 'width', 'height']) {
        const d = Math.abs(a.rect[k] - b.rect[k]);
        if (d > 2) entry.diffs.push({ selector: sel, kind: 'rect.' + k, playwright: a.rect[k], veyra: b.rect[k], delta: d });
      }
      for (const p of PROPS) {
        if (a.styles[p] !== b.styles[p]) entry.diffs.push({ selector: sel, kind: 'style.' + p, playwright: a.styles[p], veyra: b.styles[p] });
      }
    }
  }
  report.sites.push(entry);
}
await pw.close();
fs.mkdirSync('artifacts', { recursive: true });
fs.writeFileSync('artifacts/site-compare-report.json', JSON.stringify(report, null, 2));
let sampled = 0, matched = 0;
for (const s of report.sites) {
  const nodes = SELECTORS.filter(sel => s.playwright?.nodes[sel]?.rect && s.veyra?.nodes[sel]?.rect);
  sampled += nodes.length;
  matched += nodes.filter(sel => !s.diffs.some(d => d.selector === sel)).length;
  console.log(`${s.name}: sampled=${nodes.length} matched=${nodes.filter(sel => !s.diffs.some(d => d.selector === sel)).length} diffs=${s.diffs.length}${s.error ? ' error=' + s.error : ''}`);
  for (const d of s.diffs.slice(0, 10)) console.log(`  ${d.selector} ${d.kind}: pw=${d.playwright ?? 'null'} vy=${d.veyra ?? 'null'}${d.delta ? ' delta=' + d.delta : ''}`);
}
console.log(`TOTAL sampled=${sampled} matched=${matched}`);
