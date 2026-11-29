import { chromium } from 'playwright';
const sels = ['ytd-app', '#page-manager', 'ytd-rich-item-renderer'];
const props = ['ytd-app','#page-manager','ytd-rich-item-renderer'];
const b = await chromium.launch({ args: ['--no-sandbox'] });
const p = await b.newPage({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 });
await p.goto('https://www.youtube.com', { waitUntil: 'networkidle', timeout: 90000 });
await p.waitForTimeout(3000);
await p.evaluate(() => window.scrollTo(0, 0));
await p.screenshot({ path: 'artifacts/yt-playwright-1280x800.png' });
const data = await p.evaluate((sels) => {
  const fields = ['display','position','width','height','minHeight','padding','margin','flexDirection','flex','gridTemplateColumns'];
  const out = { url: location.href, scrollY: window.scrollY, dpr: window.devicePixelRatio, viewport: [innerWidth, innerHeight], nodes: {} };
  for (const sel of sels) {
    const els = [...document.querySelectorAll(sel)];
    const el = els[0];
    const entry = { count: els.length, rect: null, styles: null, vars: {} };
    if (el) {
      const r = el.getBoundingClientRect();
      entry.rect = { x: r.x, y: r.y, width: r.width, height: r.height };
      const cs = getComputedStyle(el);
      entry.styles = {};
      for (const f of fields) entry.styles[f] = cs[f];
      let n = el;
      while (n && n.nodeType === 1) {
        const ns = getComputedStyle(n);
        for (let i = 0; i < ns.length; i++) { const k = ns[i]; if (k.startsWith('--')) { const v = ns.getPropertyValue(k).trim(); entry.vars[k] = { value: v, source: n.tagName.toLowerCase() + (n.id ? '#' + n.id : '') }; } }
        n = n.parentElement;
      }
      entry.childHeights = els.slice(0, 12).map(e => e.getBoundingClientRect().height);
    }
    out.nodes[sel] = entry;
  }
  return out;
}, sels);
const fs = await import('fs');
fs.writeFileSync('artifacts/yt-playwright-dump.json', JSON.stringify(data, null, 2));
await b.close();
