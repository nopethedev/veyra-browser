// Device-pixel-ratio probe: the same fixed-layout page is rendered by Veyra
// and Chromium at DPR 1, 2 and 2.6. CSS geometry must be identical across
// ratios in each engine; the PNG must grow by the ratio; and Veyra's pixels
// are diffed against Chromium at the same density.
//
//   node scripts/dpr_shots.mjs
//
// Output: artifacts/dpr/{chrome,veyra}-<dpr>.png and diff-<dpr>.png.
import { createRequire } from 'node:module';
import { execFile, execFileSync } from 'node:child_process';
import { promisify } from 'node:util';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';

const require = createRequire(import.meta.url);
const run = promisify(execFile);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const W = 412;
const H = 600;
const DPRS = [1, 2, 2.6];
const FIXTURES = path.resolve('tests/fixtures');
const OUT = path.resolve('artifacts/dpr');
const VEYRA = path.resolve(process.env.VEYRA || 'target/release/veyra');
const SHOTDIFF = path.resolve('target/release/examples/shotdiff');
fs.mkdirSync(OUT, { recursive: true });

const server = http.createServer((req, res) => {
  const pathname = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  const file = path.join(FIXTURES, pathname === '/' ? 'dpr.html' : pathname);
  if (!file.startsWith(FIXTURES) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) {
    res.writeHead(404); res.end(); return;
  }
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
  fs.createReadStream(file).pipe(res);
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}/dpr.html`;

if (!process.env.FONTCONFIG_FILE && fs.existsSync(path.resolve('artifacts/fonts.conf'))) {
  process.env.FONTCONFIG_FILE = path.resolve('artifacts/fonts.conf');
}
const browser = await chromium.launch({ args: ['--no-sandbox'] });
const chrome = {};
for (const dpr of DPRS) {
  const ctx = await browser.newContext({
    viewport: { width: W, height: H },
    deviceScaleFactor: dpr,
  });
  const p = await ctx.newPage();
  await p.goto(url);
  await p.waitForTimeout(150);
  chrome[dpr] = {
    layout: await p.evaluate(() => window.__probe()),
    png: path.join(OUT, `chrome-${dpr}.png`),
  };
  await p.screenshot({ path: chrome[dpr].png });
  await ctx.close();
}

function pngSize(file) {
  const b = fs.readFileSync(file);
  if (b.toString('ascii', 1, 4) !== 'PNG') throw new Error(`${file} is not a PNG`);
  return [b.readUInt32BE(16), b.readUInt32BE(20)];
}

// The geometry JSON must be byte-for-byte identical across ratios: only the
// dpr field may change.
function layoutOnly(json) {
  const o = JSON.parse(json);
  delete o.dpr;
  return JSON.stringify(o);
}
function rects(json) {
  const o = JSON.parse(json);
  return o.rects;
}
function worstRectDrift(a, b) {
  const ra = rects(a), rb = rects(b);
  let worst = 0;
  for (const k of Object.keys(ra)) {
    for (let i = 0; i < 4; i++) worst = Math.max(worst, Math.abs(ra[k][i] - rb[k][i]));
  }
  return worst;
}

const veyra = {};
for (const dpr of DPRS) {
  const png = path.join(OUT, `veyra-${dpr}.png`);
  const common = ['--width', String(W), '--height', String(H), '--wait', '250', '--dpr', String(dpr)];
  await run(VEYRA, ['shot', url, png, ...common]);
  const out = await run(VEYRA, ['eval', url, 'window.__probe()', ...common]);
  const layout = out.stdout.trim().split('\n').filter(Boolean).pop();
  veyra[dpr] = { layout, png };
}

console.log('layout identity (within each engine, DPR 1 vs 2 and 2.6):');
for (const dpr of [2, 2.6]) {
  const cOk = layoutOnly(chrome[dpr].layout) === layoutOnly(chrome[1].layout);
  const vOk = layoutOnly(veyra[dpr].layout) === layoutOnly(veyra[1].layout);
  console.log(`  dpr ${dpr}: chromium ${cOk ? 'identical' : 'MOVED ' + worstRectDrift(chrome[1].layout, chrome[dpr].layout).toFixed(2) + 'px'}` +
    ` | veyra ${vOk ? 'identical' : 'MOVED ' + worstRectDrift(veyra[1].layout, veyra[dpr].layout).toFixed(2) + 'px'}`);
}

console.log('screenshots (v1.18 dpr probe):');
for (const dpr of DPRS) {
  const [cw, ch] = pngSize(chrome[dpr].png);
  const [vw, vh] = pngSize(veyra[dpr].png);
  const sizeOk = cw === vw && ch === vh;
  const diff = (await run(SHOTDIFF, [chrome[dpr].png, veyra[dpr].png, path.join(OUT, `diff-${dpr}`), '--pad'])).stdout.split('\n')[0];
  const pct = /([\d.]+)% of pixels/.exec(diff)?.[1] ?? '?';
  console.log(`  dpr ${dpr}: chromium ${cw}x${ch}, veyra ${vw}x${vh} ${sizeOk ? '(same)' : '(SIZE MISMATCH)'} | ${pct}% of pixels differ`);
}

const base = veyra[1].layout;
for (const dpr of [2, 2.6]) {
  if (layoutOnly(base) !== layoutOnly(veyra[dpr].layout)) {
    console.error(`veyra CSS layout moved at dpr ${dpr}`);
    process.exitCode = 1;
  }
}
await browser.close();
server.close();
