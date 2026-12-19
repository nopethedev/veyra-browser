#!/usr/bin/env bash
# Pin and activate the Android NDK used by the Android build.
#
# Source this file, do not execute it:
#   source scripts/android-env.sh
#
# NDK r27c is the version every Android result in docs/HANDOFF.md was measured
# with. The archive is downloaded from Google's immutable release URL; override
# ANDROID_NDK_HOME to use an existing r27c installation instead.
#
# veyra-paint uses FreeType + HarfBuzz. Android has no preinstalled development
# packages for them, so crates/veyra-paint/Cargo.toml enables their `bundled`
# sources for target_os=android; the NDK clang/clang++ below compile them.
# Desktop builds still link the system libraries via pkg-config.
set -euo pipefail

NDK_VERSION="r27c"
NDK_ROOT="${ANDROID_NDK_HOME:-/tmp/android-ndk-${NDK_VERSION}}"
NDK_URL="https://dl.google.com/android/repository/android-ndk-${NDK_VERSION}-linux.zip"
NDK_ZIP="/tmp/android-ndk-${NDK_VERSION}-linux.zip"

if [[ ! -x "${NDK_ROOT}/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android24-clang" ]]; then
  echo "android: NDK ${NDK_VERSION} not found at ${NDK_ROOT}; downloading ${NDK_URL}" >&2
  curl -L --fail --retry 2 -o "${NDK_ZIP}" "${NDK_URL}"
  unzip -q "${NDK_ZIP}" -d /tmp
  rm -f "${NDK_ZIP}"
fi

export ANDROID_NDK_HOME="${NDK_ROOT}"
export ANDROID_NDK_ROOT="${NDK_ROOT}"
export NDK_TOOLCHAIN="${NDK_ROOT}/toolchains/llvm/prebuilt/linux-x86_64"
export PATH="${NDK_TOOLCHAIN}/bin:${PATH}"
export CC_aarch64_linux_android="aarch64-linux-android24-clang"
export CXX_aarch64_linux_android="aarch64-linux-android24-clang++"
export AR_aarch64_linux_android="llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="${NDK_TOOLCHAIN}/bin/aarch64-linux-android24-clang"
export CC_x86_64_linux_android="x86_64-linux-android24-clang"
export CXX_x86_64_linux_android="x86_64-linux-android24-clang++"
export AR_x86_64_linux_android="llvm-ar"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="${NDK_TOOLCHAIN}/bin/x86_64-linux-android24-clang"
echo "android: NDK ${NDK_VERSION} at ${NDK_ROOT}, API 24" >&2
