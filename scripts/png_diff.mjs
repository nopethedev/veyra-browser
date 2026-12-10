// Pixel diff between two PNGs, in the same Chromium that decodes the goldens.
//
//   node scripts/png_diff.mjs before.png after.png [--json]
//
// Prints the pixel count that differs on any channel, the share of the image
// that is, and the largest single-channel delta. `--json` prints one line.
import { createRequire } from 'node:module';
import fs from 'node:fs';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const [a, b] = process.argv.slice(2).filter((x) => !x.startsWith('--'));
const json = process.argv.includes('--json');
if (!a || !b) {
  console.error('usage: png_diff.mjs <before.png> <after.png> [--json]');
  process.exit(2);
}
const url = (p) => `data:image/png;base64,${fs.readFileSync(p).toString('base64')}`;

const browser = await chromium.launch();
const page = await browser.newPage();
const result = await page.evaluate(async ([ua, ub]) => {
  const load = async (src) => {
    const img = new Image();
    img.src = src;
    await img.decode();
    const c = document.createElement('canvas');
    c.width = img.naturalWidth;
    c.height = img.naturalHeight;
    const g = c.getContext('2d', { willReadFrequently: true });
    g.drawImage(img, 0, 0);
    return { w: c.width, h: c.height, d: g.getImageData(0, 0, c.width, c.height).data };
  };
  const pa = await load(ua);
  const pb = await load(ub);
  if (pa.w !== pb.w || pa.h !== pb.h) {
    return { sizeMismatch: true, a: [pa.w, pa.h], b: [pb.w, pb.h] };
  }
  let pixels = 0;
  let max = 0;
  let sum = 0;
  let total = pa.w * pa.h;
  for (let i = 0; i < pa.d.length; i += 4) {
    let diff = 0;
    for (let k = 0; k < 3; k++) diff = Math.max(diff, Math.abs(pa.d[i + k] - pb.d[i + k]));
    if (diff > 0) pixels++;
    if (diff > max) max = diff;
    sum += diff;
  }
  return { w: pa.w, h: pa.h, pixels, total, share: pixels / total, max, mean: sum / total };
}, [url(a), url(b)]);
await browser.close();

if (json) {
  console.log(JSON.stringify(result));
} else if (result.sizeMismatch) {
  console.log(`size mismatch: ${result.a.join('x')} vs ${result.b.join('x')}`);
} else {
  console.log(
    `${result.w}x${result.h}: ${result.pixels} of ${result.total} pixels differ ` +
      `(${(result.share * 100).toFixed(2)}%), max channel delta ${result.max}/255, ` +
      `mean ${result.mean.toFixed(3)}/255`,
  );
}
