#!/usr/bin/env bash
# Build a Keel application into an APK: NativeActivity, no Java or Kotlin.
#
#   tools/mobile/build-android.sh <app-dir> [out.apk]
#
# Needs: ANDROID_HOME (build-tools and a platform), ANDROID_NDK_HOME, a JDK for signing, and
# `rustup target add aarch64-linux-android`. The result is signed with a debug key.
set -euo pipefail
app=$(cd "$1" && pwd)
name=$(sed -n 's/.*"name"[[:space:]]*:[[:space:]]*"\([A-Za-z0-9_-]*\)".*/\1/p' "$app/keel-app.json" | head -1)
[ -n "$name" ] || { echo "no app name in $app/keel-app.json" >&2; exit 1; }
out=${2:-$app/dist/$name.apk}
root=$(cd "$(dirname "$0")/../.." && pwd)
api=${ANDROID_API:-26}
: "${ANDROID_HOME:?set ANDROID_HOME to the Android SDK}"
: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME to the Android NDK}"
ndk=$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin)
tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
platform=$(ls -d "$ANDROID_HOME"/platforms/android-* | sort -V | tail -1)/android.jar
keel=${KEEL:-$root/compiler/target/release/keel}
[ -x "$keel" ] || (cd "$root/compiler" && cargo build --release)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/apk/lib/arm64-v8a" "$(dirname "$out")"

"$keel" emit-c "$app" > "$work/app.c"
if grep -q 'sqlite3_' "$work/app.c"; then echo "db is not supported in Android builds yet" >&2; exit 1; fi

clang="$ndk/aarch64-linux-android$api-clang"
export CC_aarch64_linux_android="$clang" AR_aarch64_linux_android="$ndk/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$clang"
libs=()
target="${CARGO_TARGET_DIR:-$root/engine/target}/aarch64-linux-android/release"
(cd "$root/engine" && cargo rustc --release --target aarch64-linux-android -p keel-frontend --features app-entry --lib --crate-type staticlib)
libs+=("$target/libkeel_frontend.a")
if grep -qE 'keel_(native|net|crypto|zip|wasm)_' "$work/app.c"; then
  (cd "$root/engine" && cargo rustc --release --target aarch64-linux-android -p keel-native --lib --crate-type staticlib)
  libs+=("$target/libkeel_native.a")
fi
if grep -q 'keel_physics_' "$work/app.c"; then
  (cd "$root/engine" && cargo rustc --release --target aarch64-linux-android -p keel-physics --lib --crate-type staticlib)
  libs+=("$target/libkeel_physics.a")
fi

# The application's own C files are part of it.
own=()
while IFS= read -r f; do own+=("$f"); done < <(find "$app" -name '*.c' -not -path "$app/dist/*")
"$clang" -shared -fPIC -O2 -w -Dmain=keel_app_main -I"$root/compiler/rt" -I"$root/engine/crates/keel-frontend/include" \
  "$work/app.c" "$root/compiler/rt/core.c" "$root/compiler/rt/net.c" ${own[@]+"${own[@]}"} \
  "${libs[@]}" -u ANativeActivity_onCreate -llog -landroid -ldl -lm -laaudio \
  -o "$work/apk/lib/arm64-v8a/libkeel_app.so"

cat > "$work/AndroidManifest.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="dev.keel.$(echo "$name" | tr '-' '_')">
  <uses-sdk android:minSdkVersion="$api" android:targetSdkVersion="34" />
  <uses-permission android:name="android.permission.INTERNET" />
  <application android:label="$name" android:hasCode="false">
    <activity android:name="android.app.NativeActivity" android:exported="true"
              android:configChanges="orientation|screenSize|screenLayout|keyboardHidden|uiMode|density">
      <meta-data android:name="android.app.lib_name" android:value="keel_app" />
      <intent-filter>
        <action android:name="android.intent.action.MAIN" />
        <category android:name="android.intent.category.LAUNCHER" />
      </intent-filter>
    </activity>
  </application>
</manifest>
XML
"$tools/aapt2" link -o "$work/unaligned.apk" --manifest "$work/AndroidManifest.xml" -I "$platform"
(cd "$work/apk" && zip -q -r "$work/unaligned.apk" lib)
"$tools/zipalign" -f -p 4 "$work/unaligned.apk" "$work/aligned.apk"
key=${ANDROID_DEBUG_KEYSTORE:-$HOME/.android/debug.keystore}
if [ ! -f "$key" ]; then
  mkdir -p "$(dirname "$key")"
  keytool -genkeypair -keystore "$key" -storepass android -keypass android -alias androiddebugkey \
    -dname "CN=Android Debug,O=Android,C=US" -keyalg RSA -validity 10000
fi
"$tools/apksigner" sign --ks "$key" --ks-pass pass:android --out "$out" "$work/aligned.apk"
echo "Built $out"
