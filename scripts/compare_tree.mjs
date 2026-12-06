// Whole-document geometry diff: every element's client rect in Chromium vs Veyra.
//
//   node scripts/compare_tree.mjs https://en.wikipedia.org/wiki/Main_Page
//   node scripts/compare_tree.mjs https://developer.mozilla.org/en-US/ --top=40
//
// The selector-level script (compare_sites.mjs) says *that* a page is off; this
// one says *which box* is off, which is what a layout fix needs. Elements are
// keyed by their child-index path from <body>, so paths line up across engines
// as long as the parsed DOM matches. Both sides scroll to the top first; rects
// are therefore document-relative for the un-transformed case.
//
// Needs the release binary and Playwright's Chromium; in a bare sandbox run it
// with
//   LD_LIBRARY_PATH=artifacts/sysroot/usr/lib/x86_64-linux-gnu \
//   FONTCONFIG_FILE=artifacts/fonts.conf node scripts/compare_tree.mjs <url>
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';

const args = process.argv.slice(2);
const url = args.find((a) => !a.startsWith('--'));
if (!url) {
  console.error('usage: node scripts/compare_tree.mjs <url> [--top=N] [--min=px] [--wait=ms] [--width=px] [--height=px] [--by-height]');
  process.exit(2);
}
const flag = (name, fallback) => {
  const hit = args.find((a) => a.startsWith(`--${name}=`));
  return hit ? Number(hit.split('=')[1]) : fallback;
};
const TOP = flag('top', 30);
const MIN = flag('min', 1);
const WAIT = flag('wait', 6000);
const MAX = flag('max', 4000);
const FIRST = flag('first', 0);
const BY_HEIGHT = args.includes('--by-height');
const WIDTH = flag('width', 1280);
const HEIGHT = flag('height', 800);

// Two copies of the same sampler; the Veyra CLI returns whatever the script
// evaluates to, so this has to be self-contained and side-effect free. One
// depth-first walk assigns every element its child-index path: asking each
// element for its ancestor chain is quadratic (and, through `children`, makes a
// wrapper per sibling per element), which is what made a first version of this
// script time out on MDN.
const SAMPLER = `(function(){
  window.scrollTo(0, 0);
  const out = [];
  const rnd = (v) => Math.round(v * 10) / 10;
  const walk = (el, path) => {
    const kids = el.children;
    for (let i = 0; i < kids.length && out.length < ${MAX}; i++) {
      const c = kids[i];
      const p = path === null ? '' + i : path + '/' + i;
      const r = c.getBoundingClientRect();
      out.push({
        p: p,
        t: c.tagName.toLowerCase(),
        c: typeof c.className === 'string' ? c.className.slice(0, 60) : '',
        i: c.id || '',
        x: rnd(r.x), y: rnd(r.y), w: rnd(r.width), h: rnd(r.height),
      });
      walk(c, p);
    }
  };
  walk(document.body, null);
  return JSON.stringify({ url: location.href, count: document.querySelectorAll('body *').length, nodes: out });
})()`;

const pw = await chromium.launch();
const page = await pw.newPage({
  userAgent:
    'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36',
  viewport: { width: WIDTH, height: HEIGHT },
  deviceScaleFactor: 1,
});
await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 60000 });
await page.waitForTimeout(WAIT);
const theirs = JSON.parse(await page.evaluate(SAMPLER));
await page.close();
await pw.close();

// VEYRA_BIN compares another build (an older commit, say) against Chromium.
const out = execFileSync(
  process.env.VEYRA_BIN || './target/release/veyra',
  ['eval', url, SAMPLER, '--wait', String(WAIT), '--width', String(WIDTH), '--height', String(HEIGHT)],
  { encoding: 'utf8', timeout: 270000, maxBuffer: 64 * 1024 * 1024 },
);
const line = out.split('\n').reverse().find((l) => l.startsWith('{"url"'));
if (!line) {
  console.error('veyra produced no JSON result:\n' + out.slice(-2000));
  process.exit(1);
}
const ours = JSON.parse(line);

const label = (n) => `${n.t}${n.i ? '#' + n.i : ''}${n.c ? '.' + n.c.trim().split(/\s+/).join('.') : ''}`;
const byPath = new Map(ours.nodes.map((n) => [n.p, n]));
const tagByPath = new Map(theirs.nodes.map((n) => [n.p, n.t]));
// SVG children are rasterised as part of their root <svg> here, so their own
// client rects are empty; report them apart so page-layout bugs stand out.
const inSvg = (path) => {
  let p = path;
  while (p.length) {
    if (tagByPath.get(p) === 'svg') return true;
    p = p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '';
  }
  return false;
};
const diffs = [];
const svgDiffs = [];
let matched = 0;
let onlyTheirs = 0;
for (const a of theirs.nodes) {
  const b = byPath.get(a.p);
  if (!b) {
    onlyTheirs++;
    continue;
  }
  matched++;
  const d = {
    x: b.x - a.x,
    y: b.y - a.y,
    w: b.w - a.w,
    h: b.h - a.h,
  };
  const worst = Math.max(Math.abs(d.x), Math.abs(d.y), Math.abs(d.w), Math.abs(d.h));
  if (worst >= MIN) {
    (inSvg(a.p) ? svgDiffs : diffs).push({ path: a.p, el: label(a), ours: b, theirs: a, d, worst });
  }
  if (diffs.length + svgDiffs.length > 20000) break;
}
const rank = (e) => (BY_HEIGHT ? Math.abs(e.d.h) : e.worst);
diffs.sort((a, b) => rank(b) - rank(a));
svgDiffs.sort((a, b) => rank(b) - rank(a));

const share = (list, k) => `${list.filter((x) => Math.abs(x.d[k]) >= 1).length}`;
console.log(`${url}`);
console.log(
  `elements: chromium=${theirs.count} veyra=${ours.count} matched=${matched} only-in-chromium=${onlyTheirs} off=${diffs.length} non-svg + ${svgDiffs.length} svg (>=${MIN}px)`,
);
console.log(`off by property: x=${share(diffs, 'x')} y=${share(diffs, 'y')} w=${share(diffs, 'w')} h=${share(diffs, 'h')}`);
console.log(`\nlargest deltas (veyra - chromium):`);
for (const e of diffs.slice(0, TOP)) {
  console.log(
    `  ${e.worst.toFixed(1).padStart(7)}  ${e.el}  [${e.path}]  ` +
      `x${e.d.x >= 0 ? '+' : ''}${e.d.x.toFixed(1)} y${e.d.y >= 0 ? '+' : ''}${e.d.y.toFixed(1)} ` +
      `w${e.d.w >= 0 ? '+' : ''}${e.d.w.toFixed(1)} h${e.d.h >= 0 ? '+' : ''}${e.d.h.toFixed(1)}` +
      `  (veyra ${e.ours.x},${e.ours.y} ${e.ours.w}x${e.ours.h} / chromium ${e.theirs.x},${e.theirs.y} ${e.theirs.w}x${e.theirs.h})`,
  );
}
// `--first=N` lists the shallowest deltas in document order. A page whose
// content is pushed down by one box shows hundreds of y-only deltas, and the
// largest ones are all children of the box that is actually wrong; the first
// differing element is the one whose own height is off.
if (FIRST > 0) {
  const order = (a, b) => {
    const as = a.split('/').map(Number);
    const bs = b.split('/').map(Number);
    for (let i = 0; i < Math.min(as.length, bs.length); i++) {
      if (as[i] !== bs[i]) return as[i] - bs[i];
    }
    return as.length - bs.length;
  };
  console.log(`\nfirst deltas in document order:`);
  for (const e of [...diffs].sort((x, y) => order(x.path, y.path)).slice(0, FIRST)) {
    console.log(
      `  ${e.worst.toFixed(1).padStart(7)}  ${e.el}  [${e.path}]  ` +
        `x${e.d.x >= 0 ? '+' : ''}${e.d.x.toFixed(1)} y${e.d.y >= 0 ? '+' : ''}${e.d.y.toFixed(1)} ` +
        `w${e.d.w >= 0 ? '+' : ''}${e.d.w.toFixed(1)} h${e.d.h >= 0 ? '+' : ''}${e.d.h.toFixed(1)}` +
        `  (veyra ${e.ours.x},${e.ours.y} ${e.ours.w}x${e.ours.h} / chromium ${e.theirs.x},${e.theirs.y} ${e.theirs.w}x${e.theirs.h})`,
    );
  }
}

if (process.argv.includes('--svg')) {
  console.log(`\nSVG child deltas (veyra - chromium):`);
  for (const e of svgDiffs.slice(0, TOP)) {
    console.log(
      `  ${e.worst.toFixed(1).padStart(7)}  ${e.el}  [${e.path}]  ` +
        `x${e.d.x.toFixed(1)} y${e.d.y.toFixed(1)} w${e.d.w.toFixed(1)} h${e.d.h.toFixed(1)}` +
        `  (veyra ${e.ours.x},${e.ours.y} ${e.ours.w}x${e.ours.h} / chromium ${e.theirs.x},${e.theirs.y} ${e.theirs.w}x${e.theirs.h})`,
    );
  }
}

// The first element (document order) that is off is usually the cause: its
// ancestors are already correct, so the bug is in this box's own styles.
// The shallowest non-SVG box that is off is the one whose own styles explain
// the deltas below it.
const first = [...diffs].sort((a, b) => a.path.split('/').length - b.path.split('/').length)[0];
if (first) {
  console.log(`\nfirst (shallowest) divergence: ${first.el} [${first.path}]`);
  console.log(`  veyra:   ${first.ours.x},${first.ours.y} ${first.ours.w}x${first.ours.h}`);
  console.log(`  chromium:${first.theirs.x},${first.theirs.y} ${first.theirs.w}x${first.theirs.h}`);
}
