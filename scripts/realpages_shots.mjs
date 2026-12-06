// Full-page compatibility sweep over a small set of real public pages.
//
// For every page and viewport this captures Chromium (Playwright) and Veyra
// screenshots, records JS/console/network failures from both engines, and runs
// shotdiff with --pad because the two engines can disagree about document
// height. Screenshots and the report are written to artifacts/realpages/.
//
//   node scripts/realpages_shots.mjs
//   node scripts/realpages_shots.mjs --only=danluu --wait=8000
//
// Chromium needs the usual sandbox setup:
//   PLAYWRIGHT_BROWSERS_PATH=$PWD/.pw-browsers
//   PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1
//   LD_LIBRARY_PATH=$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu
//   FONTCONFIG_FILE=$PWD/artifacts/fonts.conf
import { createRequire } from 'node:module';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};
const WAIT = Number(flag('wait', 6000));
const ONLY = flag('only', '');
const OUT = path.join('artifacts', 'realpages');
fs.mkdirSync(OUT, { recursive: true });

const SITES = [
  {
    name: 'markdown-guide',
    label: 'Markdown Guide — Basic Syntax',
    category: 'docs / markdown',
    url: 'https://www.markdownguide.org/basic-syntax/',
    causes: [
      'Veyra lays out lazy images that Chromium leaves as zero-height placeholders below the fold; from the Images section down the page is ~1.1k px taller and every row shifts.',
      'docsearch.min.js throws ReferenceError: TransformStream is not defined, then the inline init throws docsearch is not defined; the search control is absent.',
      'Anchor-link glyphs paint as tofu boxes and ethicalads returns 403.',
    ],
  },
  {
    name: 'danluu',
    label: 'Dan Luu — static blog',
    category: 'static blog',
    url: 'https://danluu.com/',
    causes: [
      'Each link row is about 1 px taller in Veyra (font metric and line-height rounding), accumulating +26 px down the page so every entry drifts.',
      'Link underline thickness/offset and glyph weight differ; there is no CSS or JS failure on this page.',
    ],
  },
  {
    name: 'npr-text',
    label: 'NPR (text) — article',
    category: 'news article',
    url: 'https://text.npr.org/nx-s1-6066553',
    causes: [
      'Text line boxes are 1–2 px taller in Veyra from the headline onward, so the byline, date and article rows drift despite the same wrapping.',
      'The fallback sans font has different advances and the rule under the date is a slightly different width; no JS or network failure occurs.',
    ],
  },
  {
    name: 'dawn-product',
    label: 'Dawn demo store — product',
    category: 'shop product',
    url: 'https://theme-dawn-demo.myshopify.com/products/puff-olive-leaf',
    causes: [
      'The six variant pills overlap vertically instead of forming a spaced swatch list, so the product info block is squashed.',
      'Quantity and Add-to-cart separators sit at the wrong offsets, and the off-screen skip link is visible at the top-left.',
      'Theme scripts still throw (inline items is not defined, a module await error, portable-wallets parse), but the product image and text now paint.',
    ],
  },
  {
    name: 'gridbyexample',
    label: 'Grid by Example — examples',
    category: 'CSS grid',
    url: 'https://gridbyexample.com/examples/',
    causes: [
      'The header texture (CSS background-image /img/inflicted.png) is not painted; the header is flat black instead of the dark grid.',
      'The header is 26 px taller: the nav’s 26 px bottom margin is included instead of collapsing through the header, shifting every row.',
      'The sticky buy-sell-ads iframe lands at a different y, and line wrapping/row heights accumulate another ~180 px by the footer at 1440.',
    ],
  },
  {
    name: 'bootstrap-docs',
    label: 'Bootstrap 5.3 — Getting started',
    category: 'flexbox + sticky header',
    url: 'https://getbootstrap.com/docs/5.3/getting-started/introduction/',
    causes: [
      'The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset.',
      'The .bd-layout grid container gets 12 px inline padding instead of Chromium’s 24 px, so the content column is 16 px wider and wraps differently.',
      'The Bootstrap logo path and sidebar/TOC icon glyphs do not paint the same; no JS errors occur.',
    ],
  },
].filter((s) => !ONLY || s.name === ONLY);

const VIEWPORTS = [
  { width: 1024, height: 768 },
  { width: 1440, height: 900 },
];
// Same UA the existing site-comparison harness sends to Veyra, so Chromium
// and Veyra receive the same document from UA-sensitive pages.
const UA = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36';

function pngSize(file) {
  try {
    const b = fs.readFileSync(file);
    if (b.length < 24 || b.toString('ascii', 1, 4) !== 'PNG') return null;
    return { width: b.readUInt32BE(16), height: b.readUInt32BE(20), bytes: b.length };
  } catch {
    return null;
  }
}

function parseVeyraErrors(stderr) {
  const errors = [];
  const consoles = [];
  for (const line of stderr.split('\n')) {
    if (line.startsWith('error: ')) errors.push(line.slice(7));
    else if (line.startsWith('console: ')) consoles.push(line.slice(9));
  }
  return { errors, consoles };
}

function classifyVeyra(message) {
  if (/network error|HTTP \d|failed to fetch|stylesheet .*: |image .*: /i.test(message)) return 'network';
  if (/uncaught|script error|module error|ReferenceError|TypeError|SyntaxError|RangeError|throw:/i.test(message)) return 'js';
  return 'other';
}

function readDiff(output) {
  const pct = output.match(/([\d.]+)% of pixels differ/);
  const regions = [];
  const re = /^\s+#(\d+)\s+x=(\d+)\s+y=(\d+)\s+w=(\d+)\s+h=(\d+)\s+pixels=(\d+)\s+worst_delta=(\d+)/gm;
  let m;
  while ((m = re.exec(output))) {
    regions.push({
      rank: Number(m[1]),
      x: Number(m[2]),
      y: Number(m[3]),
      width: Number(m[4]),
      height: Number(m[5]),
      differingPixels: Number(m[6]),
      worstDelta: Number(m[7]),
    });
  }
  return { diffPct: pct ? Number(pct[1]) : null, regions, text: output.trim() };
}

const browser = await chromium.launch({ args: ['--no-sandbox', '--disable-gpu'] });
const report = {
  generatedAt: new Date().toISOString(),
  method: 'Full-page screenshots at each viewport. Veyra keeps the requested layout viewport and paints its whole layout content height; Chromium uses Playwright fullPage. shotdiff --pad compares the larger canvas.',
  waitMs: WAIT,
  userAgent: UA,
  sites: [],
};

for (const site of SITES) {
  for (const viewport of VIEWPORTS) {
    const size = `${viewport.width}x${viewport.height}`;
    const base = `${site.name}-${size}`;
    const chromePng = path.join(OUT, `chrome-${base}.png`);
    const veyraPng = path.join(OUT, `veyra-${base}.png`);
    const entry = {
      name: site.name,
      label: site.label,
      category: site.category,
      url: site.url,
      viewport: size,
      causes: site.causes,
      chrome: { screenshot: chromePng, errors: [], pageErrors: [], consoleErrors: [], failedRequests: [], httpErrors: [] },
      veyra: { screenshot: veyraPng, errors: [], consoles: [], stdout: '', stderr: '' },
      diff: null,
      error: null,
    };
    console.log(`\n=== ${site.name} ${size}`);

    try {
      const context = await browser.newContext({
        viewport,
        deviceScaleFactor: 1,
        userAgent: UA,
      });
      const page = await context.newPage();
      page.on('pageerror', (e) => entry.chrome.pageErrors.push(String(e)));
      page.on('console', (msg) => {
        if (msg.type() === 'error') entry.chrome.consoleErrors.push(msg.text());
      });
      page.on('requestfailed', (req) => {
        entry.chrome.failedRequests.push({ url: req.url(), failure: req.failure()?.errorText || 'failed' });
      });
      page.on('response', (res) => {
        if (res.status() >= 400) entry.chrome.httpErrors.push({ url: res.url(), status: res.status() });
      });
      const t0 = Date.now();
      await page.goto(site.url, { waitUntil: 'domcontentloaded', timeout: 60000 });
      await page.waitForTimeout(WAIT);
      await page.evaluate(() => window.scrollTo(0, 0));
      const metrics = await page.evaluate(() => ({
        title: document.title,
        documentHeight: document.documentElement.scrollHeight,
        bodyHeight: document.body.scrollHeight,
        documentWidth: document.documentElement.scrollWidth,
      }));
      entry.chrome.metrics = metrics;
      await page.screenshot({ path: chromePng, fullPage: true, timeout: 120000 });
      entry.chrome.ms = Date.now() - t0;
      entry.chrome.size = pngSize(chromePng);
      await context.close();
    } catch (e) {
      entry.error = `chromium: ${String(e).split('\n')[0]}`;
    }

    try {
      const t0 = Date.now();
      const run = spawnSync(
        './target/release/veyra',
        [
          'shot',
          site.url,
          veyraPng,
          '--width',
          String(viewport.width),
          '--height',
          String(viewport.height),
          '--wait',
          String(WAIT),
          '--full-page',
          '--console',
        ],
        { encoding: 'utf8', timeout: 180000, maxBuffer: 64 << 20 },
      );
      entry.veyra.stdout = run.stdout || '';
      entry.veyra.stderr = run.stderr || '';
      entry.veyra.exitStatus = run.status;
      if (run.error) throw run.error;
      const errorsLine = entry.veyra.stdout.match(/^errors: (\d+)$/m);
      entry.veyra.reportedErrorCount = errorsLine ? Number(errorsLine[1]) : null;
      entry.veyra.ms = Date.now() - t0;
      entry.veyra.size = pngSize(veyraPng);
    } catch (e) {
      entry.error = `${entry.error ? `${entry.error}; ` : ''}veyra: ${String(e).split('\n')[0]}`;
      if (e.stderr) entry.veyra.stderr = String(e.stderr);
    }

    const parsed = parseVeyraErrors(entry.veyra.stderr);
    entry.veyra.errors = parsed.errors;
    entry.veyra.consoles = parsed.consoles;
    entry.veyra.failureKinds = parsed.errors.reduce((acc, msg) => {
      const k = classifyVeyra(msg);
      acc[k] = (acc[k] || 0) + 1;
      return acc;
    }, {});

    try {
      const diffOut = execFileSync(
        path.join('target', 'release', 'examples', 'shotdiff'),
        [chromePng, veyraPng, path.join(OUT, `diff-${base}`), '--pad', '--no-contact'],
        { encoding: 'utf8', timeout: 120000, maxBuffer: 64 << 20 },
      );
      entry.diff = readDiff(diffOut);
      console.log(`diff ${entry.diff.diffPct}%  chrome ${entry.chrome.size?.height}px  veyra ${entry.veyra.size?.height}px`);
      console.log(`veyra errors: ${entry.veyra.errors.length}, chromium pageerrors: ${entry.chrome.pageErrors.length}`);
    } catch (e) {
      entry.error = `${entry.error ? `${entry.error}; ` : ''}diff: ${String(e).split('\n')[0]}`;
    }
    report.sites.push(entry);
  }
}

await browser.close();
fs.writeFileSync(path.join(OUT, 'report.json'), JSON.stringify(report, null, 2));

function status(errors, kind) {
  const n = (errors || []).filter((e) => kind(e)).length;
  return n;
}
const lines = [
  '# Real-page compatibility sweep',
  '',
  `Generated ${report.generatedAt} at ${VIEWPORTS.map((v) => `${v.width}x${v.height}`).join(' and ')}.`,
  '',
  'Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.',
  '',
  '| page | viewport | diff % | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | causes |',
  '|---|---|---:|---:|---:|---:|---|',
];
for (const e of report.sites) {
  const js = status(e.veyra.errors, (m) => classifyVeyra(m) === 'js');
  const net = status(e.veyra.errors, (m) => classifyVeyra(m) === 'network');
  lines.push(`| ${e.label} | ${e.viewport} | ${e.diff?.diffPct ?? '—'} | ${js} / ${net} | ${e.chrome.pageErrors.length} | ${e.chrome.failedRequests.length + e.chrome.httpErrors.length} | ${(e.causes || []).join(' ')} |`);
}
lines.push('', 'JSON with every error message, request failure and diff region: `report.json`.');
fs.writeFileSync(path.join(OUT, 'report.md'), lines.join('\n') + '\n');
console.log(`\nreport: ${path.join(OUT, 'report.json')}`);
