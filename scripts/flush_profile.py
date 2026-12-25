#!/usr/bin/env python3
"""Aggregate VEYRA_PROFILE_FLUSH=1 PROF lines from geometry_bench stderr."""
import re, sys, statistics

lines = [l.strip() for l in open(sys.argv[1], errors='replace') if l.startswith(('PROF ', 'PROF_FLUSH '))]
def kv(s):
    out = {}
    for tok in s.split()[1:]:
        if '=' in tok:
            k, v = tok.split('=', 1)
            out[k] = v
    return out

calls = {}
flushes = []
restyles = []
pending = []
for l in lines:
    if l.startswith('PROF_FLUSH '):
        d = {k: int(float(v)) for k, v in kv(l).items() if not k.endswith('_share') and not k.endswith('_ms')}
        d['events'] = pending
        flushes.append(d)
        pending = []
    elif l.startswith('PROF restyle_dirty '):
        d = {k: int(v) for k, v in kv(l).items() if k not in ('full', 'geom')}
        d['full'] = kv(l).get('full') == 'true'
        d['geom'] = kv(l).get('geom') == 'true'
        restyles.append(d)
        d['name'] = 'restyle_dirty'
        calls.setdefault('restyle_dirty', []).append(d['total_ns'])
        pending.append(d)
    elif l.startswith('PROF '):
        parts = l.split()
        if len(parts) >= 3:
            name = parts[1]
            d = kv(l)
            ns = int(d.get('total_ns', 0))
            calls.setdefault(name, []).append(ns)
            pending.append({'name': name, 'total_ns': ns})

def ms(ns):
    return ns / 1e6

def med(v):
    return statistics.median(v) if v else 0.0

print(f"flushes={len(flushes)} incremental={sum(1 for f in flushes if f.get('incremental'))} full={sum(1 for f in flushes if f.get('full'))}")
for name, v in calls.items():
    print(f"CALL {name} count={len(v)} total_ms={ms(sum(v)):.3f} median_ms={ms(med(v)):.4f} max_ms={ms(max(v)):.3f}")
print("TOP_CALLSITES")
for name, v in sorted(calls.items(), key=lambda kv: -sum(kv[1]))[:5]:
    print(f"  {name}: calls={len(v)} total_ms={ms(sum(v)):.3f} median_ms={ms(med(v)):.4f} max_ms={ms(max(v)):.3f}")
for label, subset in [('all', flushes),
                      ('incremental', [f for f in flushes if f.get('incremental')]),
                      ('full', [f for f in flushes if f.get('full')])]:
    if not subset:
        continue
    phase_keys = ('style_ns', 'layout_ns', 'fragment_group_ns', 'copyback_ns', 'paint_prep_ns', 'other_ns')
    sums = {k: sum(f.get(k, 0) for f in subset) for k in ('total_ns',) + phase_keys}
    # Split layout into transform-only vs other, and single vs finish, using events
    ev_sum = {}
    for f in subset:
        for e in f['events']:
            ev_sum[e['name']] = ev_sum.get(e['name'], 0) + e['total_ns']
    tot = sums['total_ns']
    def share(ns):
        return (ns / tot) if tot else 0.0
    print(f"BREAKDOWN {label} calls={len(subset)} total_ms={ms(tot):.3f} " + " ".join(f"{k[:-3]}_ms={ms(sums[k]):.3f} {k[:-3]}_share={share(sums[k]):.4f}" for k in phase_keys))
    for k in phase_keys:
        print(f"PHASE {label} {k[:-3]} total_ms={ms(sums[k]):.3f} share={share(sums[k]):.4f}")
    layout_sub_keys = (
        ('layout_map_ns', 'block_patch_map'),
        ('layout_children_ns', 'block_child_placement'),
        ('layout_fixed_h_ns', 'fixed_height_block_patch'),
        ('layout_abs_w_ns', 'absolute_children_width_patch'),
        ('layout_table_ns', 'table_append'),
        ('layout_transform_ns', 'transform_only'),
        ('layout_finish_full_ns', 'finish_tree_full'),
        ('layout_finish_incr_ns', 'finish_tree_incremental'),
        ('layout_post_swap_ns', 'post_swap_shift'),
        ('layout_post_text_ns', 'post_text_splice'),
        ('layout_post_image_ns', 'post_image_splice'),
        ('layout_prepare_ns', 'single_patch_prepare'),
        ('layout_analysis_ns', 'single_patch_analysis'),
        ('layout_absolute_ns', 'absolute_position_pass'),
        ('layout_rejected_ns', 'single_patch_rejected_checks'),
        ('layout_profiler_output_ns', 'profiler_output'),
        ('layout_dispatch_ns', 'relayout_group_dispatch'),
        ('layout_tail_ns', 'single_patch_tail'),
        ('layout_full_doc_ns', 'full_document_layout'),
        ('layout_other_ns', 'other_layout'),
    )
    lsum = sums.get('layout_ns', 0)
    for key, name in layout_sub_keys:
        v = sum(f.get(key, 0) for f in subset)
        print(f"PHASE layout_sub {label} {name} total_ms={ms(v):.3f} share={(v / lsum) if lsum else 0.0:.4f}")
    ft_sub_keys = (
        ('ft_full_text_ink_ns', 'full_text_ink_build'),
        ('ft_full_walk_ns', 'full_walk_geometry'),
        ('ft_full_boxes_ns', 'full_boxes_map_build'),
        ('ft_inc_path_ns', 'inc_path_lookup'),
        ('ft_inc_text_ink_ns', 'inc_text_ink_build'),
        ('ft_inc_remove_ns', 'inc_remove_nodes'),
        ('ft_inc_walk_ns', 'inc_walk_new_row'),
        ('ft_inc_gen_ns', 'inc_generated_merge'),
        ('ft_inc_metrics_ns', 'inc_ancestor_metrics'),
        ('ft_inc_paint_ns', 'inc_ancestor_paint'),
        ('ft_inc_marks_ns', 'inc_changed_marks'),
        ('ft_inc_overflow_ns', 'inc_overflow_walk'),
        ('ft_inc_prelude_ns', 'inc_prelude'),
        ('ft_inc_tail_ns', 'inc_post_tail'),
    )
    for key, name in ft_sub_keys:
        v = sum(f.get(key, 0) for f in subset)
        print(f"PHASE finish_tree_sub {label} {name} total_ms={ms(v):.3f} share={(v / lsum) if lsum else 0.0:.4f}")
    print(f"  layout_subtree_ms={ms(ev_sum.get('relayout_subtree', 0)):.3f} transform_only_ms={ms(ev_sum.get('try_relayout_transform_only', 0)):.3f} single_ms={ms(ev_sum.get('relayout_subtree_single', 0)):.3f} finish_tree_ms={ms(ev_sum.get('finish_tree', 0)):.3f} full_layout_ms={ms(ev_sum.get('layout_document_at', 0)):.3f}")
    r = [x for x in restyles]
    # restyle events are included in pending; derive from events
    rs = [e for f in subset for e in f['events'] if e['name'] == 'restyle_dirty']
    print(f"  restyle_dirty_ms={ms(sum(x['total_ns'] for x in rs)):.3f} style_diff_ms={ms(sum(x.get('snapshot_ns',0)+x.get('compare_ns',0) for x in rs)):.3f} style_recalc_ms={ms(sum(x.get('recalc_ns',0) for x in rs)):.3f} compare_ms={ms(sum(x.get('compare_ns',0) for x in rs)):.3f} snapshot_ms={ms(sum(x.get('snapshot_ns',0) for x in rs)):.3f} restyle_calls={len(rs)}")
dirty = [f.get('dirty_roots', 0) for f in flushes]
print(f"DIRTY_ROOTS median={med(dirty)} max={max(dirty) if dirty else 0}")
if flushes:
    worst_dirty = max(flushes, key=lambda f: f.get('dirty_roots', 0))
    print(f"MAX_DIRTY_ROOT_FLUSH dirty_roots={worst_dirty.get('dirty_roots')} total_ms={ms(worst_dirty['total_ns']):.3f} style_ms={ms(worst_dirty['style_ns']):.3f} layout_ms={ms(worst_dirty['layout_ns']):.3f} fragment_group_ms={ms(worst_dirty.get('fragment_group_ns',0)):.3f} copyback_ms={ms(worst_dirty.get('copyback_ns',0)):.3f} paint_prep_ms={ms(worst_dirty.get('paint_prep_ns',0)):.3f} other_ms={ms(worst_dirty['other_ns']):.3f} incremental={worst_dirty.get('incremental')} full={worst_dirty.get('full')}")
    for e in worst_dirty['events']:
        print(f"  {e['name']} {ms(e['total_ns']):.3f}ms")
    worst = max(flushes, key=lambda f: f['total_ns'])
    print(f"MAX_TIME_FLUSH total_ms={ms(worst['total_ns']):.3f} dirty_roots={worst.get('dirty_roots')} style_ms={ms(worst['style_ns']):.3f} layout_ms={ms(worst['layout_ns']):.3f} fragment_group_ms={ms(worst.get('fragment_group_ns',0)):.3f} copyback_ms={ms(worst.get('copyback_ns',0)):.3f} paint_prep_ms={ms(worst.get('paint_prep_ns',0)):.3f} incremental={worst.get('incremental')} full={worst.get('full')}")
    for e in worst['events']:
        print(f"  {e['name']} {ms(e['total_ns']):.3f}ms")
