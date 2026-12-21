#!/bin/bash
cd /workspace/chats/c609acea3fea64001559bd81
source "$HOME/env.sh" >/dev/null 2>&1
export PKG_CONFIG_SYSROOT_DIR="" PKG_CONFIG_PATH="$HOME/stub-pc"
export CARGO_TARGET_DIR="$HOME/target-r151"
export LD_LIBRARY_PATH="$PWD/artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu:$PWD/artifacts/sysroot/usr/lib/x86_64-linux-gnu"
export VK_ICD_FILENAMES="$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_local.json"
export FONTCONFIG_FILE="$PWD/artifacts/fonts.conf"
D=artifacts/youtube/r151
rm -f "$HOME/final-test1.rc" "$HOME/final-test2.rc"
cargo test --workspace > "$D/final-cargo-test-run1.log" 2>&1; echo $? > "$HOME/final-test1.rc"
cargo test --workspace > "$D/final-cargo-test-run2.log" 2>&1; echo $? > "$HOME/final-test2.rc"
echo DONE > "$HOME/final-tests.done"
