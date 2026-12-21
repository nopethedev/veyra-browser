#!/bin/bash
cd /workspace/chats/c609acea3fea64001559bd81 || exit 1
export LD_LIBRARY_PATH="$PWD/artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu:$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
export VK_ICD_FILENAMES="$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_local.json"
export FONTCONFIG_FILE="$PWD/artifacts/fonts.conf"
BASE="$HOME/r152-base-perf_page"
BRANCH="$HOME/r152-branch-perf_page"
URL='https://www.youtube.com/watch?v=dQw4w9WgXcQ'
D=artifacts/youtube/r152
mkdir -p "$D"
rm -f "$HOME/r152-ab.done"
valid() {
  python3 - "$1" <<'PY'
import json,sys
ok=False
try:
 for l in open(sys.argv[1]):
  if l.startswith('PERF '):
   d=json.loads(l[5:]); sp=json.loads(d['settle_probe'])
   ok=bool(sp.get('meta')) and sp.get('recs')==4 and d.get('paint_check_diff')==0 and d.get('errors')==0 and d.get('settled') is True
   break
except Exception:
 ok=False
sys.exit(0 if ok else 1)
PY
}
echo "START $(date +%H:%M:%S) nproc=$(nproc) load=$(cat /proc/loadavg)" >> "$D/ab-progress.log"
for pos in $(seq 1 12); do
  if [ $((pos % 2)) -eq 1 ]; then side=base; idx=$(( (pos + 1) / 2 )); bin="$BASE"; else side=branch; idx=$(( pos / 2 )); bin="$BRANCH"; fi
  rcfile="$HOME/r152-ab-pos${pos}.rc"
  out="$D/ab-${side}-${idx}-pos${pos}.log"
  err="$D/ab-${side}-${idx}-pos${pos}.err"
  if [ -f "$rcfile" ] && [ "$(cat "$rcfile")" = 0 ] && valid "$out"; then
    echo "SKIP pos=$pos done valid" >> "$D/ab-progress.log"; continue
  fi
  for attempt in 1 2 3; do
    echo "START pos=$pos side=$side idx=$idx attempt=$attempt nproc=$(nproc) load_before=\"$(cat /proc/loadavg)\" time=$(date +%H:%M:%S)" >> "$D/ab-progress.log"
    "$bin" "$URL" --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1 > "$out.tmp" 2> "$err.tmp"
    rc=$?
    echo "END pos=$pos side=$side idx=$idx attempt=$attempt rc=$rc nproc=$(nproc) load_after=\"$(cat /proc/loadavg)\" time=$(date +%H:%M:%S)" >> "$D/ab-progress.log"
    if [ $rc -eq 0 ] && valid "$out.tmp"; then
      mv "$out.tmp" "$out"; mv "$err.tmp" "$err"; echo 0 > "$rcfile"; break
    else
      mv "$out.tmp" "$out.invalid-attempt${attempt}"; mv "$err.tmp" "$err.invalid-attempt${attempt}"; echo 1 > "$rcfile"
    fi
  done
done
echo "DONE $(date +%H:%M:%S) nproc=$(nproc) load=$(cat /proc/loadavg)" >> "$D/ab-progress.log"
echo DONE > "$HOME/r152-ab.done"
