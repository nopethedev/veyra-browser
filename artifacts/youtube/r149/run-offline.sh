#!/bin/bash
cd /workspace/chats/c609acea3fea64001559bd81 || exit 1
source "$HOME/env.sh" >/dev/null 2>&1
export PKG_CONFIG_SYSROOT_DIR="" PKG_CONFIG_PATH="$HOME/stub-pc"
export LD_LIBRARY_PATH="$PWD/artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu:$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
export VK_ICD_FILENAMES="$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_local.json"
export FONTCONFIG_FILE="$PWD/artifacts/fonts.conf"
D=artifacts/youtube/r149
rm -f "$HOME/r149-offline.done"
for side in base branch; do
  if [ "$side" = base ]; then bin="$HOME/r149-base-perf_page"; else bin="$HOME/r149-branch-perf_page"; fi
  for fx in watch_like_bench flex_ancestor_bench; do
    echo "START $side $fx load=$(cat /proc/loadavg) $(date +%H:%M:%S)" >> "$D/offline-progress.log"
    RUNS=9 WAIT=8000 FRAMES=20 PERF_BIN="$bin" FIXTURE="tests/fixtures/${fx}.html" node scripts/offline_bench.mjs > "$D/offline-${fx}-${side}.log" 2>&1
    echo "END rc=$? $side $fx load=$(cat /proc/loadavg) $(date +%H:%M:%S)" >> "$D/offline-progress.log"
  done
done
echo DONE > "$HOME/r149-offline.done"
