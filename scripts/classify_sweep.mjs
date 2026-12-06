// Add cause buckets to a real-page sweep report.
//
//   node scripts/classify_sweep.mjs artifacts/realpages-after/report.json
//
// The pixel classifier is a small Rust example so it can read the large PNGs
// without adding a JavaScript image dependency:
//   cargo build --release -p veyra-paint --example diff_classes
//
// Each capture gets `classes` (differing pixels and row bands per cause), and
// the report gets a page-count/area ranking. `lite-cnn` is left out of the
// ranking because its content changed between captures.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

const reportPath = process.argv[2] || 'artifacts/realpages-after/report.json';
const binary = process.env.DIFF_CLASSES || 'target/release/examples/diff_classes';
if (!fs.existsSync(reportPath)) {
  console.error(`no report at ${reportPath}`);
  process.exit(2);
}
if (!fs.existsSync(binary)) {
  console.error(`missing ${binary}; build with: cargo build --release -p veyra-paint --example diff_classes`);
  process.exit(2);
}
const report = JSON.parse(fs.readFileSync(reportPath, 'utf8'));
const stable = (s) => s.name !== 'lite-cnn';
let done = 0;
for (const site of report.sites) {
  if (!site.chrome?.screenshot || !site.veyra?.screenshot) continue;
  if (!fs.existsSync(site.chrome.screenshot) || !fs.existsSync(site.veyra.screenshot)) {
    console.error(`skip ${site.name}: screenshot missing`);
    continue;
  }
  const out = execFileSync(binary, [site.chrome.screenshot, site.veyra.screenshot], {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  site.classes = JSON.parse(out);
  done++;
}

const names = new Set();
for (const site of report.sites) {
  if (!stable(site) || !site.classes) continue;
  for (const name of Object.keys(site.classes.classes)) names.add(name);
}
const ranking = [...names].map((name) => {
  let pages = 0;
  let pixels = 0;
  const hit = [];
  for (const site of report.sites) {
    if (!stable(site) || !site.classes) continue;
    const c = site.classes.classes[name];
    if (!c || !c.pixels) continue;
    pages++;
    pixels += c.pixels;
    hit.push(`${site.name}@${site.viewport.split('x')[0]}`);
  }
  return { name, pages, pixels, pagesHit: hit };
});
ranking.sort((a, b) => b.pages - a.pages || b.pixels - a.pixels);
report.causeRanking = ranking;
report.causeMethod =
  '24-row bands; local ±10px shift matching, ink-gap and colour-only tests. Each band is assigned whole to its dominant cause, so areas are approximate. Ranking uses the 60 captures with stable content (lite-cnn excluded).';

// A page can contain every text sub-class somewhere (a heading, one wrapped
// line, an icon). Counting any band makes every class appear on almost every
// page, which is what blurred the old text-size-weight bucket. Count the
// sub-class that covers the most differing text pixels on each capture, and
// report that as the page's text class.
const TEXT_CLASSES = [
  'advance-width',
  'line-wrap-breakpoint',
  'genuine-size-mismatch',
  'font-fallback',
  'text-rasterisation',
];
const textPages = new Map(TEXT_CLASSES.map((name) => [name, []]));
for (const site of report.sites) {
  if (!stable(site) || !site.classes) continue;
  let best = null;
  for (const name of TEXT_CLASSES) {
    const pixels = site.classes.classes[name]?.pixels || 0;
    if (pixels > 0 && (!best || pixels > best.pixels)) best = { name, pixels };
  }
  if (!best) continue;
  site.textClass = best.name;
  site.textClassPixels = best.pixels;
  textPages.get(best.name).push(`${site.name}@${site.viewport.split('x')[0]}`);
}
report.textClassRanking = TEXT_CLASSES.map((name) => ({
  name,
  pages: textPages.get(name).length,
  pagesHit: textPages.get(name),
})).sort((a, b) => b.pages - a.pages || a.name.localeCompare(b.name));
report.textClassMethod =
  'For each stable capture, the text sub-class with the largest differing area wins; a page is counted once. font-fallback is only emitted when the two sides have glyph geometry but no comparable horizontal extent; a missing face cannot be distinguished from FreeType/fontdue rasterisation by pixels alone.';
fs.writeFileSync(reportPath, JSON.stringify(report, null, 2));

const esc = (s) => String(s).replace(/\|/g, '\\|');
const errorKind = (m) =>
  /network error|HTTP \d|failed to fetch|stylesheet .*: |image .*: /i.test(m)
    ? 'network'
    : /uncaught|script error|module error|ReferenceError|TypeError|SyntaxError|RangeError|throw:/i.test(m)
      ? 'js'
      : 'other';
const lines = [
  '# Real-page compatibility sweep',
  '',
  `Generated ${report.generatedAt} at 1024x768 and 1440x900.`,
  '',
  'Full-page screenshots, Chromium via Playwright and Veyra via `veyra shot --full-page`. Diffs use `shotdiff --pad`; document heights can differ.',
  '',
  'Cause buckets: 24-row bands, local ±10px shift matching, ink-gap and colour-only tests. A band is assigned whole to its dominant cause, so areas are approximate.',
  '',
  '## Cause ranking (60 stable captures)',
  '',
  '| cause | pages | differing pixels | pages hit |',
  '|---|---:|---:|---|',
];
for (const r of ranking) {
  const hit = r.pagesHit.length > 8 ? r.pagesHit.slice(0, 8).join(', ') + ` … (+${r.pagesHit.length - 8})` : r.pagesHit.join(', ');
  lines.push(`| ${r.name} | ${r.pages} | ${r.pixels.toLocaleString('en-US')} | ${esc(hit)} |`);
}
lines.push(
  '',
  'Ranking is by page count first, then total differing area. The median capture row is the target: a class present on most pages outranks a large error on one site.',
  '',
  '## Text sub-classes (one class per capture)',
  '',
  '| sub-class | pages | pages hit |',
  '|---|---:|---|',
);
for (const r of report.textClassRanking) {
  const hit = r.pagesHit.length > 8 ? r.pagesHit.slice(0, 8).join(', ') + ` … (+${r.pagesHit.length - 8})` : r.pagesHit.join(', ');
  lines.push(`| ${r.name} | ${r.pages} | ${esc(hit)} |`);
}
lines.push(
  '',
  report.textClassMethod,
  '',
  '| page | viewport | diff % | Chromium height | Veyra height | Veyra JS / network errors | Chromium uncaught | Chromium failed requests | dominant cause | worst rows | causes |',
  '|---|---|---:|---:|---:|---:|---:|---:|---|---|---|',
);
for (const e of report.sites) {
  const counts = e.classes?.classes || {};
  const worst = Object.entries(counts).sort((a, b) => (b[1].pixels || 0) - (a[1].pixels || 0))[0];
  const rows = worst?.[1]?.rows || [];
  const total = e.classes?.totalDiff || 0;
  const share = worst && total ? ` (${((worst[1].pixels / total) * 100).toFixed(0)}%)` : '';
  const errors = e.veyra.errors || [];
  const js = errors.filter((m) => errorKind(m) === 'js').length;
  const net = errors.filter((m) => errorKind(m) === 'network').length;
  lines.push(
    `| ${e.label} | ${e.viewport} | ${e.diff?.diffPct ?? '—'} | ${e.chrome.size?.height ?? '—'} | ${e.veyra.size?.height ?? '—'} | ${js} / ${net} | ${e.chrome.pageErrors.length} | ${e.chrome.failedRequests.length + e.chrome.httpErrors.length} | ${worst ? worst[0] + share : '—'} | ${rows.length ? `${rows[0][0]}–${rows[rows.length - 1][1]}px` : '—'} | ${(e.causes || []).join(' ')} |`,
  );
}
lines.push('', 'JSON with every error message, request failure, diff region and class band: `report.json`.');
fs.writeFileSync(reportPath.replace(/\.json$/, '') + '.md', lines.join('\n') + '\n');
console.log(`classified ${done} captures; top causes:`);
for (const r of ranking.slice(0, 8)) console.log(`  ${r.name}: ${r.pages} pages, ${r.pixels} px`);
