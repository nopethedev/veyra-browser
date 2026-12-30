#!/bin/bash
cd "$(dirname "$0")/../../.." || exit 1
H=/workspace/homes/d6c1495c7eef7f5306062a97
source $H/tools/env.sh
export LD_LIBRARY_PATH=$H/chromium-libs/usr/lib/x86_64-linux-gnu:$LD_LIBRARY_PATH
pass=0
for b in 1 2 3 4; do
  node artifacts/youtube/r208/gate-watch.mjs --base=$H/r182bin/perf_page --branch=/tmp/r208-perf --block=$b --pairs=30 --max-wait=1500 > artifacts/youtube/r208/gate-block$b.log 2>&1
  res=$(python3 - <<PY
import json
d=json.load(open('artifacts/youtube/r208/gate-block$b.json'))
ok=all(d[m]['rule_a_separated'] and d[m]['rule_b_paired'] for m in ('flush_layout_ms','wall_ms'))
print('PASS' if ok else 'FAIL')
PY
)
  echo "block $b $res" >> artifacts/youtube/r208/gate-progress.log
  if [ "$res" = "PASS" ]; then pass=$((pass+1)); else pass=0; fi
  if [ "$pass" -ge 3 ]; then echo "early-stop after block $b" >> artifacts/youtube/r208/gate-progress.log; break; fi
done
