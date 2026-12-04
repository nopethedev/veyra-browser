// Run one JS expression in Chromium and in Veyra on the same URL and print both
// results side by side.
//
//   node scripts/probe.mjs <url> '<js expression returning JSON-able value>' [--wait=ms] [--only=chromium|veyra]
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';

const args = process.argv.slice(2);
const pos = args.filter((a) => !a.startsWith('--'));
const [url, expr] = pos;
const flag = (n, d) => {
  const h = args.find((a) => a.startsWith(`--${n}=`));
  return h ? h.split('=').slice(1).join('=') : d;
};
const WAIT = Number(flag('wait', 4000));
const ONLY = flag('only', '');
const wrapped = `(function(){ try { return JSON.stringify((function(){ return (${expr}); })()); } catch (e) { return 'ERR ' + e; } })()`;

if (ONLY !== 'veyra') {
  const pw = await chromium.launch();
  const page = await pw.newPage({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1,
    userAgent: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36' });
  await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 60000 });
  await page.waitForTimeout(WAIT);
  console.log('chromium:', await page.evaluate(wrapped));
  await pw.close();
}
if (ONLY !== 'chromium') {
  const out = execFileSync('./target/release/veyra',
    ['eval', url, wrapped, '--wait', String(WAIT), '--width', '1280', '--height', '800'],
    { encoding: 'utf8', timeout: 400000, maxBuffer: 64 << 20 });
  const lines = out.trim().split('\n');
  console.log('veyra:   ', lines[lines.length - 1]);
}
