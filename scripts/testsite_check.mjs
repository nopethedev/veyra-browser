// Runs the testsite in Veyra and in Chromium and prints both counts.
//
//   node scripts/testsite_check.mjs                 # port 7088
//   node scripts/testsite_check.mjs --port=7090
//
// The environment matters more than the script:
// - Chromium needs FONTCONFIG_FILE=$PWD/artifacts/fonts.conf here, or it has
//   no fonts and every table collapses.
// - Veyra's WebGL needs a Vulkan driver. This machine has no GPU, so the
//   gitignored `artifacts/gpu-sysroot` (Mesa lavapipe) must be on the loader
//   path or `getContext('webgl')` returns null and the Graphics row fails.
// Both are set below when the artifacts exist; each run prints what it used.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { chromium } from 'playwright';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};
const PORT = Number(flag('port', 7088));
const AFTER = Number(flag('after', 60000));
const BIN = flag('bin', path.join('target', 'release', 'veyra'));
const EXPECTED = Number(flag('expect', 161));

const env = { ...process.env };
const have = (p) => fs.existsSync(p);
const fonts = path.join(process.cwd(), 'artifacts', 'fonts.conf');
if (have(fonts) && !env.FONTCONFIG_FILE) env.FONTCONFIG_FILE = fonts;
const gpuLibDir = path.join(process.cwd(), 'artifacts', 'gpu-sysroot', 'usr', 'lib', 'x86_64-linux-gnu');
const gpuIcd = path.join(
  process.cwd(), 'artifacts', 'gpu-sysroot', 'usr', 'share', 'vulkan', 'icd.d', 'lvp_icd.x86_64.json',
);
const sysrootLib = path.join(process.cwd(), 'artifacts', 'sysroot', 'usr', 'lib', 'x86_64-linux-gnu');
if (have(gpuIcd) && !env.VK_ICD_FILENAMES) env.VK_ICD_FILENAMES = gpuIcd;
const libs = [gpuLibDir, sysrootLib].filter(have);
if (libs.length && !env.LD_LIBRARY_PATH) env.LD_LIBRARY_PATH = libs.join(':');

// Playwright launches Chromium with `process.env`, so the computed values have
// to land there too, not only in the child's `env`.
for (const key of ['FONTCONFIG_FILE', 'VK_ICD_FILENAMES', 'LD_LIBRARY_PATH']) {
  if (env[key]) process.env[key] = env[key];
}

console.log(`fonts: ${env.FONTCONFIG_FILE || '(system)'}`);
console.log(`vulkan ICD: ${env.VK_ICD_FILENAMES || '(none - WebGL will be null)'}`);
console.log(`libs: ${env.LD_LIBRARY_PATH || '(system)'}`);

const base = `http://127.0.0.1:${PORT}/`;
async function ensureServer() {
  const up = await fetch(base).then((r) => r.ok).catch(() => false);
  if (up) return null;
  console.log(`starting the testsite on ${PORT}`);
  const child = spawn('node', ['testsite/server.js'], {
    env: { ...env, SERVER_PORT: String(PORT) },
    stdio: 'ignore',
    detached: true,
  });
  child.unref();
  for (let i = 0; i < 40; i++) {
    await new Promise((r) => setTimeout(r, 250));
    if (await fetch(base).then((r) => r.ok).catch(() => false)) return child;
  }
  throw new Error(`testsite did not start on ${PORT}`);
}

function parse(line) {
  const at = line.indexOf('VEYRA-RESULTS');
  return at >= 0 ? JSON.parse(line.slice(at + 'VEYRA-RESULTS'.length).trim()) : null;
}

function runVeyra() {
  return new Promise((resolve) => {
    const child = spawn(BIN, ['eval', base, '1', '--console', '--after', String(AFTER)], { env });
    let out = '';
    child.stdout.on('data', (d) => { out += d; });
    child.stderr.on('data', (d) => { out += d; });
    child.on('close', () => {
      const line = out.split('\n').find((l) => l.includes('VEYRA-RESULTS'));
      resolve(parse(line || ''));
    });
  });
}

async function runChromium() {
  const browser = await chromium.launch({ args: ['--no-sandbox'] });
  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    let result = null;
    page.on('console', (m) => {
      const t = m.text();
      if (t.includes('VEYRA-RESULTS')) result = parse(t);
    });
    await page.goto(base, { waitUntil: 'load' });
    for (let i = 0; i < 90 && !result; i++) await page.waitForTimeout(1000);
    return result;
  } finally {
    await browser.close();
  }
}

const started = await ensureServer();
const line = (name, r) => {
  if (!r) return `${name}: no VEYRA-RESULTS line`;
  const detail = r.failures && r.failures.length ? ` | ${r.failures.join('; ')}` : '';
  return `${name}: ${r.pass}/${r.total} pass, ${r.fail} fail${detail}`;
};

const veyra = await runVeyra();
const chrome = await runChromium();
console.log(line('veyra', veyra));
console.log(line('chromium', chrome));
if (started) started.kill?.();

const bad = [veyra, chrome].some((r) => !r || r.fail !== 0 || r.pass < EXPECTED);
console.log(bad ? 'RESULT: FAIL' : `RESULT: OK (${EXPECTED}/${EXPECTED} in both engines)`);
process.exit(bad ? 1 : 0);
