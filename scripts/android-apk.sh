#!/usr/bin/env bash
# Build the Veyra Android APK reproducibly with Gradle + GameActivity.
#
# Prerequisites (see docs/HANDOFF.md for the exact versions):
#   - Rust targets aarch64-linux-android and x86_64-linux-android
#   - JDK 17 and Android SDK platform 34 + build-tools 34.0.0
#   - NDK r27c (this script downloads/extracts it through android-env.sh)
#   - Gradle 8.7; the script downloads it to /tmp if it is not installed
#
# Environment overrides: JAVA_HOME, ANDROID_HOME (or ANDROID_SDK_ROOT),
# ANDROID_NDK_HOME, GRADLE_BIN.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
export JAVA_HOME="${JAVA_HOME:-/tmp/jdk17}"
export ANDROID_HOME="${ANDROID_HOME:-/tmp/android-sdk}"
export ANDROID_SDK_ROOT="${ANDROID_SDK_ROOT:-$ANDROID_HOME}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$root/android/android-ndk-r27c}"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"

# shellcheck source=/dev/null
source "$root/scripts/android-env.sh"

if [ ! -x "$JAVA_HOME/bin/java" ]; then
    echo "JDK 17 not found at $JAVA_HOME (set JAVA_HOME)" >&2
    exit 1
fi
if [ ! -d "$ANDROID_HOME/platforms/android-34" ]; then
    echo "Android platform 34 not found at $ANDROID_HOME (set ANDROID_HOME)" >&2
    exit 1
fi
if [ ! -d "$ANDROID_HOME/build-tools/34.0.0" ]; then
    echo "Android build-tools 34.0.0 not found at $ANDROID_HOME" >&2
    exit 1
fi

gradle="${GRADLE_BIN:-/tmp/gradle-8.7/bin/gradle}"
if [ ! -x "$gradle" ]; then
    echo "Gradle 8.7 not found at $gradle; downloading it" >&2
    curl -fL --retry 2 https://services.gradle.org/distributions/gradle-8.7-bin.zip \
        -o /tmp/gradle-8.7-bin.zip
    rm -rf /tmp/gradle-8.7
    unzip -q /tmp/gradle-8.7-bin.zip -d /tmp
fi
if [ ! -x "$gradle" ]; then
    echo "Gradle 8.7 is not executable at $gradle" >&2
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

build_abi() {
    local triple="$1" abi="$2"
    echo "android: building $triple" >&2
    (
        cd "$root/android"
        cargo build --release --target "$triple"
    )
    mkdir -p "$root/android/app/src/main/jniLibs/$abi"
    cp "$root/android/target/$triple/release/libveyra_android.so" \
        "$root/android/app/src/main/jniLibs/$abi/libveyra_android.so"
    # The bundled HarfBuzz C++ code links the NDK's shared C++ runtime.
    cp "$NDK_TOOLCHAIN/sysroot/usr/lib/$triple/libc++_shared.so" \
        "$root/android/app/src/main/jniLibs/$abi/libc++_shared.so"
}

build_abi aarch64-linux-android arm64-v8a
build_abi x86_64-linux-android x86_64

echo "android: packaging with Gradle $("$gradle" --version | awk '/^Gradle / {print $2; exit}')" >&2
(
    cd "$root/android"
    "$gradle" --no-daemon :app:assembleRelease
)

apk_in="$root/android/app/build/outputs/apk/release/app-release.apk"
apk="$root/android/target/release/apk/veyra.apk"
mkdir -p "$(dirname "$apk")"
cp "$apk_in" "$apk"

"$ANDROID_HOME/build-tools/34.0.0/apksigner" verify --verbose "$apk" >/tmp/veyra-apk-verify.log
ls -lh "$apk"
echo "android: signed APK at $apk"
