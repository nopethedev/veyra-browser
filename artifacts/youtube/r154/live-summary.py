#!/usr/bin/env python3
import glob, json, statistics, sys
rows={'base':[],'branch':[]}
valid=[]
for f in sorted(glob.glob('artifacts/youtube/r154/ab-*.log')):
    side='base' if '/ab-base-' in f else 'branch'
    line=None
    for l in open(f,errors='replace'):
        if l.startswith('PERF '):
            line=l[5:]
    if not line: continue
    d=json.loads(line); sp=json.loads(d.get('settle_probe') or '{}')
    ok=bool(sp.get('meta')) and sp.get('recs')==4 and d.get('paint_check_diff')==0 and d.get('errors')==0 and d.get('settled') is True
    valid.append((f,ok))
    if ok: rows[side].append(d)
print('valid',sum(1 for _,ok in valid if ok),'/',len(valid),'total', len(rows['base']),len(rows['branch']))
keys=['wall_ms','layout_ms','flush_layout_ms','script_ms','timer_callback_ms','microtask_job_ms','frame_max_ms','paint_ms','flush_layout_calls','flush_layout_full','boxes_laid','dirty_roots_max']
for k in keys:
    out={}
    for side in ('base','branch'):
        v=sorted(float(d.get(k,0)) for d in rows[side])
        med=statistics.median(v) if v else 0
        spread=(v[-1]-v[0]) if v else 0
        out[side]=(med,spread,v[0] if v else 0,v[-1] if v else 0)
    b,c=out['base'],out['branch']; delta=c[0]-b[0]; larger=max(b[1],c[1]); slower=c[0]>b[0]+larger
    print(f"SUMMARY {k}: base med={b[0]:.4g} spread={b[1]:.4g} min={b[2]:.4g} max={b[3]:.4g} | branch med={c[0]:.4g} spread={c[1]:.4g} min={c[2]:.4g} max={c[3]:.4g} | delta={delta:.4g} larger_spread={larger:.4g} slower_beyond_spread={slower}")
