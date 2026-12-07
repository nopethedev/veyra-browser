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
const versions = process.argv.slice(2).length ? process.argv.slice(2) : ['0.162.0', 'latest'];
fs.mkdirSync(OUT, { recursive: true });

const SCENE = `export function build(THREE, renderer) {
  renderer.shadowMap.enabled = true;
  const scene = new THREE.Scene();
  scene.background = new THREE.Color(0x203040);
  scene.fog = new THREE.Fog(0x203040, 5, 20);
  const camera = new THREE.PerspectiveCamera(60, 400 / 300, 0.1, 100);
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

function page(version) {
  return `<!doctype html><html><head><style>body{margin:0;background:#222;color:#fff;font:14px sans-serif}</style></head><body>
<div id=status>loading</div>
<script type=module>
import * as THREE from './${version}/package/build/three.module.js';
import { build } from './scene.js';
const st = document.getElementById('status');
try {
  const renderer = new THREE.WebGLRenderer({ antialias: false });
  renderer.setPixelRatio(1); renderer.setSize(400, 300);
  document.body.appendChild(renderer.domElement);
  const { scene, camera } = build(THREE, renderer);
  renderer.render(scene, camera);
  st.textContent = 'ok r' + THREE.REVISION + ' webgl' + (renderer.capabilities.isWebGL2 ? 2 : 1) + ' err=' + renderer.getContext().getError();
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
  fs.writeFileSync(path.join(OUT, `scene-${v}.html`), page(v));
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

const browser = await chromium.launch({ args: ['--no-sandbox', '--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader'] });
for (const v of versions) {
  const url = `${base}/scene-${v}.html`;
  const ctx = await browser.newContext({ viewport: { width: 500, height: 400 } });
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
  const chromePng = path.join(OUT, `chrome-${v}.png`);
  await p.screenshot({ path: chromePng });
  await ctx.close();
  const veyraPng = path.join(OUT, `veyra-${v}.png`);
  await run(VEYRA, ['shot', url, veyraPng, '--width', '500', '--height', '400', '--wait', '3000']);
  const veyraStatus = (await run(VEYRA, ['eval', url, 'document.getElementById("status").textContent', '--width', '500', '--height', '400', '--wait', '3000'])).stdout.trim().split('\n').pop();
  const diff = (await run(SHOTDIFF, [chromePng, veyraPng, path.join(OUT, `diff-${v}`), '--pad'])).stdout.split('\n')[0];
  const pct = /([\d.]+)% of pixels/.exec(diff)?.[1] ?? '?';
  console.log(`three ${v}: chrome "${chromeStatus}" | veyra "${veyraStatus}" | ${pct}% of pixels differ`);
}
await browser.close();
server.close();
