import { chromium } from 'playwright';
const b = await chromium.launch({ args: ['--no-sandbox','--disable-dev-shm-usage','--disable-features=Vulkan,UseSkiaRenderer','--disable-software-rasterizer'] });
b.on('disconnected', () => console.log('DISCONNECTED'));
const ctx = await b.newContext({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 });
const p = await ctx.newPage();
p.on('crash', () => console.log('PAGE CRASH'));
try {
  await p.goto('https://www.youtube.com', { waitUntil: 'domcontentloaded', timeout: 60000 });
  console.log('loaded dom');
  await p.waitForTimeout(6000);
  console.log('items', await p.evaluate(() => document.querySelectorAll('ytd-rich-item-renderer').length));
  await p.screenshot({ path: 'artifacts/yt-playwright-1280x800.png' });
  console.log('shot ok');
} catch (e) { console.log('ERR', String(e).split('\n')[0]); }
await b.close().catch(()=>{});
