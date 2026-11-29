import { chromium } from 'playwright';
const b = await chromium.launch({ args: ['--no-sandbox','--disable-gpu','--disable-dev-shm-usage','--single-process'] });
b.on('disconnected', () => console.log('DISCONNECTED'));
const p = await b.newPage({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 });
p.on('crash', () => console.log('PAGE CRASH'));
try {
  await p.goto('https://www.youtube.com', { waitUntil: 'commit', timeout: 60000 });
  console.log('committed');
  await p.waitForTimeout(8000);
  console.log('title', await p.title());
  console.log('items', await p.evaluate(() => document.querySelectorAll('ytd-rich-item-renderer').length));
} catch (e) { console.log('ERR', String(e).split('\n')[0]); }
await b.close().catch(()=>{});
