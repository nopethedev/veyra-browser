// Fixed interpreter benchmarks, measured the same way every round.
//
//   node scripts/js_bench.mjs                 # 3 runs per case
//   node scripts/js_bench.mjs --reps=5
//   node scripts/js_bench.mjs --only=props
//
// Every case is a file in `benches/js` with `__N__` as its iteration count.
// A case is timed as: (median wall time at N) - (median wall time at N=0) /
// N. The N=0 run measures process start plus the fixed part of the script,
// so the number is the cost of one loop iteration, not of a startup.
//
// `--profile` also asks the engine for its bytecode profile
// (`VEYRA_PROFILE_JS=1`) and prints instructions per iteration.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const found = args.find((a) => a.startsWith(`--${name}=`));
  return found ? found.split('=').slice(1).join('=') : fallback;
};
const REPS = Number(flag('reps', 3));
const ONLY = flag('only', '');
const N = Number(flag('n', 2000000));
const BIN = flag('bin', path.join('target', 'release', 'veyra'));
const PROFILE = args.includes('--profile');
const DIR = path.join(process.cwd(), 'benches', 'js');

const cases = fs
  .readdirSync(DIR)
  .filter((f) => f.endsWith('.js'))
  .sort()
  .map((f) => ({ name: f.replace(/\.js$/, ''), src: fs.readFileSync(path.join(DIR, f), 'utf8') }))
  .filter((c) => !ONLY || c.name === ONLY);

function runOnce(src, n) {
  const code = src.replace(/__N__/g, String(n));
  const started = process.hrtime.bigint();
  const out = spawnSync(BIN, ['eval', 'veyra://newtab', code, '--width', '1024', '--height', '768', '--wait', '0', '--after', '0'], {
    encoding: 'utf8',
    env: { ...process.env, ...(PROFILE ? { VEYRA_PROFILE_JS: '1' } : {}) },
    timeout: 600000,
  });
  const ms = Number(process.hrtime.bigint() - started) / 1e6;
  if (out.status !== 0) throw new Error(`${BIN} failed: ${out.stderr || out.stdout}`);
  return { ms, out: (out.stdout || '') + (out.stderr || '') };
}

const median = (v) => {
  const s = [...v].sort((a, b) => a - b);
  const m = s.length >> 1;
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
};

console.log(`${BIN}, N=${N}, ${REPS} runs, median wall time`);
console.log('case              base ms   full ms   ns/iteration   spread');
for (const c of cases) {
  const base = [], full = [];
  let instructions = 0;
  for (let i = 0; i < REPS; i++) {
    base.push(runOnce(c.src, 0).ms);
    const r = runOnce(c.src, N);
    full.push(r.ms);
    const m = r.out.match(/js-profile\] (\d+) instructions/);
    if (m) instructions = Number(m[1]);
  }
  const b = median(base);
  const f = median(full);
  const ns = ((f - b) * 1e6) / N;
  const spread = (((Math.max(...full) - Math.min(...full)) * 1e6) / N).toFixed(1);
  const perOp = instructions ? `  ${(instructions / N).toFixed(2)} instructions/iteration` : '';
  console.log(
    `${c.name.padEnd(16)} ${b.toFixed(0).padStart(7)} ${f.toFixed(0).padStart(9)} ${ns.toFixed(1).padStart(14)} ${('+' + spread).padStart(8)}${perOp}`,
  );
}
