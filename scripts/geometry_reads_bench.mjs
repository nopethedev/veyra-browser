#!/usr/bin/env node
// Runs the geometry-read flush fixture with alternating base/branch binaries
// and reports flush counts, boxes laid out, flush time and the exact read
// checksum for each side.
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const root = resolve(new URL('..', import.meta.url).pathname);
const base = process.env.BASE_BIN;
const branch = process.env.BRANCH_BIN;
if (!base || !branch || !existsSync(base) || !existsSync(branch)) {
  console.error('set BASE_BIN and BRANCH_BIN to geometry_bench binaries');
  process.exit(2);
}
const runs = Number(process.env.RUNS || 9);
const fixture = pathToFileURL(resolve(root, 'tests/fixtures/geometry_reads_bench.html')).href;
const rows = [];
function runOne(side, bin, idx) {
  const res = spawnSync(bin, [fixture], { cwd: root, encoding: 'utf8', timeout: 60000, maxBuffer: 16 * 1024 * 1024 });
  const line = (res.stdout || '').split('\n').find(l => l.startsWith('GEOM '));
  if (res.status !== 0 || !line) {
    console.error(`${side}-${idx} failed: exit=${res.status} stderr=${(res.stderr || '').slice(0, 400)}`);
    process.exit(1);
  }
  const d = JSON.parse(line.slice(5));
  if (!d.result || d.errors !== 0) {
    console.error(`${side}-${idx} invalid: ${line}`);
    process.exit(1);
  }
  rows.push({ side, idx, ...d });
  console.log(`${side}-${idx} checksum=${d.result.checksum} reads=${d.result.reads} flush_calls=${d.flush_calls} full_flush_calls=${d.full_flush_calls} boxes_laid=${d.boxes_laid} mirror_copies=${d.mirror_copies ?? 'n/a'} mirror_text_copies=${d.mirror_text_copies ?? 'n/a'} style_snapshots=${d.style_snapshots ?? 'n/a'} style_comparisons=${d.style_comparisons ?? 'n/a'} restyle_snapshots=${d.restyle_snapshots ?? 'n/a'} patch_group_fragments=${d.patch_group_fragments ?? 'n/a'} patch_group_calls=${d.patch_group_calls ?? 'n/a'} patch_group_vecs=${d.patch_group_vecs ?? 'n/a'} patch_group_skips=${d.patch_group_skips ?? 'n/a'} fallback_relayouts=${d.fallback_relayouts ?? 'n/a'} patch_path_removes=${d.patch_path_removes ?? 'n/a'} patch_path_inserts=${d.patch_path_inserts ?? 'n/a'} patch_text_scanned=${d.patch_text_scanned ?? 'n/a'} patch_text_spliced=${d.patch_text_spliced ?? 'n/a'} patch_full_finishes=${d.patch_full_finishes ?? 'n/a'} patch_incremental_finishes=${d.patch_incremental_finishes ?? 'n/a'} finish_tree_calls=${d.finish_tree_calls ?? 'n/a'} finish_tree_incremental_calls=${d.finish_tree_incremental_calls ?? 'n/a'} finish_tree_skipped=${d.finish_tree_skipped ?? 'n/a'} finish_tree_overflow_passes=${d.finish_tree_overflow_passes ?? 'n/a'} finish_tree_ns=${d.finish_tree_ns ?? 'n/a'} flush_copy_box_entries=${d.flush_copy_box_entries ?? 'n/a'} flush_copy_metric_entries=${d.flush_copy_metric_entries ?? 'n/a'} flush_copy_skipped=${d.flush_copy_skipped ?? 'n/a'} flush_ms=${d.flush_ms} flush_cpu_ms=${d.flush_cpu_ms} read_ms=${d.result.read_ms} layout_only_ms=${d.flush_layout_only_ms} full_layouts=${d.full_layouts} subtree_layouts=${d.subtree_layouts} errors=${d.errors}`);
}
for (let pos = 1; pos <= runs * 2; pos++) {
  if (pos % 2 === 1) runOne('base', base, (pos + 1) / 2);
  else runOne('branch', branch, pos / 2);
}
function stats(side, key) {
  const raw = rows.filter(r => r.side === side).map(r => key === 'checksum' ? r.result.checksum : key === 'read_ms' ? r.result.read_ms : r[key]);
  if (raw.some(x => x === undefined)) return null;
  const v = raw.map(Number).sort((a, b) => a - b);
  const n = v.length;
  const median = n % 2 ? v[(n - 1) / 2] : (v[n / 2 - 1] + v[n / 2]) / 2;
  return { min: v[0], median, max: v[n - 1], spread: v[n - 1] - v[0] };
}
const baseChecksums = [...new Set(rows.filter(r => r.side === 'base').map(r => r.result.checksum))];
const branchChecksums = [...new Set(rows.filter(r => r.side === 'branch').map(r => r.result.checksum))];
console.log(`CHECKSUMS base=${JSON.stringify(baseChecksums)} branch=${JSON.stringify(branchChecksums)} equal=${baseChecksums.length === 1 && branchChecksums.length === 1 && baseChecksums[0] === branchChecksums[0]}`);
for (const key of ['flush_calls', 'full_flush_calls', 'boxes_laid', 'mirror_copies', 'mirror_text_copies', 'style_snapshots', 'style_comparisons', 'restyle_snapshots', 'patch_group_fragments', 'patch_group_calls', 'patch_group_vecs', 'fallback_relayouts', 'patch_path_removes', 'patch_path_inserts', 'patch_text_scanned', 'patch_text_spliced', 'patch_full_finishes', 'patch_incremental_finishes', 'finish_tree_calls', 'finish_tree_incremental_calls', 'finish_tree_skipped', 'finish_tree_overflow_passes', 'finish_tree_ns', 'flush_ms', 'flush_cpu_ms', 'read_ms', 'flush_layout_only_ms', 'full_layouts', 'subtree_layouts']) {
  const b = stats('base', key), c = stats('branch', key);
  if (!b || !c) {
    console.log(`SUMMARY ${key}: base=${b ? `med=${b.median} spread=${b.spread}` : 'not-recorded'} | branch=${c ? `med=${c.median} spread=${c.spread}` : 'not-recorded'}`);
    continue;
  }
  const delta = c.median - b.median, larger = Math.max(b.spread, c.spread);
  console.log(`SUMMARY ${key}: base min=${b.min} med=${b.median} max=${b.max} spread=${b.spread} | branch min=${c.min} med=${c.median} max=${c.max} spread=${c.spread} | delta_med=${delta.toFixed(4)} larger_spread=${larger.toFixed(4)} separated=${Math.abs(delta) > larger}`);
}
if (baseChecksums.length !== 1 || branchChecksums.length !== 1 || baseChecksums[0] !== branchChecksums[0]) {
  console.error('checksum mismatch');
  process.exit(1);
}
