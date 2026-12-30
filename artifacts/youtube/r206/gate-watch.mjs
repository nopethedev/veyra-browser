import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
const args = process.argv.slice(2);
const flag = (n, f) => { const a = args.find(x => x.startsWith(`--${n}=`)); return a ? a.split('=').slice(1).join('=') : f; };
const base = flag('base', ''), branch = flag('branch', '');
const block = flag('block', '1'), want = Number(flag('pairs', 30));
const loadMax = Number(flag('load-max', 1.3)), maxWait = Number(flag('max-wait', 400));
const root = path.resolve(new URL('../../..', import.meta.url).pathname);
const fixture = pathToFileURL(path.resolve(root, 'tests/fixtures/watch_like_bench.html')).href;
const load1 = () => os.loadavg()[0];
const wait = ms => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
function runOne(bin) {
  const res = spawnSync(bin, [fixture, '--width=1024', '--height=768', '--wait=8000', '--frames=20', '--paintcheck=1'], { cwd: root, encoding: 'utf8', timeout: 120000, maxBuffer: 16 * 1024 * 1024 });
  const line = (res.stdout || '').split('\n').find(l => l.startsWith('PERF '));
  if (res.status !== 0 || !line) return null;
  const d = JSON.parse(line.slice(5));
  if (d.errors !== 0 || d.paint_check_diff !== 0) return null;
  return d;
}
const pairs = []; let rejected = 0; const started = Date.now();
while (pairs.length < want && Date.now() - started < maxWait * 1000) {
  if (load1() > loadMax) { wait(3000); continue; }
  const order = pairs.length % 2 === 0 ? ['base', 'branch'] : ['branch', 'base'];
  const got = {}; let clean = true;
  for (const side of order) {
    if (load1() > loadMax) { clean = false; break; }
    const d = runOne(side === 'base' ? base : branch);
    if (!d) { clean = false; break; }
    got[side] = d;
  }
  if (!clean) { rejected++; wait(2000); continue; }
  pairs.push({ pair: pairs.length + 1, base_flush: got.base.flush_layout_ms, branch_flush: got.branch.flush_layout_ms,
    base_wall: got.base.wall_ms, branch_wall: got.branch.wall_ms, load: Math.round(load1()*100)/100 });
  wait(100);
}
const stats = v => { const s = [...v].sort((a,b)=>a-b); const n=s.length; const mid=n%2?s[(n-1)/2]:(s[n/2-1]+s[n/2])/2; return {min:s[0],median:mid,max:s[n-1],spread:s[n-1]-s[0]}; };
function evalMetric(name) {
  const deltas = pairs.map(p => p['branch_'+name] - p['base_'+name]);
  const neg = deltas.filter(d=>d<0).length, pos = deltas.filter(d=>d>0).length, n = deltas.length;
  let tail=0; const k=Math.max(neg,pos); let comb=1;
  for(let i=0;i<=n;i++){ if(i>0) comb=(comb*(n-i+1))/i; if(i>=k) tail+=comb; }
  const p=Math.min(1,(2*tail)/Math.pow(2,n));
  const b=stats(pairs.map(x=>x['base_'+name])), c=stats(pairs.map(x=>x['branch_'+name])), d=stats(deltas);
  const larger=Math.max(b.spread,c.spread);
  return { base:b, branch:c, delta_paired:d, negative:neg, positive:pos, zero:n-neg-pos,
    sign_test_p_two_sided:p, rule_a_separated:Math.abs(d.median)>larger, rule_b_paired:d.median<0&&p<0.01, larger_spread:larger };
}
const out = { block: Number(block), pairs: pairs.length, rejected, flush_layout_ms: evalMetric('flush'),
  wall_ms: evalMetric('wall'), details: pairs };
console.log(JSON.stringify(out,null,2));
fs.writeFileSync(path.join(root, `artifacts/youtube/r206/gate-block${block}.json`), JSON.stringify(out,null,2)+'\n');
