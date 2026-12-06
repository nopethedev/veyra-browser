#!/usr/bin/env node
// Builds one compact Chrome/Veyra contact sheet from a real-page sweep, so a
// 31-site run can be reviewed at a glance. The individual screenshots stay in
// the ignored sweep directory; only this sheet is meant to be committed.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { chromium } from 'playwright';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const i = args.indexOf('--' + name);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
};
const dir = flag('out', 'artifacts/realpages-after');
const dest = flag('dest', 'artifacts/realpages-contact.png');
const reportPath = path.join(dir, 'report.json');
if (!fs.existsSync(reportPath)) {
  console.error('missing ' + reportPath + ' — run scripts/realpages_shots.mjs first');
  process.exit(1);
}
const report = JSON.parse(fs.readFileSync(reportPath, 'utf8'));
const pages = new Map();
for (const e of report.sites) {
  if (!e.diff || e.diff.diffPct == null || !e.veyra?.size || !e.chrome?.size) continue;
  const prev = pages.get(e.name);
  // Prefer 1024: narrow layouts fit more usefully in a short card, and every
  // page in the wide set is captured at it.
  if (!prev || (prev.viewport !== '1024x768' && e.viewport === '1024x768')) pages.set(e.name, e);
}
const esc = (s) =>
  String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const cards = [...pages.values()]
  .sort((a, b) => a.name.localeCompare(b.name))
  .map((e) => {
    const pct = e.diff.diffPct;
    const bad = pct >= 15 ? 'bad' : pct >= 5 ? 'mid' : 'good';
    const file = (engine) => 'file://' + path.resolve(dir, `${engine}-${e.name}-1024x768.png`);
    return `<article class="card ${bad}">
      <header><strong>${esc(e.name)}</strong><span>${pct.toFixed(2)}%</span></header>
      <div class="shots">
        <figure><img src="${file('chrome')}"><figcaption>Chrome ${e.chrome.size.height}</figcaption></figure>
        <figure><img src="${file('veyra')}"><figcaption>Veyra ${e.veyra.size.height}</figcaption></figure>
      </div>
      <footer>${e.viewport} · pixel diff ${pct.toFixed(2)}% · height ${e.veyra.size.height - e.chrome.size.height >= 0 ? '+' : ''}${e.veyra.size.height - e.chrome.size.height}px</footer>
    </article>`;
  })
  .join('\n');
const html = `<!doctype html><meta charset=utf-8><style>
  *{box-sizing:border-box} body{margin:0;padding:20px;background:#111318;color:#e8eaed;font:13px/1.35 ui-sans-serif,system-ui,-apple-system,"Segoe UI",sans-serif}
  h1{margin:0 0 4px;font-size:22px;font-weight:650;letter-spacing:-.02em}
  p.sub{margin:0 0 16px;color:#9aa0a6}
  .grid{display:grid;grid-template-columns:repeat(4,1fr);gap:14px}
  .card{background:#1b1e24;border:1px solid #2c3038;border-radius:8px;overflow:hidden}
  .card header{display:flex;justify-content:space-between;align-items:baseline;gap:8px;padding:8px 10px 7px;border-bottom:1px solid #2c3038}
  .card header strong{font-size:13px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .card header span{font-variant-numeric:tabular-nums;font-weight:650;font-size:12px;padding:1px 5px;border-radius:999px;background:#2a2e36}
  .card.good header span{background:#173b25;color:#8ee6a8}.card.mid header span{background:#3d3317;color:#f3d36b}.card.bad header span{background:#431f1f;color:#ff9b9b}
  .shots{display:grid;grid-template-columns:1fr 1fr;gap:1px;background:#2c3038}
  figure{margin:0;background:#0d0f12;min-width:0}
  figure img{display:block;width:100%;height:152px;object-fit:cover;object-position:top center;background:#fff}
  figcaption{padding:3px 5px 4px;color:#b7bcc4;font-size:11px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
  footer{padding:6px 10px;color:#9aa0a6;font-size:11px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
</style>
<h1>Veyra vs Chromium — 31 real pages</h1>
<p class="sub">1024×768 viewport · top of each full-page capture · percentage is the pixel diff over padded full-page height · sweep: ${esc(path.basename(dir))}</p>
<div class="grid">${cards}</div>`;
const htmlPath = path.join(os.tmpdir(), 'veyra-contact-' + process.pid + '.html');
fs.writeFileSync(htmlPath, html);
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
await page.goto('file://' + htmlPath);
await page.waitForLoadState('load');
await page.screenshot({ path: dest, fullPage: true });
await browser.close();
fs.unlinkSync(htmlPath);
console.log(`contact sheet: ${dest} (${pages.size} pages)`);
