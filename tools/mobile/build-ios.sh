#!/usr/bin/env bash
# Build a Keel application into an iOS .app bundle.
#
#   tools/mobile/build-ios.sh <app-dir> [sim|device]
#
# Needs: Xcode, and `rustup target add aarch64-apple-ios-sim` (or aarch64-apple-ios). A device
# build is not signed: sign it with your own identity before installing.
set -euo pipefail
app=$(cd "$1" && pwd)
kind=${2:-sim}
name=$(sed -n 's/.*"name"[[:space:]]*:[[:space:]]*"\([A-Za-z0-9_-]*\)".*/\1/p' "$app/keel-app.json" | head -1)
[ -n "$name" ] || { echo "no app name in $app/keel-app.json" >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
case "$kind" in
  sim) target=aarch64-apple-ios-sim sdk=iphonesimulator triple=arm64-apple-ios15.0-simulator ;;
  device) target=aarch64-apple-ios sdk=iphoneos triple=arm64-apple-ios15.0 ;;
  *) echo "usage: build-ios.sh <app-dir> [sim|device]" >&2; exit 2 ;;
esac
keel=${KEEL:-$root/compiler/target/release/keel}
[ -x "$keel" ] || (cd "$root/compiler" && cargo build --release)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
bundle="$app/dist/$name-$kind.app"
mkdir -p "$bundle"
"$keel" emit-c "$app" > "$work/app.c"

export IPHONEOS_DEPLOYMENT_TARGET=15.0
built="${CARGO_TARGET_DIR:-$root/engine/target}/$target/release"
(cd "$root/engine" && cargo rustc --release --target "$target" -p keel-frontend --features app-entry --lib --crate-type staticlib)
libs=("$built/libkeel_frontend.a")
if grep -qE 'keel_(native|net|crypto|zip|wasm)_' "$work/app.c"; then
  (cd "$root/engine" && cargo rustc --release --target "$target" -p keel-native --lib --crate-type staticlib)
  libs+=("$built/libkeel_native.a")
fi
if grep -q 'keel_physics_' "$work/app.c"; then
  (cd "$root/engine" && cargo rustc --release --target "$target" -p keel-physics --lib --crate-type staticlib)
  libs+=("$built/libkeel_physics.a")
fi

cat > "$work/start.c" <<'C'
int keel_app_main(int argc, char **argv);
int keel_ios_main(int (*program)(int, char **));
int main(void) { return keel_ios_main(keel_app_main); }
C
cc=(xcrun --sdk "$sdk" clang -target "$triple" -O2 -w -I"$root/compiler/rt" -I"$root/engine/crates/keel-frontend/include")
"${cc[@]}" -Dmain=keel_app_main -c "$work/app.c" -o "$work/app.o"
objects=("$work/app.o")
own=()
while IFS= read -r f; do own+=("$f"); done < <(find "$app" -name '*.c' -not -path "$app/dist/*")
sources=("$root/compiler/rt/core.c" "$root/compiler/rt/net.c" ${own[@]+"${own[@]}"})
if grep -q 'sqlite3_' "$work/app.c"; then sources+=("$root/compiler/rt/db.c"); libs+=(-lsqlite3); fi
"${cc[@]}" "${objects[@]}" "$work/start.c" "${sources[@]}" "${libs[@]}" \
  -framework UIKit -framework Foundation -framework CoreFoundation -framework CoreGraphics \
  -framework QuartzCore -framework Metal -framework CoreText -framework UserNotifications \
  -framework AudioToolbox -framework AVFoundation -lobjc -liconv -o "$bundle/$name"

cat > "$bundle/Info.plist" <<XML
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>$name</string>
  <key>CFBundleIdentifier</key><string>dev.keel.$name</string>
  <key>CFBundleName</key><string>$name</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSRequiresIPhoneOS</key><true/>
  <key>MinimumOSVersion</key><string>15.0</string>
  <key>UILaunchScreen</key><dict/>
  <key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
</dict></plist>
XML
echo "Built $bundle"
if [ "$kind" = sim ]; then echo "Run it with: xcrun simctl install booted '$bundle' && xcrun simctl launch booted dev.keel.$name"; fi
