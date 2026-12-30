#!/usr/bin/env node
// Strict paired guard for r181: base 15aca54 vs branch (r177-cut).
// Base keeps the old tick-44/tick-404 stale-transform checksum -1171028155;
// branch refreshes the pending transform (checksum 345824525).
// Guard: load1 <= 1.3 before each run; up to 30 clean pairs per block.
// Rules per block (geometry fixture flush_ms, the r177 gate metric):
//   (a) |median(delta)| > max(spread(base), spread(branch))
//   (b) paired deltas: median < 0 and two-sided sign-test p < 0.01
// Usage: node artifacts/youtube/r205/gate.mjs --base=BIN --branch=BIN --block=1 \
//          [--pairs=30] [--metric=flush_ms] [--max-wait=120]
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};
const base = flag('base', '');
const branch = flag('branch', '');
if (!base || !branch) {
  console.error('need --base and --branch');
  process.exit(2);
}
const block = flag('block', '1');
const want = Number(flag('pairs', 30));
const loadMax = Number(flag('load-max', 1.3));
const maxWait = Number(flag('max-wait', 120));
const metric = flag('metric', 'flush_ms');
const baseChecksum = Number(flag('base-checksum', '-1171028155'));
const branchChecksum = Number(flag('branch-checksum', '345824525'));
const root = path.resolve(new URL('../../..', import.meta.url).pathname);
const fixture = pathToFileURL(path.resolve(root, 'tests/fixtures/geometry_reads_bench.html')).href;
const load1 = () => os.loadavg()[0];

function runOne(bin) {
  const res = spawnSync(bin, [fixture], {
    cwd: root,
    encoding: 'utf8',
    timeout: 60000,
    maxBuffer: 16 * 1024 * 1024,
  });
  const line = (res.stdout || '').split('\n').find((l) => l.startsWith('GEOM '));
  if (res.status !== 0 || !line) return null;
  const d = JSON.parse(line.slice(5));
  if (!d.result || d.errors !== 0) return null;
  return d;
}

const pairs = [];
let rejected = 0;
const started = Date.now();
while (pairs.length < want && Date.now() - started < maxWait * 1000) {
  if (load1() > loadMax) {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 2000);
    continue;
  }
  const order = pairs.length % 2 === 0 ? ['base', 'branch'] : ['branch', 'base'];
  const got = {};
  let clean = true;
  for (const side of order) {
    if (load1() > loadMax) {
      clean = false;
      break;
    }
    const d = runOne(side === 'base' ? base : branch);
    if (!d || d.result.checksum !== (side === 'base' ? baseChecksum : branchChecksum)) {
      clean = false;
      break;
    }
    got[side] = d;
  }
  if (!clean) {
    rejected++;
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1000);
    continue;
  }
  pairs.push({
    pair: pairs.length + 1,
    base: metric === 'read_ms' ? got.base.result.read_ms : got.base[metric],
    branch: metric === 'read_ms' ? got.branch.result.read_ms : got.branch[metric],
    load: Math.round(load1() * 100) / 100,
    skips: got.branch.patch_group_skips,
    style_skips: got.branch.style_children_skips,
  });
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
}

const stats = (v) => {
  const s = [...v].sort((a, b) => a - b);
  const n = s.length;
  const median = n % 2 ? s[(n - 1) / 2] : (s[n / 2 - 1] + s[n / 2]) / 2;
  return { min: s[0], median, max: s[n - 1], spread: s[n - 1] - s[0] };
};
const deltas = pairs.map((p) => p.branch - p.base);
const neg = deltas.filter((d) => d < 0).length;
const pos = deltas.filter((d) => d > 0).length;
const n = deltas.length;
// Two-sided sign test with p = 0.5.
let tail = 0;
const k = Math.max(neg, pos);
let comb = 1;
for (let i = 0; i <= n; i++) {
  if (i > 0) comb = (comb * (n - i + 1)) / i;
  if (i >= k) tail += comb;
}
const p = Math.min(1, (2 * tail) / Math.pow(2, n));
const b = stats(pairs.map((x) => x.base));
const c = stats(pairs.map((x) => x.branch));
const dstat = stats(deltas);
const larger = Math.max(b.spread, c.spread);
const ruleA = Math.abs(dstat.median) > larger;
const ruleB = dstat.median < 0 && p < 0.01;
const out = {
  block: Number(block),
  metric,
  pairs: n,
  rejected,
  base: { bin: base, ...b },
  branch: { bin: branch, ...c },
  delta_paired: dstat,
  negative: neg,
  positive: pos,
  zero: n - neg - pos,
  sign_test_p_two_sided: p,
  rule_a_separated: ruleA,
  rule_b_paired: ruleB,
  larger_spread: larger,
  details: pairs,
};
console.log(JSON.stringify(out, null, 2));
const dir = path.resolve(root, 'artifacts/youtube/r205');
fs.mkdirSync(dir, { recursive: true });
fs.writeFileSync(path.join(dir, `gate-block${block}-${metric}.json`), JSON.stringify(out, null, 2) + '\n');
