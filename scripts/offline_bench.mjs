#!/usr/bin/env node
// Deterministic offline benchmark: runs tests/fixtures/watch_like_bench.html
// with the perf harness, 5 times by default, and reports wall, layout and
// paint diff with min/median/spread.
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const root = resolve(new URL('..', import.meta.url).pathname);
const bin = process.env.PERF_BIN || resolve(root, 'target/release/examples/perf_page');
if (!existsSync(bin)) {
  console.error(`missing perf binary: ${bin}`);
  process.exit(2);
}
const runs = Number(process.env.RUNS || 5);
const wait = process.env.WAIT || '8000';
const frames = process.env.FRAMES || '20';
const fixturePath = process.env.FIXTURE || 'tests/fixtures/watch_like_bench.html';
const fixture = pathToFileURL(resolve(root, fixturePath)).href;
const load = () => readFileSync('/proc/loadavg', 'utf8').trim().split(' ').slice(0, 3).join(' ');
const rows = [];
for (let i = 1; i <= runs; i++) {
  const loadBefore = load();
  const res = spawnSync(bin, [fixture, '--width=1024', '--height=768', `--wait=${wait}`, `--frames=${frames}`, '--paintcheck=1'], {
    cwd: root,
    encoding: 'utf8',
    env: {
      ...process.env,
      LD_LIBRARY_PATH: `${process.env.VEYRA_TOOLS || '/workspace/homes/6e9f74fe4042b710d4da3954/veyra-tools'}/prefix/lib:${process.env.LD_LIBRARY_PATH || ''}`,
      VK_ICD_FILENAMES: process.env.VK_ICD_FILENAMES || `${process.env.VEYRA_TOOLS || '/workspace/homes/6e9f74fe4042b710d4da3954/veyra-tools'}/lvp_icd.json`,
    },
    maxBuffer: 16 * 1024 * 1024,
  });
  const line = (res.stdout || '').split('\n').find(l => l.startsWith('PERF '));
  if (res.status !== 0 || !line) {
    console.error(`run ${i} failed: exit=${res.status} stderr=${(res.stderr || '').slice(0, 400)}`);
    process.exit(1);
  }
  const loadAfter = load();
  const d = JSON.parse(line.slice(5));
  d.load_before = loadBefore;
  d.load_after = loadAfter;
  rows.push(d);
  console.log(`run ${i}: load_before="${loadBefore}" load_after="${loadAfter}" wall_ms=${d.wall_ms} layout_ms=${d.layout_ms} layout_count=${(d.full_layouts || 0) + (d.subtree_layouts || 0)} full_layouts=${d.full_layouts} subtree_layouts=${d.subtree_layouts} flush_layout_ms=${d.flush_layout_ms ?? 'n/a'} dirty_roots_collected=${d.dirty_roots_collected ?? 'n/a'} boxes_laid=${d.boxes_laid ?? 'n/a'} paint_ms=${d.paint_ms} paint_check_diff=${d.paint_check_diff} errors=${d.errors} elements=${d.elements}`);
  if (d.paint_check_diff !== 0 || d.errors !== 0) {
    console.error(`run ${i} failed checks: paint_check_diff=${d.paint_check_diff} errors=${d.errors}`);
    process.exit(1);
  }
}
function stats(key) {
  const v = rows.map(r => Number(r[key] || 0)).sort((a, b) => a - b);
  const median = v.length % 2 ? v[(v.length - 1) / 2] : (v[v.length / 2 - 1] + v[v.length / 2]) / 2;
  return { min: v[0], median, spread: v[v.length - 1] - v[0], max: v[v.length - 1] };
}
const keys = ['wall_ms', 'layout_ms', 'flush_layout_ms', 'paint_ms', 'flush_layout_calls', 'full_layouts', 'subtree_layouts', 'flush_layout_full', 'dirty_roots_collected', 'boxes_laid', 'paint_check_diff', 'errors'];
console.log('key,min,median,spread');
for (const k of keys) {
  const s = stats(k);
  console.log(`${k},${s.min},${s.median},${s.spread}`);
}
