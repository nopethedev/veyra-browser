// Compare the standalone SVG fixtures in Chromium and Veyra at one fixed
// viewport. Each fixture is a full 320x240 page, so the percentage is entirely
// the SVG difference: no page chrome, no responsive reflow, no timer-dependent
// content.
//
//   node scripts/svg_lab_shots.mjs
//
// The Playwright and cargo environment is the same one testsite_shots.mjs
// documents; the browser module can be supplied with PLAYWRIGHT_MODULE.
import { createRequire } from 'node:module';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const WIDTH = 320;
const HEIGHT = 240;
const OUT = path.join('artifacts', 'svg-lab');
const FIXTURES = [
  ['text', 'SVG text and tspan'],
  ['gradients', 'gradients, units, spread and pattern'],
  ['clip-mask', 'clipPath units, nested transforms and mask luminance'],
  ['filters', 'blur, offset/flood, blend, composite, merge and color matrix'],
  ['use-symbol', 'use, symbol, switch, nested transforms and embedded image'],
  ['markers', 'markers: markerWidth/Height, units and orient'],
  ['markers-path', 'path markers on curves and subpaths'],
  ['markers-closed', 'closed path marker joins'],
  ['filter-regions', 'filter regions: objectBoundingBox vs userSpaceOnUse'],
];

fs.mkdirSync(OUT, { recursive: true });

function freePort() {
  return new Promise((resolve, reject) => {
    const probe = net.createServer();
    probe.once('error', reject);
    probe.listen(0, '127.0.0.1', () => {
      const port = probe.address().port;
      probe.close(() => resolve(port));
    });
  });
}

async function waitFor(url) {
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  throw new Error(`server did not answer ${url}`);
}

function run(cmd, args, options = {}) {
  return execFileSync(cmd, args, { encoding: 'utf8', maxBuffer: 64 << 20, ...options });
}

const port = await freePort();
const base = `http://127.0.0.1:${port}`;
const server = spawn('node', ['testsite/server.js'], {
  env: { ...process.env, SERVER_PORT: String(port) },
  stdio: 'ignore',
});

let browser;
try {
  const probeUrl = `${base}/svg/text.html`;
  await waitFor(probeUrl);

  console.log('building veyra and shotdiff');
  run('cargo', ['build', '--release', '-p', 'veyra']);
  run('cargo', ['build', '--release', '-p', 'veyra-paint', '--example', 'shotdiff']);
  const veyra = path.join('target', 'release', 'veyra');
  const shotdiff = path.join('target', 'release', 'examples', 'shotdiff');

  browser = await chromium.launch({ args: ['--no-sandbox', '--disable-gpu'] });
  const context = await browser.newContext({
    viewport: { width: WIDTH, height: HEIGHT },
    deviceScaleFactor: 1,
  });

  const report = { width: WIDTH, height: HEIGHT, fixtures: [] };
  for (const [name, description] of FIXTURES) {
    const pageUrl = `${base}/svg/${name}.html`;
    const chromePng = path.join(OUT, `chrome-${name}.png`);
    const veyraPng = path.join(OUT, `veyra-${name}.png`);
    const prefix = path.join(OUT, `diff-${name}`);
    let diffPct = null;
    let error = null;
    try {
      const page = await context.newPage();
      await page.goto(pageUrl, { waitUntil: 'load', timeout: 60_000 });
      await page.waitForTimeout(100);
      await page.screenshot({ path: chromePng });
      await page.close();

      run(veyra, [
        'shot', pageUrl, veyraPng,
        '--width', String(WIDTH),
        '--height', String(HEIGHT),
        '--wait', '100',
      ], { timeout: 120_000 });

      const diff = run(shotdiff, [chromePng, veyraPng, prefix]);
      const match = diff.match(/([\d.]+)% of pixels differ/);
      diffPct = match ? Number(match[1]) : null;
      if (diffPct === null) error = `shotdiff did not report a percentage:\n${diff}`;
    } catch (e) {
      error = String(e && e.stack || e);
    }
    report.fixtures.push({ name, description, url: pageUrl, chrome: chromePng, veyra: veyraPng, diff: `${prefix}-contact.png`, diffPct, error });
    console.log(`${name.padEnd(12)} ${diffPct === null ? 'ERROR' : `${diffPct.toFixed(2)}%`}  ${description}${error ? `\n  ${error.split('\n')[0]}` : ''}`);
  }

  fs.writeFileSync(path.join(OUT, 'report.json'), JSON.stringify(report, null, 2));
  console.log(`\nreport: ${path.join(OUT, 'report.json')}`);
} finally {
  if (browser) await browser.close();
  server.kill('SIGTERM');
}
