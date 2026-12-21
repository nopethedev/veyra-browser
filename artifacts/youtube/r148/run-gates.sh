#!/bin/bash
cd /workspace/chats/c609acea3fea64001559bd81 || exit 1
source "$HOME/env.sh" >/dev/null 2>&1
export PKG_CONFIG_SYSROOT_DIR=""
export PKG_CONFIG_PATH="$HOME/stub-pc"
export CARGO_TARGET_DIR="$HOME/target-r148"
export LD_LIBRARY_PATH="$PWD/artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu:$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
export VK_ICD_FILENAMES="$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_local.json"
export FONTCONFIG_FILE="$PWD/artifacts/fonts.conf"
export PLAYWRIGHT_BROWSERS_PATH="$PWD/.pw-browsers"
export PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1
BIN="$HOME/r148-branch-veyra"
PERF="$HOME/r148-branch-perf_page"
URL='https://www.youtube.com/watch?v=dQw4w9WgXcQ'
EXPR='(()=>{const iv=setInterval(()=>{const meta=document.querySelector("ytd-watch-metadata");const mt=meta?meta.innerText.trim().length:0;const recs=document.querySelectorAll("ytd-compact-video-renderer").length+document.querySelectorAll("yt-lockup-view-model").length;if(mt>100&&recs>=4){clearInterval(iv);console.log("WATCH_PROBE",JSON.stringify({meta:!!meta,metaText:mt,recs,elements:document.querySelectorAll("*").length,title:document.title}))}},1000)})()'
D=artifacts/youtube/r148
rm -f "$HOME"/r148-gate-*.rc "$HOME/r148-gates.done"
step() { echo "$(date +%H:%M:%S) $* load=$(cat /proc/loadavg)" >> "$D/gates-progress.log"; }
step "START cargo test 1"
cargo test --workspace > "$D/gates-cargo-test-run1.log" 2>&1
echo $? > "$HOME/r148-gate-test1.rc"
step "END cargo test 1 rc=$(cat "$HOME/r148-gate-test1.rc")"
cargo test --workspace > "$D/gates-cargo-test-run2.log" 2>&1
echo $? > "$HOME/r148-gate-test2.rc"
step "END cargo test 2 rc=$(cat "$HOME/r148-gate-test2.rc")"
mkdir -p target/release
cp "$BIN" target/release/veyra
step "START conformance"
node scripts/layout_conformance.mjs > "$D/gates-layout-conformance.log" 2>&1
echo $? > "$HOME/r148-gate-conf.rc"
step "END conformance rc=$(cat "$HOME/r148-gate-conf.rc")"
step "START testsite check"
node scripts/testsite_check.mjs --bin="$BIN" --port=7088 > "$D/gates-testsite-check.log" 2>&1
echo $? > "$HOME/r148-gate-sitecheck.rc"
step "END testsite check rc=$(cat "$HOME/r148-gate-sitecheck.rc")"
step "START testsite perf"
SERVER_PORT=7013 node testsite/server.js > "$HOME/r148-testsite-server.log" 2>&1 &
srv=$!
for i in $(seq 1 40); do curl -sf http://127.0.0.1:7013/ >/dev/null && break; sleep 0.25; done
"$PERF" 'http://127.0.0.1:7013/' --width=1024 --height=768 --wait=6000 --frames=200 --paintcheck=1 --rowmut=1 --boxcheck=1 --bottomcheck=1 --scrollcheck=24 > "$D/gates-testsite-perf.log" 2>&1
echo $? > "$HOME/r148-gate-siteperf.rc"
kill $srv 2>/dev/null; wait $srv 2>/dev/null
step "END testsite perf rc=$(cat "$HOME/r148-gate-siteperf.rc")"
for i in 1 2 3; do
  H="$HOME/r148-clean-home-$i"; rm -rf "$H"; mkdir -p "$H"
  step "START eval $i"
  HOME="$H" "$BIN" eval "$URL" "$EXPR" --wait 0 --after 60000 --console > "$D/eval-clean-$i.log" 2>&1
  echo $? > "$HOME/r148-gate-eval-$i.rc"; rm -rf "$H"
  step "END eval $i rc=$(cat "$HOME/r148-gate-eval-$i.rc")"
done
for i in 1 2 3; do
  step "START paint $i"
  "$PERF" "$URL" --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1 > "$D/paint-run-$i.log" 2>&1
  echo $? > "$HOME/r148-gate-paint-$i.rc"
  step "END paint $i rc=$(cat "$HOME/r148-gate-paint-$i.rc")"
done
echo DONE > "$HOME/r148-gates.done"
step "DONE"
