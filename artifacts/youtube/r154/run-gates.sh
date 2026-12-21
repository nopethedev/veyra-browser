#!/bin/bash
cd /workspace/chats/c609acea3fea64001559bd81 || exit 1
source "$HOME/env.sh" >/dev/null 2>&1
export PKG_CONFIG_SYSROOT_DIR="" PKG_CONFIG_PATH="$HOME/stub-pc"
export CARGO_TARGET_DIR="$HOME/target-r154"
export LD_LIBRARY_PATH="$PWD/artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu:$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
export VK_ICD_FILENAMES="$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_local.json"
export FONTCONFIG_FILE="$PWD/artifacts/fonts.conf"
export PLAYWRIGHT_BROWSERS_PATH="$PWD/.pw-browsers"
export PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1
BIN="$HOME/r154-branch-veyra"
PERF="$HOME/r154-branch-perf_page"
URL='https://www.youtube.com/watch?v=dQw4w9WgXcQ'
D=artifacts/youtube/r154
rm -f "$HOME"/r154-gate-*.rc "$HOME/r154-gates.done"
step() { echo "$(date +%H:%M:%S) $* load=$(cat /proc/loadavg)" >> "$D/gates-progress.log"; }
step "START cargo test 1"
cargo test --workspace > "$D/gates-cargo-test-run1.log" 2>&1
echo $? > "$HOME/r154-gate-test1.rc"
step "END cargo test 1 rc=$(cat "$HOME/r154-gate-test1.rc")"
cargo test --workspace > "$D/gates-cargo-test-run2.log" 2>&1
echo $? > "$HOME/r154-gate-test2.rc"
step "END cargo test 2 rc=$(cat "$HOME/r154-gate-test2.rc")"
mkdir -p target/release
cp "$BIN" target/release/veyra
step "START conformance"
node scripts/layout_conformance.mjs > "$D/gates-layout-conformance.log" 2>&1
echo $? > "$HOME/r154-gate-conf.rc"
step "END conformance rc=$(cat "$HOME/r154-gate-conf.rc")"
step "START testsite check"
node scripts/testsite_check.mjs --bin="$BIN" --port=7090 > "$D/gates-testsite-check.log" 2>&1
echo $? > "$HOME/r154-gate-sitecheck.rc"
step "END testsite check rc=$(cat "$HOME/r154-gate-sitecheck.rc")"
step "START testsite perf"
SERVER_PORT=7092 node testsite/server.js > "$HOME/r154-testsite-server.log" 2>&1 &
srv=$!
for i in $(seq 1 40); do curl -sf http://127.0.0.1:7092/ >/dev/null && break; sleep 0.25; done
"$PERF" 'http://127.0.0.1:7092/' --width=1024 --height=768 --wait=6000 --frames=200 --paintcheck=1 --rowmut=1 --boxcheck=1 --bottomcheck=1 --scrollcheck=24 > "$D/gates-testsite-perf.log" 2>&1
echo $? > "$HOME/r154-gate-siteperf.rc"
kill $srv 2>/dev/null; wait $srv 2>/dev/null
step "END testsite perf rc=$(cat "$HOME/r154-gate-siteperf.rc")"
step "START scroll_repaint"
cargo test -p veyra-engine --test scroll_repaint > "$D/gates-scroll-repaint.log" 2>&1
echo $? > "$HOME/r154-gate-scroll-repaint.rc"
step "END scroll_repaint rc=$(cat "$HOME/r154-gate-scroll-repaint.rc")"
for i in 1 2 3; do
  step "START paint $i"
  "$PERF" "$URL" --width=1024 --height=768 --wait=6000 --frames=20 --paintcheck=1 > "$D/paint-run-$i.log" 2>&1
  echo $? > "$HOME/r154-gate-paint-$i.rc"
  step "END paint $i rc=$(cat "$HOME/r154-gate-paint-$i.rc")"
done
echo DONE > "$HOME/r154-gates.done"
step "DONE"
