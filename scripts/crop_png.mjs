// Crop a full-page screenshot with Chromium (useful for reviewing captures
// that are taller than the image viewer's limit).
//
//   node scripts/crop_png.mjs artifacts/realpages/veyra-gridbyexample-1024x768.png /tmp/crop.png 0 1200
//
// y is in pixels, measured from the top of the original image. The output is
// the image at its native width and the requested height.
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const [image, out, yArg = '0', hArg = '1200'] = process.argv.slice(2);
if (!image || !out) {
  console.error('usage: crop_png.mjs <image.png> <out.png> [y] [height]');
  process.exit(2);
}
const y = Math.max(0, Number(yArg) || 0);
const height = Math.max(1, Number(hArg) || 1200);
const abs = path.resolve(image);
const size = execFileSync('file', [abs], { encoding: 'utf8' });
const m = size.match(/(\d+) x (\d+)/);
if (!m) throw new Error(`cannot read image size: ${size.trim()}`);
const width = Number(m[1]);
const html = path.join(path.dirname(out), `.crop-${process.pid}.html`);
fs.writeFileSync(
  html,
  `<!doctype html><meta charset=utf-8><style>html,body{margin:0;background:#fff}img{display:block;width:${width}px;height:auto;margin-top:-${y}px}</style><img src="file://${abs}">`,
);
const browser = await chromium.launch({ args: ['--no-sandbox', '--allow-file-access-from-files'] });
try {
  const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 1 });
  await page.goto(`file://${html}`, { waitUntil: 'load' });
  await page.screenshot({ path: out });
  console.log(`${out}: ${width}x${height} from y=${y}`);
} finally {
  await browser.close();
  fs.rmSync(html, { force: true });
}
