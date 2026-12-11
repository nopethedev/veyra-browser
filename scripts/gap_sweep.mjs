// A breadth sweep: one row per page, so gaps can be ranked by how many pages
// they affect rather than by the worst single page.
//
//   node scripts/gap_sweep.mjs                       # the whole set
//   node scripts/gap_sweep.mjs --only=lite-cnn,wikipedia
//   SERVER_PORT=7088 node testsite/server.js &        # for the local pages
//   node scripts/gap_sweep.mjs --local=http://127.0.0.1:7088
//
// Each page runs in one fresh `veyra eval` process: load with a settling
// window, evaluate one probe in the page, and read the engine's own error
// list from stderr. The probe reports the numbers a gap can be counted from:
// words of visible text, element count, document height, horizontal overflow,
// images that never loaded, and @font-face count.
//
// Output: artifacts/gap-sweep/report.json and report.md.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};
const ONLY = flag('only', '');
const LOCAL = flag('local', 'http://127.0.0.1:7088').replace(/\/$/, '');
const WAIT = Number(flag('wait', 15000));
const AFTER = Number(flag('after', 5000));
const TIMEOUT = Number(flag('timeout', 180000));
const BIN = flag('bin', path.join('target', 'release', 'veyra'));
const OUT = flag('out', path.join('artifacts', 'gap-sweep'));

/// The set: the local testsite, then real sites by kind. Every row is
/// `[name, kind, url]`.
export const PAGES = [
  ['testsite', 'local', `${LOCAL}/`],
  ['example', 'plain HTML', 'https://example.com/'],
  ['cern', 'plain HTML (1992)', 'http://info.cern.ch/hypertext/WWW/TheProject.html'],
  ['lite-cnn', 'news', 'https://lite.cnn.com/'],
  ['npr-text', 'news article', 'https://text.npr.org/nx-s1-6066553'],
  ['bbc-news', 'news', 'https://www.bbc.com/news'],
  ['guardian', 'news', 'https://www.theguardian.com/international'],
  ['wikipedia', 'wiki', 'https://en.wikipedia.org/wiki/Rust_(programming_language)'],
  ['rust-book', 'docs', 'https://doc.rust-lang.org/book/ch01-01-installation.html'],
  ['mdn-table', 'docs', 'https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/table'],
  ['python-docs', 'docs (tables)', 'https://docs.python.org/3/library/datetime.html'],
  ['tailwind-docs', 'docs (utility CSS)', 'https://tailwindcss.com/docs/installation'],
  ['sqlite-docs', 'docs', 'https://www.sqlite.org/datatype3.html'],
  ['bootstrap-docs', 'docs (flexbox)', 'https://getbootstrap.com/docs/5.3/getting-started/introduction/'],
  ['markdown-guide', 'docs (markdown)', 'https://www.markdownguide.org/basic-syntax/'],
  ['dawn-product', 'shop product', 'https://theme-dawn-demo.myshopify.com/products/puff-olive-leaf'],
  ['dawn-collection', 'shop category', 'https://theme-dawn-demo.myshopify.com/collections/all'],
  ['hackernews', 'forum', 'https://news.ycombinator.com/'],
  ['lobsters', 'forum', 'https://lobste.rs/'],
  ['stackoverflow', 'Q&A', 'https://stackoverflow.com/questions'],
  ['reddit', 'social', 'https://www.reddit.com/r/programming/'],
  ['youtube', 'video', 'https://www.youtube.com/'],
  ['govuk', 'government', 'https://www.gov.uk/'],
  ['usagov', 'government', 'https://www.usa.gov/'],
  ['iana-root', 'table-heavy', 'https://www.iana.org/domains/root/db'],
  ['w3c-css2', 'table-heavy', 'https://www.w3.org/TR/CSS2/propidx.html'],
  ['craigslist', 'link lists', 'https://www.craigslist.org/about/sites'],
  ['danluu', 'static blog', 'https://danluu.com/'],
  ['paulgraham', 'old table layout', 'https://www.paulgraham.com/greatwork.html'],
  ['openbsd-faq', 'plain article', 'https://www.openbsd.org/faq/faq1.html'],
  ['debian', 'org site', 'https://www.debian.org/'],
  ['rust-lang', 'marketing', 'https://www.rust-lang.org/'],
  ['gridbyexample', 'CSS grid', 'https://gridbyexample.com/examples/'],
  ['voidhosting', 'hosting site', 'https://voidhosting.vip/'],
  ['dash-voidhosting', 'web app', 'https://dash.voidhosting.vip/'],
  ['github-login', 'login form', 'https://github.com/login'],
];

// One probe, evaluated after the page settles. It returns one line of JSON, so
// the CLI's own output is not parsed.
const PROBE = `(function(){
  var b = document.body;
  var text = b ? (b.innerText || '') : '';
  var words = text.trim().split(/\\s+/).filter(function(w){ return w.length > 0; }).length;
  var els = document.querySelectorAll('*').length;
  var imgs = document.images, bad = 0, loaded = 0;
  for (var i = 0; i < imgs.length; i++) {
    if (imgs[i].complete && imgs[i].naturalWidth > 0) loaded++; else bad++;
  }
  var de = document.documentElement;
  var fonts = 0;
  try { fonts = document.fonts ? document.fonts.size : 0; } catch (e) { fonts = -1; }
  return JSON.stringify({
    title: document.title,
    words: words,
    els: els,
    h: de.scrollHeight,
    vw: window.innerWidth,
    sw: de.scrollWidth,
    img: imgs.length,
    imgLoaded: loaded,
    imgBad: bad,
    fonts: fonts
  });
})()`;

const sites = PAGES.filter(([name]) => !ONLY || ONLY.split(',').includes(name));

const sha = (() => {
  const head = spawnSync('git', ['rev-parse', '--short', 'HEAD'], { encoding: 'utf8' }).stdout.trim();
  const dirty =
    spawnSync('git', ['status', '--porcelain'], { encoding: 'utf8' }).stdout.trim() !== '';
  return dirty ? `${head}-dirty` : head;
})();

const rows = [];
for (const [name, kind, url] of sites) {
  const started = Date.now();
  const run = spawnSync(
    BIN,
    ['eval', url, PROBE, '--width', '1024', '--height', '768', '--wait', String(WAIT), '--after', String(AFTER)],
    { encoding: 'utf8', timeout: TIMEOUT, maxBuffer: 64 * 1024 * 1024 },
  );
  const ms = Date.now() - started;
  const stderr = run.stderr || '';
  const errors = stderr.split('\n').filter((l) => l.startsWith('error: '));
  const consoleLines = stderr.split('\n').filter((l) => l.startsWith('console: '));
  let probe = null;
  for (const line of (run.stdout || '').split('\n')) {
    const start = line.indexOf('{"title"');
    if (start >= 0) {
      try {
        probe = JSON.parse(line.slice(start));
      } catch {
        probe = null;
      }
    }
  }
  const overflow = probe ? Math.max(0, probe.sw - probe.vw) : null;
  const row = {
    name,
    kind,
    url,
    ms,
    exit: run.status,
    parsed: !!probe && probe.els > 20,
    title: probe ? probe.title : '',
    words: probe ? probe.words : 0,
    els: probe ? probe.els : 0,
    height: probe ? probe.h : 0,
    overflow,
    images: probe ? probe.img : 0,
    imagesLoaded: probe ? probe.imgLoaded : 0,
    imagesBad: probe ? probe.imgBad : 0,
    fonts: probe ? probe.fonts : 0,
    jsErrors: errors.length,
    errors: errors.slice(0, 8),
    consoleErrors: consoleLines.filter((l) => /console: (error|warn)/.test(l)).slice(0, 5),
  };
  row.layoutOk = row.parsed && overflow !== null && overflow <= 4 && row.height >= 400;
  row.readable = row.parsed && row.words >= 100;
  rows.push(row);
  console.log(
    `${String(rows.length).padStart(2)}/${sites.length} ${name.padEnd(16)} words=${String(row.words).padStart(5)} err=${row.jsErrors} overflow=${String(row.overflow).padStart(4)} ${row.readable ? 'readable' : 'THIN'} ${ms}ms`,
  );
}

fs.mkdirSync(OUT, { recursive: true });
const report = { commit: sha, generated: new Date().toISOString(), wait: WAIT, after: AFTER, sites: rows };
fs.writeFileSync(path.join(OUT, 'report.json'), JSON.stringify(report, null, 2));

const count = (f) => rows.filter(f).length;
const lines = [
  `# Gap sweep — ${sha}, ${rows.length} pages, 1024x768, wait ${WAIT}ms`,
  '',
  `parsed ${count((r) => r.parsed)}/${rows.length} · layout ok ${count((r) => r.layoutOk)}/${rows.length} · readable ${count((r) => r.readable)}/${rows.length} · pages with JS errors ${count((r) => r.jsErrors > 0)}`,
  '',
  '| page | kind | words | overflow | imgs | JS errors | readable |',
  '| --- | --- | ---: | ---: | ---: | ---: | --- |',
  ...rows.map(
    (r) =>
      `| ${r.name} | ${r.kind} | ${r.words} | ${r.overflow ?? '-'} | ${r.imagesLoaded}/${r.images} | ${r.jsErrors} | ${r.readable ? 'yes' : 'no'} |`,
  ),
];
fs.writeFileSync(path.join(OUT, 'report.md'), lines.join('\n') + '\n');

// Error signatures, grouped so a breadth number falls out of them.
const sig = new Map();
for (const row of rows) {
  for (const e of row.errors) {
    const key = e
      .replace(/^error: /, '')
      .replace(/"[^"]*"/g, '"…"')
      .replace(/\d+/g, 'N')
      .slice(0, 120);
    if (!sig.has(key)) sig.set(key, new Set());
    sig.get(key).add(row.name);
  }
}
const ranked = [...sig.entries()]
  .map(([key, pages]) => ({ key, pages: pages.size, names: [...pages].sort() }))
  .sort((a, b) => b.pages - a.pages || a.key.localeCompare(b.key));
fs.writeFileSync(path.join(OUT, 'errors.json'), JSON.stringify(ranked, null, 2));
console.log('\nJS error signatures by breadth:');
for (const r of ranked.slice(0, 20)) console.log(`  ${String(r.pages).padStart(2)}  ${r.key}`);
