import subprocess, json, os, time
H = '/workspace/homes/d6c1495c7eef7f5306062a97'
root = os.getcwd()
env = dict(os.environ)
binbase = f'{H}/r178bin/base/perf_page'
binbranch = f'{H}/r178bin/final/perf_page'
out = 'artifacts/youtube/r178/live.jsonl'
url = 'https://www.youtube.com/watch?v=dQw4w9WgXcQ'
keys = ['wall_ms', 'layout_ms', 'flush_layout_ms', 'script_ms', 'timer_callback_ms',
        'microtask_job_ms', 'frame_max_ms', 'paint_ms', 'flush_layout_calls',
        'flush_layout_full', 'boxes_laid', 'dirty_roots_max']


def run(bin_, pair, side, attempt):
    t = time.time()
    try:
        r = subprocess.run([bin_, url, '--width=1024', '--height=768', '--wait=6000',
                            '--frames=20', '--paintcheck=1'], capture_output=True,
                           text=True, timeout=200, cwd=root, env=env)
    except subprocess.TimeoutExpired:
        return {'pair': pair, 'side': side, 'attempt': attempt, 'valid': False,
                'rc': -1, 'reason': 'timeout'}
    line = None
    for l in r.stdout.split('\n'):
        if l.startswith('PERF '):
            line = l[5:]
    if r.returncode != 0 or not line:
        return {'pair': pair, 'side': side, 'attempt': attempt, 'valid': False,
                'rc': r.returncode, 'reason': 'no PERF'}
    d = json.loads(line)
    rec = {'pair': pair, 'side': side, 'attempt': attempt}
    for k in keys:
        rec[k] = d.get(k)
    try:
        sp = json.loads(d.get('settle_probe') or '{}')
    except Exception:
        sp = {}
    rec.update({'paint_check_diff': d.get('paint_check_diff'), 'errors': d.get('errors'),
                'settled': d.get('settled'), 'watch': sp.get('watch'), 'meta': sp.get('meta'),
                'recs': sp.get('recs'), 'elements': sp.get('elements'), 'rc': r.returncode,
                'secs': round(time.time() - t, 1)})
    rec['valid'] = bool(r.returncode == 0 and d.get('settled') is True and d.get('errors') == 0
                        and d.get('paint_check_diff') == 0 and sp.get('watch') is True
                        and sp.get('meta') is True and sp.get('recs') == 4)
    return rec


for pair in range(1, 11):
    for side, bin_ in [('base', binbase), ('branch', binbranch)]:
        attempt = 1
        while True:
            rec = run(bin_, pair, side, attempt)
            with open(out, 'a') as f:
                f.write(json.dumps(rec) + '\n')
            print(pair, side, attempt, rec.get('valid'), rec.get('wall_ms'), flush=True)
            if rec.get('valid') or attempt >= 3:
                break
            attempt += 1
print('LIVE_DONE', flush=True)
