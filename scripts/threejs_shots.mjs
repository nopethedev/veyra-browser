// three.js in Chromium and Veyra: one lit, textured, shadowed scene per
// three.js version, screenshot in both engines and diffed.
//
//   node scripts/threejs_shots.mjs                    # r162 (WebGL 1) and latest
//   node scripts/threejs_shots.mjs 0.170.0 latest     # chosen versions
//
// r162 is the last release with a WebGL 1 fallback; Chromium is forced onto
// it for that version so both engines run the same path. Later versions need
// WebGL 2. Packages are fetched with `npm pack` into artifacts/three-lab/
// (gitignored). Veyra needs a Vulkan adapter (lavapipe works); Chromium gets
// SwiftShader. Output: artifacts/three-lab/{chrome,veyra,diff}-<version>.png
// and one summary line per version.
import { createRequire } from 'node:module';
import { execFile, execFileSync } from 'node:child_process';
import { promisify } from 'node:util';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';

const require = createRequire(import.meta.url);
// The page server runs in this process, so Veyra must be awaited, not run
// synchronously (a blocked event loop never answers its requests).
const run = promisify(execFile);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const OUT = path.resolve('artifacts', 'three-lab');
const VEYRA = path.resolve(process.env.VEYRA || 'target/release/veyra');
const SHOTDIFF = path.resolve('target/release/examples/shotdiff');
const args = process.argv.slice(2).filter((a) => !a.startsWith('--'));
const versions = args.length ? args : ['0.162.0', 'latest'];
// The phone pass is part of every run: the same scene, a tall narrow viewport.
// Veyra has no devicePixelRatio or backing-store scale, so both engines are
// paired at DPR 1; a Chromium-only 2.6x capture is reported separately as the
// size a real phone would rasterise.
const VIEWPORTS = [
  { name: 'desktop', w: 500, h: 400 },
  { name: 'phone', w: 412, h: 915 },
];
fs.mkdirSync(OUT, { recursive: true });

const SCENE = `export function build(THREE, renderer, aspect) {
  renderer.shadowMap.enabled = true;
  const scene = new THREE.Scene();
  scene.background = new THREE.Color(0x203040);
  scene.fog = new THREE.Fog(0x203040, 5, 20);
  const camera = new THREE.PerspectiveCamera(60, aspect, 0.1, 100);
  camera.position.set(2.5, 2, 3.5); camera.lookAt(0, 0, 0);
  const cube = new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1), new THREE.MeshStandardMaterial({ color: 0xff8040, roughness: 0.4, metalness: 0.2 }));
  cube.castShadow = true; scene.add(cube);
  const sph = new THREE.Mesh(new THREE.SphereGeometry(0.4, 24, 16), new THREE.MeshPhongMaterial({ color: 0x4080ff, shininess: 60 }));
  sph.position.set(-1.2, 0, 0.6); sph.castShadow = true; scene.add(sph);
  const data = new Uint8Array(4 * 4 * 4);
  for (let i = 0; i < 16; i++) { const c = ((i + (i >> 2)) & 1) ? 255 : 40; data.set([c, c, 255 - c, 255], i * 4); }
  const tex = new THREE.DataTexture(data, 4, 4); tex.magFilter = THREE.NearestFilter; tex.needsUpdate = true;
  const plane = new THREE.Mesh(new THREE.PlaneGeometry(5, 5), new THREE.MeshLambertMaterial({ map: tex }));
  plane.rotation.x = -Math.PI / 2; plane.position.y = -0.5; plane.receiveShadow = true; scene.add(plane);
  scene.add(new THREE.Points(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(1.2, 0.8, 0), new THREE.Vector3(1.4, 1, 0.2)]), new THREE.PointsMaterial({ color: 0xffff00, size: 8, sizeAttenuation: false })));
  scene.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(-2, 1.5, -1), new THREE.Vector3(2, 1.5, -1)]), new THREE.LineBasicMaterial({ color: 0xffffff })));
  scene.add(new THREE.AmbientLight(0xffffff, 0.3));
  const dl = new THREE.DirectionalLight(0xffffff, 2); dl.position.set(3, 5, 2); dl.castShadow = true; scene.add(dl);
  const pl = new THREE.PointLight(0xff60a0, 4, 10); pl.position.set(-1.5, 1.5, 1.5); scene.add(pl);
  return { scene, camera };
}
`;
fs.writeFileSync(path.join(OUT, 'scene.js'), SCENE);

function page(version, w, h) {
  return `<!doctype html><html><head><style>body{margin:0;background:#222;color:#fff;font:14px sans-serif}canvas{display:block}</style></head><body>
<div id=status>loading</div>
<script type=module>
import * as THREE from './${version}/package/build/three.module.js';
import { build } from './scene.js';
const st = document.getElementById('status');
try {
  const renderer = new THREE.WebGLRenderer({ antialias: false });
  renderer.setPixelRatio(1); renderer.setSize(${w}, ${h});
  document.body.appendChild(renderer.domElement);
  const { scene, camera } = build(THREE, renderer, ${w} / ${h});
  renderer.render(scene, camera);
  st.textContent = 'ok r' + THREE.REVISION + ' webgl' + (renderer.capabilities.isWebGL2 ? 2 : 1) + ' err=' + renderer.getContext().getError();
  document.title = st.textContent;
} catch (e) { st.textContent = 'ERR ' + e.message; }
</script></body></html>`;
}

for (const v of versions) {
  const dir = path.join(OUT, v);
  if (!fs.existsSync(path.join(dir, 'package', 'build', 'three.module.js'))) {
    fs.mkdirSync(dir, { recursive: true });
    const tgz = execFileSync('npm', ['pack', `three@${v}`, '--silent'], { cwd: dir }).toString().trim().split('\n').pop();
    execFileSync('tar', ['xzf', tgz], { cwd: dir });
  }
  for (const vp of VIEWPORTS) {
    // The status line sits above the canvas; clip it out of the diff by
    // rendering the scene at a fixed size below it.
    fs.writeFileSync(path.join(OUT, `scene-${v}-${vp.name}.html`), page(v, vp.w, vp.h - 20));
  }
}

const types = { '.html': 'text/html', '.js': 'text/javascript' };
const server = http.createServer((req, res) => {
  const file = path.join(OUT, decodeURIComponent(new URL(req.url, 'http://x').pathname));
  if (!file.startsWith(OUT) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) {
    res.writeHead(404); res.end(); return;
  }
  res.writeHead(200, { 'content-type': types[path.extname(file)] || 'application/octet-stream' });
  fs.createReadStream(file).pipe(res);
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}`;

// Chromium needs the project's fontconfig: without it a text block has a
// zero-height line box, the canvas below it starts 16 px higher than in Veyra,
// and the diff is dominated by that shift rather than by rendering.
if (!process.env.FONTCONFIG_FILE && fs.existsSync(path.resolve('artifacts/fonts.conf'))) {
  process.env.FONTCONFIG_FILE = path.resolve('artifacts/fonts.conf');
}
const browser = await chromium.launch({ args: ['--no-sandbox', '--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader'] });
for (const v of versions) {
  for (const vp of VIEWPORTS) {
    const url = `${base}/scene-${v}-${vp.name}.html`;
    const suffix = vp.name === 'desktop' ? '' : `-${vp.name}`;
    const ctx = await browser.newContext({ viewport: { width: vp.w, height: vp.h } });
    const p = await ctx.newPage();
    if (v === '0.162.0' || /^0\.1([0-5]\d|6[0-2])\./.test(v)) {
      // Keep Chromium on WebGL 1 for the releases that still fall back to it.
      await p.addInitScript(() => {
        const g = HTMLCanvasElement.prototype.getContext;
        HTMLCanvasElement.prototype.getContext = function (t, ...a) { return t === 'webgl2' ? null : g.call(this, t, ...a); };
      });
    }
    await p.goto(url);
    await p.waitForTimeout(2500);
    const chromeStatus = await p.evaluate(() => document.getElementById('status').textContent);
    const chromePng = path.join(OUT, `chrome-${v}${suffix}.png`);
    await p.screenshot({ path: chromePng });
    if (vp.name === 'phone') {
      // What a 2.6x phone actually rasterises; Veyra cannot match this yet.
      const hi = await browser.newContext({ viewport: { width: vp.w, height: vp.h }, deviceScaleFactor: 2.6 });
      const hp = await hi.newPage();
      await hp.goto(url);
      await hp.waitForTimeout(1500);
      await hp.screenshot({ path: path.join(OUT, `chrome-${v}-phone-dpr2.6.png`) });
      await hi.close();
    }
    await ctx.close();
    const veyraPng = path.join(OUT, `veyra-${v}${suffix}.png`);
    let veyraStatus;
    try {
      await run(VEYRA, ['shot', url, veyraPng, '--width', String(vp.w), '--height', String(vp.h), '--wait', '3000']);
      veyraStatus = (await run(VEYRA, ['eval', url, 'document.getElementById("status").textContent', '--width', String(vp.w), '--height', String(vp.h), '--wait', '3000'])).stdout.trim().split('\n').pop();
    } catch (e) {
      veyraStatus = `shot failed: ${String(e.stderr || e.message).trim().slice(0, 200)}`;
    }
    const diff = (await run(SHOTDIFF, [chromePng, veyraPng, path.join(OUT, `diff-${v}${suffix}`), '--pad'])).stdout.split('\n')[0];
    const pct = /([\d.]+)% of pixels/.exec(diff)?.[1] ?? '?';
    console.log(`three ${v} ${vp.name} ${vp.w}x${vp.h}: chrome "${chromeStatus}" | veyra "${veyraStatus}" | ${pct}% of pixels differ`);
  }
}
await browser.close();
server.close();
