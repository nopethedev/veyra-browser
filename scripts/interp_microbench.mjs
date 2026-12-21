#!/usr/bin/env node
// Deterministic interpreter microbenchmark: alternates base and branch
// binaries on tests/fixtures/interp_microbench.html and reports ns per call.
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const root = resolve(new URL('..', import.meta.url).pathname);
const base = process.env.BASE_BIN;
const branch = process.env.BRANCH_BIN;
if (!base || !branch || !existsSync(base) || !existsSync(branch)) {
  console.error('set BASE_BIN and BRANCH_BIN to existing interp_bench binaries');
  process.exit(2);
}
const runs = Number(process.env.RUNS || 9);
const fixture = pathToFileURL(resolve(root, process.env.FIXTURE || 'tests/fixtures/interp_microbench.html')).href;
const load = () => spawnSync('cat', ['/proc/loadavg'], { encoding: 'utf8' }).stdout.trim().split(' ').slice(0, 3).join(' ');
const rows = [];

function runOne(side, bin, idx) {
  const lb = load();
  const res = spawnSync(bin, [fixture], { cwd: root, encoding: 'utf8', timeout: 90000, maxBuffer: 16 * 1024 * 1024 });
  const line = (res.stdout || '').split('\n').find(l => l.startsWith('INTERP '));
  if (res.status !== 0 || !line) {
    console.error(`${side}-${idx} failed: exit=${res.status} stderr=${(res.stderr || '').slice(0, 400)}`);
    process.exit(1);
  }
  const outer = JSON.parse(line.slice(7));
  const d = outer.result;
  if (!d || outer.errors !== 0) {
    console.error(`${side}-${idx} invalid: ${line}`);
    process.exit(1);
  }
  rows.push({ side, idx, ...d, errors: outer.errors, lb, la: load() });
  console.log(`${side}-${idx} load="${lb}" ms=${d.ms} calls=${d.calls} ns_per_call=${d.ns_per_call} checksum=${d.checksum} errors=${outer.errors}`);
}

// Strict alternation over 2*runs positions: base, branch, base, branch...
for (let pos = 1; pos <= runs * 2; pos++) {
  if (pos % 2 === 1) {
    runOne('base', base, (pos + 1) / 2);
  } else {
    runOne('branch', branch, pos / 2);
  }
}

function stats(side, key) {
  const v = rows.filter(r => r.side === side).map(r => Number(r[key])).sort((a, b) => a - b);
  const n = v.length;
  const median = n % 2 ? v[(n - 1) / 2] : (v[n / 2 - 1] + v[n / 2]) / 2;
  return { min: v[0], median, max: v[n - 1], spread: v[n - 1] - v[0] };
}
const checksums = [...new Set(rows.map(r => r.checksum))];
for (const key of ['ns_per_call', 'ms', 'calls', 'let_ms', 'loop_ms', 'callback_ms', 'micro_cb_ms', 'timer_cb_ms', 'callback_count']) {
  const b = stats('base', key);
  const c = stats('branch', key);
  const delta = c.median - b.median;
  const larger = Math.max(b.spread, c.spread);
  console.log(`SUMMARY ${key}: base min=${b.min} med=${b.median} max=${b.max} spread=${b.spread} | branch min=${c.min} med=${c.median} max=${c.max} spread=${c.spread} | delta_med=${delta.toFixed(6)} larger_spread=${larger.toFixed(6)} separated=${Math.abs(delta) > larger}`);
}
console.log(`CHECKSUMS ${JSON.stringify(checksums)}`);
if (checksums.length !== 1) {
  console.error('checksum mismatch between runs');
  process.exit(1);
}
