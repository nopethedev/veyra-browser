// Sharpness of text in a zoomed render, compared with scaled bitmaps.
//
//   node scripts/zoom_sharpness.mjs <native-200.png> <shot-100.png> <native-512.png>
//        [--x 40] [--y 40] [--w 420] [--h 200]
//
// The first image is the page rasterised with zoom 200% (2 device pixels per
// CSS pixel). The second is the same page at 100%, so its CSS box is at half
// the size; the script crops that box and upscales it 2x with bilinear
// filtering, which is what "a scaled-up bitmap" means. The third is the page
// laid out natively at the 512px CSS viewport with 1 device pixel per CSS
// pixel, also upscaled 2x.
//
// For each, it counts ink pixels (luma < 235), solid ink (luma < 64) and the
// mid-tone edge pixels between them, over the same 840x400 window region. A
// re-raster keeps glyph cores solid; an upscale smears them into mid-tones, so
// the solid share of the ink is the number to compare.
import { createRequire } from 'node:module';
import fs from 'node:fs';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const args = process.argv.slice(2);
const files = args.filter((a) => !a.startsWith('--'));
const flag = (name, fallback) => {
  const i = args.indexOf(`--${name}`);
  return i >= 0 ? Number(args[i + 1]) : fallback;
};
if (files.length < 2) {
  console.error('usage: zoom_sharpness.mjs <native-200.png> <shot-100.png> [native-512.png] [--x --y --w --h]');
  process.exit(2);
}
const box = { x: flag('x', 40), y: flag('y', 40), w: flag('w', 420), h: flag('h', 200) };

const dataUrl = (p) => `data:image/png;base64,${fs.readFileSync(p).toString('base64')}`;

const browser = await chromium.launch();
const page = await browser.newPage();
const result = await page.evaluate(async ({ urls, box }) => {
  const load = async (src) => {
    const img = new Image();
    img.src = src;
    await img.decode();
    const canvas = document.createElement('canvas');
    canvas.width = img.naturalWidth;
    canvas.height = img.naturalHeight;
    const ctx = canvas.getContext('2d');
    ctx.drawImage(img, 0, 0);
    return { ctx, w: canvas.width, h: canvas.height };
  };

  // Crop a box and scale it to 2x its CSS size (the region every image is
  // measured in: box.w * 2 by box.h * 2).
  // `scale` is device pixels per CSS pixel in the source image: 2 for the
  // zoom-200 render, 1 for a 100% render. The CSS box is the same in all of
  // them, so this maps it to one 840x400 comparison region.
  const scaled = (img, scale) => {
    const canvas = document.createElement('canvas');
    canvas.width = box.w * 2;
    canvas.height = box.h * 2;
    const ctx = canvas.getContext('2d');
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(
      img.ctx.canvas,
      box.x * scale,
      box.y * scale,
      box.w * scale,
      box.h * scale,
      0,
      0,
      canvas.width,
      canvas.height
    );
    return ctx.getImageData(0, 0, canvas.width, canvas.height);
  };

  const metrics = (data) => {
    let ink = 0;
    let solid = 0;
    let edge = 0;
    let gradient = 0;
    let pairs = 0;
    const luma = new Float32Array(data.width * data.height);
    for (let i = 0; i < luma.length; i++) {
      const r = data.data[i * 4];
      const g = data.data[i * 4 + 1];
      const b = data.data[i * 4 + 2];
      luma[i] = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }
    for (let i = 0; i < luma.length; i++) {
      const v = luma[i];
      if (v < 235) {
        ink++;
        if (v < 64) solid++;
        else edge++;
      }
    }
    for (let y = 0; y < data.height; y++) {
      for (let x = 1; x < data.width; x++) {
        const i = y * data.width + x;
        const a = luma[i - 1];
        const b = luma[i];
        if (a < 235 && b < 235) {
          gradient += Math.abs(a - b);
          pairs++;
        }
      }
    }
    return {
      ink,
      solid,
      edge,
      solidShare: ink ? +(solid / ink).toFixed(4) : 0,
      edgeShare: ink ? +(edge / ink).toFixed(4) : 0,
      meanInkGradient: pairs ? +(gradient / pairs).toFixed(2) : 0,
    };
  };

  const images = [];
  for (const url of urls) {
    if (!url) continue;
    images.push(await load(url));
  }
  const zoom200 = scaled(images[0], 2);
  const upscaled100 = scaled(images[1], 1);
  const upscaledNative = images[2] ? scaled(images[2], 1) : null;
  return {
    region: { ...box, measured: `${box.w * 2}x${box.h * 2}` },
    reRaster: metrics(zoom200),
    upscaleOf100: metrics(upscaled100),
    upscaleOfNativeSmall: upscaledNative ? metrics(upscaledNative) : null,
  };
}, { urls: files.map(dataUrl), box });

console.log(JSON.stringify(result, null, 2));
await browser.close();
