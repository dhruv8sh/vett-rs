#!/bin/sh
# Builds an APK of the vett Android app, without gradle.
#
# Needs: cargo-ndk, an Android SDK (build-tools + a platform) and NDK, keytool.
# Usage: packaging/android/build-apk.sh [--release]
# Output: target/android/vett-mobile-{debug,mobile}.apk (signed with a local debug key).
set -eu

profile=debug
cargo_profile=
if [ "${1:-}" = "--release" ]; then
    profile=mobile
    cargo_profile="--profile mobile"
fi

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}
build_tools=$(ls -d "$sdk"/build-tools/* | sort -V | tail -n 1)
platform=$(ls -d "$sdk"/platforms/android-* | sort -V | tail -n 1)
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
    ANDROID_NDK_HOME=$(ls -d "$sdk"/ndk/* | sort -V | tail -n 1)
    export ANDROID_NDK_HOME
fi

out=$root/target/android
stage=$out/stage-$profile
rm -rf "$stage"
mkdir -p "$stage/lib/arm64-v8a"

cd "$root"
# shellcheck disable=SC2086 # empty on purpose for debug builds
cargo ndk -t arm64-v8a -P 26 build -p vett-mobile-app --lib $cargo_profile
lib=$root/target/aarch64-linux-android/$profile/libvett_mobile_app.so
if [ "$profile" = debug ]; then
    # Debug info makes the library hundreds of MB; strip it for the APK.
    strip_tool=$(ls "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin/llvm-strip | head -n 1)
    "$strip_tool" --strip-debug -o "$stage/lib/arm64-v8a/libvett_mobile_app.so" "$lib"
else
    cp "$lib" "$stage/lib/arm64-v8a/"
fi

unsigned=$out/vett-mobile-$profile.unsigned.apk
aligned=$out/vett-mobile-$profile.aligned.apk
apk=$out/vett-mobile-$profile.apk
"$build_tools/aapt2" link -o "$unsigned" --manifest "$here/AndroidManifest.xml" -I "$platform/android.jar"
# The Java glue: the activity and the view its keyboard types into.
classes=$stage/classes
mkdir -p "$classes"
javac -source 8 -target 8 -nowarn -Xlint:-options -cp "$platform/android.jar" -d "$classes" \
    $(find "$here/java" -name '*.java')
"$build_tools/d8" --min-api 26 --lib "$platform/android.jar" --output "$stage" \
    $(find "$classes" -name '*.class')
# Compressed: the manifest lets Android extract the library at install.
(cd "$stage" && zip -q -9 -r "$unsigned" lib classes.dex)
"$build_tools/zipalign" -f -p 4 "$unsigned" "$aligned"

# Android's usual debug key: Android only updates an installed app signed with the same one, so
# it must outlast this checkout.
key=${VETT_KEYSTORE:-$HOME/.android/debug.keystore}
if [ ! -f "$key" ]; then
    mkdir -p "$(dirname "$key")"
    keytool -genkeypair -keystore "$key" -storepass android -keypass android \
        -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
        -dname "CN=Android Debug,O=Android,C=US" >/dev/null 2>&1
fi
"$build_tools/apksigner" sign --ks "$key" --ks-pass pass:android --out "$apk" "$aligned"
rm -f "$unsigned" "$aligned" "$apk.idsig"
echo "$apk"
