#!/usr/bin/env bash
# Build the Veyra Android APK reproducibly.
#
# Prerequisites (see docs/HANDOFF.md for the exact commands):
#   - Rust target aarch64-linux-android
#   - cargo-apk 0.10.0
#   - JDK 17 and Android SDK build-tools 34.0.0 + platform 34
#   - NDK r27c (this script downloads/extracts it through android-env.sh)
#
# Environment overrides: JAVA_HOME, ANDROID_HOME (or ANDROID_SDK_ROOT),
# NDK_HOME (default /tmp/android-ndk-r27c).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
export JAVA_HOME="${JAVA_HOME:-/tmp/jdk17}"
export ANDROID_HOME="${ANDROID_HOME:-/tmp/android-sdk}"
export ANDROID_SDK_ROOT="${ANDROID_SDK_ROOT:-$ANDROID_HOME}"
export NDK_HOME="${NDK_HOME:-/tmp/android-ndk-r27c}"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"

# shellcheck source=/dev/null
source "$root/scripts/android-env.sh"

if ! command -v cargo-apk >/dev/null; then
    echo "cargo-apk is missing: cargo install cargo-apk --version 0.10.0 --locked" >&2
    exit 1
fi
if [ ! -x "$JAVA_HOME/bin/keytool" ]; then
    echo "JDK not found at $JAVA_HOME (set JAVA_HOME)" >&2
    exit 1
fi
if [ ! -d "$ANDROID_HOME/build-tools/34.0.0" ]; then
    echo "Android build-tools 34.0.0 not found at $ANDROID_HOME (set ANDROID_HOME)" >&2
    exit 1
fi

keystore="$root/android/veyra-release.keystore"
if [ ! -f "$keystore" ]; then
    echo "generating local signing keystore $keystore"
    keytool -genkeypair -v \
        -keystore "$keystore" \
        -alias veyra \
        -keyalg RSA -keysize 2048 -validity 10000 \
        -storepass veyraandroid -keypass veyraandroid \
        -storetype PKCS12 \
        -dname "CN=Veyra Development, OU=Veyra, O=Veyra, L=Local, ST=Local, C=US" \
        >/dev/null
fi

cd "$root/android"
cargo apk build --release "$@"
apk="$root/android/target/release/apk/veyra.apk"
if [ -f "$apk" ]; then
    ls -lh "$apk"
else
    echo "APK not found at $apk" >&2
    exit 1
fi
