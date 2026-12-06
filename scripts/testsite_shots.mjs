// Render the testsite at two viewports in Chromium and in Veyra, diff the
// screenshots, and write a contact sheet per viewport with the worst regions
// boxed and ranked.
//
//   node scripts/testsite_shots.mjs
//   node scripts/testsite_shots.mjs --wait=5000 --only=1440x900
//
// In a sandbox without Chromium's system libraries, this needs the sysroot the
// repository's comparison scripts already use:
//
//   python3 artifacts/fetch-libs.py
//   PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1 \
//   LD_LIBRARY_PATH=artifacts/sysroot/usr/lib/x86_64-linux-gnu \
//   FONTCONFIG_FILE=$PWD/artifacts/fonts.conf \
//   PLAYWRIGHT_MODULE=/path/to/playwright node scripts/testsite_shots.mjs
//
// Requirements: a Playwright install with Chromium, `cargo`, and a built
// `target/release/veyra`. The script starts and stops its own testsite server.
import { createRequire } from 'node:module';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};
const WAIT = Number(flag('wait', 8000));
const ONLY = flag('only', '');
const MASK = flag('mask', '');
const SECTION = flag('section', '');
const PORT = Number(flag('port', 7123));
const OUT = path.join('artifacts', 'testsite-shots');
const VIEWPORTS = [
  { width: 1024, height: 768 },
  { width: 1440, height: 900 },
].filter((v) => !ONLY || `${v.width}x${v.height}` === ONLY);

const url = `http://127.0.0.1:${PORT}/`;
const shotUrl = MASK ? `${url}?mask=${MASK}` : url;
fs.mkdirSync(OUT, { recursive: true });

function sh(cmd, argv, options = {}) {
  return execFileSync(cmd, argv, { encoding: 'utf8', maxBuffer: 64 << 20, ...options });
}

async function waitForServer() {
  const deadline = Date.now() + 10000;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {}
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`testsite did not start on ${url}`);
}

const server = spawn('node', ['testsite/server.js'], {
  env: { ...process.env, SERVER_PORT: String(PORT) },
  stdio: 'ignore',
});
process.on('exit', () => server.kill());

await waitForServer();

console.log('building shotdiff');
sh('cargo', ['build', '--release', '-p', 'veyra-paint', '--example', 'shotdiff']);
const shotdiff = path.join('target', 'release', 'examples', 'shotdiff');

const browser = await chromium.launch({ args: ['--no-sandbox', '--disable-gpu'] });
const report = { url: shotUrl, waitMs: WAIT, mask: MASK || null, viewports: [] };

for (const viewport of VIEWPORTS) {
  const size = `${viewport.width}x${viewport.height}`;
  const tag = `${MASK ? `mask-${size}` : size}${SECTION ? `-${SECTION}` : ''}`;
  const chromePng = path.join(OUT, `chrome-${tag}.png`);
  const veyraPng = path.join(OUT, `veyra-${tag}.png`);
  const prefix = path.join(OUT, `diff-${tag}`);

  const context = await browser.newContext({ viewport, deviceScaleFactor: 1 });
  const page = await context.newPage();
  await page.goto(shotUrl, { waitUntil: 'load', timeout: 60000 });
  await page.waitForTimeout(WAIT);
  let scroll = 0;
  if (SECTION) {
    scroll = await page.evaluate((id) => {
      const el = document.getElementById(id);
      return el ? Math.max(0, el.getBoundingClientRect().top + window.scrollY - 16) : 0;
    }, SECTION);
    await page.evaluate((y) => window.scrollTo(0, y), scroll);
    await page.waitForTimeout(300);
  }
  await page.screenshot({ path: chromePng });
  await context.close();

  // Veyra's layout can be a few pixels shorter than Chromium's, so its own
  // DOM position is the only scroll offset that lands on the same section.
  let veyraScroll = scroll;
  if (SECTION) {
    const js = `JSON.stringify(Math.max(0, document.getElementById(${JSON.stringify(SECTION)}).getBoundingClientRect().top + scrollY - 16))`;
    const raw = sh('./target/release/veyra', [
      'eval', shotUrl, js,
      '--width', String(viewport.width),
      '--height', String(viewport.height),
      '--wait', String(WAIT),
    ], { timeout: 300000 }).trim().split('\n').filter((line) => /^\d+(?:\.\d+)?$/.test(line.trim())).pop();
    if (raw) veyraScroll = Number(JSON.parse(raw));
  }

  sh('./target/release/veyra', [
    'shot', shotUrl, veyraPng,
    '--width', String(viewport.width),
    '--height', String(viewport.height),
    '--wait', String(WAIT),
    ...(SECTION ? ['--scroll', String(Math.round(veyraScroll))] : []),
  ], { timeout: 300000 });

  const diff = sh(shotdiff, [chromePng, veyraPng, prefix]);
  console.log(`\n${size}:\n${diff.trimEnd()}`);
  report.viewports.push({ size, section: SECTION || null, scroll, veyraScroll, chrome: chromePng, veyra: veyraPng, diff: `${prefix}-contact.png`, output: diff });
}

await browser.close();
server.kill();
fs.writeFileSync(path.join(OUT, 'report.json'), JSON.stringify(report, null, 2));
console.log(`\ncontact sheets and report in ${OUT}`);
