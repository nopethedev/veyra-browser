// Full-page compatibility sweep over real public pages.
//
//   --set=wide          add ~25 more pages of many kinds to the six below
//   --viewports=1024    limit the viewports
//   --out=DIR           write somewhere other than artifacts/realpages
//   --veyra=PATH        use another Veyra binary
//   --chrome-from=DIR   reuse that run's Chromium screenshots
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
const OUT = flag('out', path.join('artifacts', 'realpages'));
fs.mkdirSync(OUT, { recursive: true });

const SITES = [
  {
    name: 'markdown-guide',
    label: 'Markdown Guide — Basic Syntax',
    category: 'docs / markdown',
    url: 'https://www.markdownguide.org/basic-syntax/',
    causes: [
      'Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff.',
      'The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure.',
    ],
  },
  {
    name: 'danluu',
    label: 'Dan Luu — static blog',
    category: 'static blog',
    url: 'https://danluu.com/',
    causes: [
      '`line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px.',
      'One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure.',
    ],
  },
  {
    name: 'npr-text',
    label: 'NPR (text) — article',
    category: 'news article',
    url: 'https://text.npr.org/nx-s1-6066553',
    causes: [
      'Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px.',
      'Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs.',
    ],
  },
  {
    name: 'dawn-product',
    label: 'Dawn demo store — product',
    category: 'shop product',
    url: 'https://theme-dawn-demo.myshopify.com/products/puff-olive-leaf',
    causes: [
      'The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium.',
      'The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium.',
      'Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels.',
    ],
  },
  {
    name: 'gridbyexample',
    label: 'Grid by Example — examples',
    category: 'CSS grid',
    url: 'https://gridbyexample.com/examples/',
    causes: [
      'The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440.',
      'Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left.',
    ],
  },
  {
    name: 'bootstrap-docs',
    label: 'Bootstrap 5.3 — Getting started',
    category: 'flexbox + sticky header',
    url: 'https://getbootstrap.com/docs/5.3/getting-started/introduction/',
    causes: [
      'The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440).',
      'The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur.',
    ],
  },
];

// The wide sweep: ~30 pages across kinds of site, used to rank bugs by how
// many distinct pages each one affects rather than tuning to the six above.
// `--set=wide` runs these plus the six; `--viewports=1024` limits viewports.
const WIDE = [
  ['lite-cnn', 'CNN Lite — front page', 'news index', 'https://lite.cnn.com/'],
  ['wikipedia', 'Wikipedia — Rust article', 'wiki', 'https://en.wikipedia.org/wiki/Rust_(programming_language)'],
  ['hackernews', 'Hacker News — front page', 'forum (table layout)', 'https://news.ycombinator.com/'],
  ['lobsters', 'Lobsters — front page', 'forum', 'https://lobste.rs/'],
  ['govuk', 'GOV.UK — home', 'government', 'https://www.gov.uk/'],
  ['usagov', 'USA.gov — home', 'government', 'https://www.usa.gov/'],
  ['rust-book', 'Rust Book — chapter (mdBook)', 'docs', 'https://doc.rust-lang.org/book/ch01-01-installation.html'],
  ['mdn-table', 'MDN — <table> element', 'docs', 'https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/table'],
  ['python-docs', 'Python docs — datetime', 'docs (tables)', 'https://docs.python.org/3/library/datetime.html'],
  ['dawn-collection', 'Dawn demo store — collection', 'shop category', 'https://theme-dawn-demo.myshopify.com/collections/all'],
  ['github-login', 'GitHub — sign in', 'login form', 'https://github.com/login'],
  ['bootstrap-signin', 'Bootstrap example — sign in', 'login form', 'https://getbootstrap.com/docs/5.3/examples/sign-in/'],
  ['example', 'example.com', 'plain HTML', 'https://example.com/'],
  ['cern', 'CERN — the first web page', 'plain HTML', 'http://info.cern.ch/hypertext/WWW/TheProject.html'],
  ['css2-propidx', 'W3C CSS2 — property index', 'table-heavy', 'https://www.w3.org/TR/CSS2/propidx.html'],
  ['iana-root', 'IANA — root zone database', 'table-heavy', 'https://www.iana.org/domains/root/db'],
  ['voidhosting', 'Void Hosting — dashboard', 'web app', 'https://dash.voidhosting.vip'],
  ['craigslist-sites', 'craigslist — site list', 'link lists', 'https://www.craigslist.org/about/sites'],
  ['rust-lang', 'rust-lang.org — home', 'marketing', 'https://www.rust-lang.org/'],
  ['rust-blog', 'Rust blog — index', 'blog index', 'https://blog.rust-lang.org/'],
  ['tailwind-docs', 'Tailwind CSS — installation', 'docs (utility CSS)', 'https://tailwindcss.com/docs/installation'],
  ['openbsd-faq', 'OpenBSD — FAQ', 'plain article', 'https://www.openbsd.org/faq/faq1.html'],
  ['paulgraham', 'Paul Graham — essay', 'old table layout', 'https://www.paulgraham.com/greatwork.html'],
  ['debian', 'Debian — home', 'org site', 'https://www.debian.org/'],
  ['sqlite-docs', 'SQLite — datatypes', 'docs', 'https://www.sqlite.org/datatype3.html'],
].map(([name, label, category, url]) => ({ name, label, category, url, causes: [] }));
if (flag('set', '') === 'wide') SITES.push(...WIDE);
const SELECTED = SITES.filter((s) => !ONLY || ONLY.split(',').includes(s.name));

const VIEWPORTS = [
  { width: 1024, height: 768 },
  { width: 1440, height: 900 },
].filter((v) => !flag('viewports', '') || flag('viewports', '').split(',').includes(String(v.width)));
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

for (const site of SELECTED) {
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

    const chromeFrom = flag('chrome-from', '');
    if (chromeFrom) {
      // Reuse an earlier run's Chromium captures, so two Veyra builds are
      // compared against the same pixels (news pages change between runs).
      const prev = path.join(chromeFrom, `chrome-${base}.png`);
      if (fs.existsSync(prev)) fs.copyFileSync(prev, chromePng);
      entry.chrome.size = pngSize(chromePng);
      entry.chrome.reused = prev;
    } else try {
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
        flag('veyra', './target/release/veyra'),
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
  '| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | causes |',
  '|---|---|---:|---:|---:|---:|---:|---:|---|',
];
for (const e of report.sites) {
  const js = status(e.veyra.errors, (m) => classifyVeyra(m) === 'js');
  const net = status(e.veyra.errors, (m) => classifyVeyra(m) === 'network');
  lines.push(`| ${e.label} | ${e.viewport} | ${e.diff?.diffPct ?? '—'} | ${e.chrome.size?.height ?? '—'} | ${e.veyra.size?.height ?? '—'} | ${js} / ${net} | ${e.chrome.pageErrors.length} | ${e.chrome.failedRequests.length + e.chrome.httpErrors.length} | ${(e.causes || []).join(' ')} |`);
}
lines.push('', 'JSON with every error message, request failure and diff region: `report.json`.');
fs.writeFileSync(path.join(OUT, 'report.md'), lines.join('\n') + '\n');
console.log(`\nreport: ${path.join(OUT, 'report.json')}`);
// Attach the pixel-cause buckets and rewrite report.md as the ranking when the
// classifier has been built. A sweep without it still produces the raw report.
if (
  fs.existsSync('target/release/examples/diff_classes') &&
  !args.includes('--no-classify')
) {
  const classified = spawnSync(
    process.execPath,
    ['scripts/classify_sweep.mjs', path.join(OUT, 'report.json')],
    { stdio: 'inherit' },
  );
  if (classified.status !== 0) console.error('cause classification failed; raw report kept');
}
