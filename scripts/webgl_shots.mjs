// Compare the standalone WebGL fixture in Chromium and Veyra. Chromium gets
// SwiftShader so the reference is not an empty canvas on a headless box.
//
//   node scripts/webgl_shots.mjs
//
// Veyra needs the lavapipe/Vulkan environment for the GPU path; see the notes
// in scripts/svg_lab_shots.mjs for the Playwright module and sysroot.
import { createRequire } from 'node:module';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const WIDTH = 720;
const HEIGHT = 680;
const OUT = path.join('artifacts', 'webgl-lab');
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
  const pageUrl = `${base}/webgl/index.html`;
  await waitFor(pageUrl);

  console.log('building veyra and shotdiff');
  run('cargo', ['build', '--release', '-p', 'veyra']);
  run('cargo', ['build', '--release', '-p', 'veyra-paint', '--example', 'shotdiff']);
  const veyra = path.join('target', 'release', 'veyra');
  const shotdiff = path.join('target', 'release', 'examples', 'shotdiff');

  browser = await chromium.launch({
    args: [
      '--no-sandbox',
      '--use-gl=angle',
      '--use-angle=swiftshader',
      '--enable-unsafe-swiftshader',
    ],
  });
  const context = await browser.newContext({ viewport: { width: WIDTH, height: HEIGHT }, deviceScaleFactor: 1 });
  const page = await context.newPage();
  await page.goto(pageUrl, { waitUntil: 'load', timeout: 60_000 });
  await page.waitForTimeout(500);
  const chromePng = path.join(OUT, 'chrome.png');
  await page.screenshot({ path: chromePng });
  const status = await page.evaluate(() => document.getElementById('label').textContent);
  await page.close();
  await context.close();

  const veyraPng = path.join(OUT, 'veyra.png');
  run(veyra, ['shot', pageUrl, veyraPng, '--width', String(WIDTH), '--height', String(HEIGHT), '--wait', '500'], { timeout: 180_000 });

  const prefix = path.join(OUT, 'diff');
  const diff = run(shotdiff, [chromePng, veyraPng, prefix]);
  const match = diff.match(/([\d.]+)% of pixels differ/);
  const report = {
    url: pageUrl,
    chromeStatus: status,
    diffPct: match ? Number(match[1]) : null,
    diffText: diff.trim(),
    chrome: chromePng,
    veyra: veyraPng,
    diff: `${prefix}-contact.png`,
  };
  fs.writeFileSync(path.join(OUT, 'report.json'), JSON.stringify(report, null, 2));
  console.log(`chromium: ${status}`);
  console.log(`diff: ${report.diffPct === null ? 'ERROR' : `${report.diffPct.toFixed(2)}%`}`);
  console.log(`report: ${path.join(OUT, 'report.json')}`);
} finally {
  if (browser) await browser.close();
  server.kill('SIGTERM');
}
