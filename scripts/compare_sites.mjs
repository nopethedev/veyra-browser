// Compare real sites in Playwright Chromium vs the release veyra binary.
//
//   node scripts/compare_sites.mjs                 # every site
//   node scripts/compare_sites.mjs youtube github  # only some sites
//
// For each site it writes:
//   artifacts/chrome-<name>.png        Chromium screenshot (1280x800, dsf 1)
//   artifacts/veyra-<name>.png         Veyra screenshot (same viewport)
//   artifacts/zoom-<name>-1..4.png     the viewport split into four quadrants,
//                                      each shown at 2x with Chromium left and
//                                      Veyra right (top-left, top-right,
//                                      bottom-left, bottom-right)
//   artifacts/site-compare-report.json rect/computed-style diffs per selector
//
// Pass `--scroll=N` to compare a later scroll position; the screenshots and
// zooms get an `-sN` suffix and the selector rects still describe the top of
// the document (they are sampled before scrolling).
//
//   node scripts/compare_sites.mjs github --scroll=1600
//
// In a sandbox without the Chromium system libraries, run it with
//   LD_LIBRARY_PATH=artifacts/sysroot/usr/lib/x86_64-linux-gnu \
//   FONTCONFIG_FILE=artifacts/fonts.conf node scripts/compare_sites.mjs
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

const SITES = [
  { name: 'example', url: 'https://example.com/', selectors: ['body', 'p'] },
  {
    name: 'google',
    url: 'https://www.google.com/',
    selectors: ['body', 'form', 'textarea', 'input[name="q"]', 'center', 'div#search'],
  },
  { name: 'bing', url: 'https://www.bing.com/', selectors: ['body', 'header', 'main', 'form', 'h1'] },
  {
    name: 'github',
    url: 'https://github.com/',
    selectors: ['body', 'header', 'main', 'h1', 'footer', '.application-main', 'a.btn'],
  },
  {
    name: 'hackernews',
    url: 'https://news.ycombinator.com/',
    selectors: ['body', 'center', 'table', '.titleline', '.subtext'],
  },
  {
    name: 'wikipedia',
    url: 'https://en.wikipedia.org/wiki/Main_Page',
    selectors: ['body', '#mw-navigation', '#content', '#firstHeading', '#p-navigation', '.vector-header'],
  },
  {
    name: 'mdn',
    url: 'https://developer.mozilla.org/en-US/',
    selectors: ['body', 'header', 'main', 'h1', 'nav', 'article'],
  },
  {
    name: 'stackoverflow',
    url: 'https://stackoverflow.com/',
    selectors: ['body', '.container', '#content', 'h1', '.s-btn', 'header'],
  },
  {
    name: 'reddit',
    url: 'https://www.reddit.com/',
    selectors: ['body', 'header', 'main', 'h1', 'shreddit-app', '#main-content'],
  },
  {
    name: 'youtube',
    url: 'https://www.youtube.com/',
    selectors: ['body', 'h1', 'main', 'ytd-app', '#page-manager', 'ytd-rich-item-renderer'],
  },
  {
    name: 'discord',
    url: 'https://discord.com/',
    selectors: ['body', 'main', 'h1', 'h2', 'header', 'a'],
  },
];
const PROPS = ['display', 'position', 'color', 'backgroundColor', 'fontSize', 'zIndex', 'overflow'];
// Tolerant bounds: text shaping and font fallback legitimately differ by a few
// pixels between engines; the report flags layout that is really different.
const RECT_TOLERANCE = 4;
const SAMPLE = `(function(){
  const sels = ${JSON.stringify(SITES.flatMap((s) => s.selectors))};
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

const args = process.argv.slice(2);
const scrollArg = args.find((a) => a.startsWith('--scroll='));
const SCROLL = scrollArg ? Math.max(0, parseInt(scrollArg.split('=')[1] || '0', 10) || 0) : 0;
const suffix = SCROLL > 0 ? `-s${SCROLL}` : '';
const wanted = args.filter((a) => !a.startsWith('--'));
const sites = wanted.length ? SITES.filter((s) => wanted.includes(s.name)) : SITES;
fs.mkdirSync('artifacts', { recursive: true });

const pw = await chromium.launch({ args: ['--no-sandbox'] });

// Sites serve different markup and layout for different user agents (Bing's
// search box is a 975px CSS grid for a plain Chrome UA and a 760px inline-flex
// box for HeadlessChrome). Measure Veyra against the page Chromium renders for
// the same UA Veyra sends, not against a headless-only variant.
const VEYRA_UA =
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36';

// Splits the two screenshots into four 2x-zoomed quadrant comparisons so a
// difference is large enough to read: each output is 2560x800 with Chromium on
// the left half and Veyra on the right, both showing the same quadrant.
async function writeZoomComparisons(name, chromePng, veyraPng) {
  const chrome = fs.readFileSync(chromePng).toString('base64');
  const veyra = fs.readFileSync(veyraPng).toString('base64');
  const page = await pw.newPage({ viewport: { width: 2560, height: 800 }, deviceScaleFactor: 1 });
  for (let q = 0; q < 4; q++) {
    const qx = q % 2;
    const qy = q >> 1;
    const img = `position:absolute;left:${-qx * 1280}px;top:${-qy * 800}px;width:2560px;height:1600px;image-rendering:pixelated`;
    await page.setContent(`<!doctype html><body style="margin:0;background:#222;display:flex;width:2560px;height:800px;overflow:hidden">
      <div style="width:1280px;height:800px;overflow:hidden;position:relative;flex:none;outline:2px solid #222"><img src="data:image/png;base64,${chrome}" style="${img}"></div>
      <div style="width:1280px;height:800px;overflow:hidden;position:relative;flex:none;outline:2px solid #222"><img src="data:image/png;base64,${veyra}" style="${img}"></div>
    </body>`);
    await page.screenshot({ path: `artifacts/zoom-${name}-${q + 1}.png` });
  }
  await page.close();
}
const report = { generatedAt: new Date().toISOString(), viewport: '1280x800', sites: [] };

for (const site of sites) {
  const entry = { name: site.name, url: site.url, scroll: SCROLL, playwright: null, veyra: null, diffs: [], error: null };
  const shotPath = (who) => `artifacts/${who}-${site.name}${suffix}.png`;

  try {
    const page = await pw.newPage({
      userAgent: VEYRA_UA,
      viewport: { width: 1280, height: 800 },
      deviceScaleFactor: 1,
    });
    await page.goto(site.url, { waitUntil: 'domcontentloaded', timeout: 60000 });
    await page.waitForTimeout(4000);
    // Pages can autofocus a field or restore a scroll position (Wikipedia
    // scrolls its search box into view); rects are viewport-relative, so reset
    // before sampling or the baseline moves between runs.
    await page.evaluate(() => window.scrollTo(0, 0));
    const sample = `(function(){
      const sels = ${JSON.stringify(site.selectors)};
      const props = ${JSON.stringify(PROPS)};
      const out = { url: location.href, viewport: [innerWidth, innerHeight], nodes: {} };
      for (const sel of sels) {
        const els = [...document.querySelectorAll(sel)];
        const el = els[0];
        let e = { count: els.length };
        if (el) {
          const r = el.getBoundingClientRect();
          e.tag = el.tagName.toLowerCase();
          e.rect = { x: r.x, y: r.y, width: r.width, height: r.height };
          const cs = getComputedStyle(el);
          e.styles = {};
          for (const p of props) e.styles[p] = cs[p];
        }
        out.nodes[sel] = e;
      }
      return JSON.stringify(out);
    })()`;
    entry.playwright = JSON.parse(await page.evaluate(sample));
    if (SCROLL > 0) {
      await page.evaluate((y) => window.scrollTo(0, y), SCROLL);
      await page.waitForTimeout(600);
    }
    await page.screenshot({ path: shotPath('chrome') });
    await page.close();
  } catch (e) {
    entry.error = 'playwright: ' + String(e).split('\n')[0];
  }

  try {
    const out = execFileSync(
      './target/release/veyra',
      ['shot', site.url, shotPath('veyra'), '--width', '1280', '--height', '800', '--wait', '6000', '--scroll', String(SCROLL)],
      { encoding: 'utf8', timeout: 150000 },
    );
    entry.veyraErrors = out.split('\n').filter((l) => l.startsWith('error:')).slice(0, 10);
    entry.veyraShot = fs.existsSync(shotPath('veyra')) ? fs.statSync(shotPath('veyra')).size : 0;
  } catch (e) {
    entry.error = (entry.error ? entry.error + '; ' : '') + 'veyra shot: ' + String(e).split('\n')[0];
  }

  try {
    const out = execFileSync(
      './target/release/veyra',
      ['eval', site.url, SAMPLE, '--wait', '6000', '--width', '1280', '--height', '800'],
      { encoding: 'utf8', timeout: 150000 },
    );
    const line = out.split('\n').reverse().find((l) => l.startsWith('{"url"'));
    entry.veyra = line ? JSON.parse(line) : null;
    if (!entry.veyra) entry.error = (entry.error ? entry.error + '; ' : '') + 'veyra: no JSON result';
  } catch (e) {
    entry.error = (entry.error ? entry.error + '; ' : '') + 'veyra eval: ' + String(e).split('\n')[0];
  }

  try {
    if (fs.existsSync(shotPath('chrome')) && fs.existsSync(shotPath('veyra'))) {
      await writeZoomComparisons(site.name + suffix, shotPath('chrome'), shotPath('veyra'));
    }
  } catch (e) {
    entry.error = (entry.error ? entry.error + '; ' : '') + 'zoom: ' + String(e).split('\n')[0];
  }

  if (entry.playwright && entry.veyra) {
    for (const sel of site.selectors) {
      const a = entry.playwright.nodes[sel];
      const b = entry.veyra.nodes[sel];
      if (!a || !b) continue;
      if (a.count !== b.count) {
        entry.diffs.push({ selector: sel, kind: 'count', playwright: a.count, veyra: b.count });
      }
      if (!a.rect || !b.rect) {
        if (!a.rect !== !b.rect) entry.diffs.push({ selector: sel, kind: 'presence', playwright: !!a.rect, veyra: !!b.rect });
        continue;
      }
      for (const k of ['x', 'y', 'width', 'height']) {
        const d = Math.abs(a.rect[k] - b.rect[k]);
        if (d > RECT_TOLERANCE) {
          entry.diffs.push({ selector: sel, kind: 'rect.' + k, playwright: a.rect[k], veyra: b.rect[k], delta: Math.round(d * 100) / 100 });
        }
      }
      for (const p of PROPS) {
        if (a.styles[p] !== b.styles[p]) entry.diffs.push({ selector: sel, kind: 'style.' + p, playwright: a.styles[p], veyra: b.styles[p] });
      }
    }
  }
  report.sites.push(entry);
}
await pw.close();
// Running a subset refreshes only those sites and keeps the others, so the
// full comparison can be produced in a few shorter passes.
let previousSites = [];
try {
  previousSites = JSON.parse(fs.readFileSync('artifacts/site-compare-report.json', 'utf8')).sites || [];
} catch {}
const ran = new Set(report.sites.map((s) => s.name));
report.sites = [...previousSites.filter((s) => !ran.has(s.name)), ...report.sites]
  .sort((a, b) => SITES.findIndex((s) => s.name === a.name) - SITES.findIndex((s) => s.name === b.name));
fs.writeFileSync('artifacts/site-compare-report.json', JSON.stringify(report, null, 2));

let sampled = 0;
let matched = 0;
for (const s of report.sites) {
  const site = SITES.find((x) => x.name === s.name);
  const nodes = site.selectors.filter((sel) => s.playwright?.nodes[sel]?.rect && s.veyra?.nodes[sel]?.rect);
  const ok = nodes.filter((sel) => !s.diffs.some((d) => d.selector === sel));
  sampled += nodes.length;
  matched += ok.length;
  console.log(`${s.name}: sampled=${nodes.length} matched=${ok.length} diffs=${s.diffs.length}${s.error ? ' error=' + s.error : ''}`);
  for (const d of s.diffs.slice(0, 8)) {
    console.log(`  ${d.selector} ${d.kind}: pw=${d.playwright ?? 'null'} vy=${d.veyra ?? 'null'}${d.delta ? ' delta=' + d.delta : ''}`);
  }
}
console.log(`TOTAL sampled=${sampled} matched=${matched}`);
