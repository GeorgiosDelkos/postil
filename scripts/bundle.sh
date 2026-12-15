#!/usr/bin/env bash
# Builds the release binary and wraps it in a macOS app bundle, target/release/Postil.app, so
# the Dock, Finder, Cmd-Tab and the About box show Postil's name and icon. A bare binary run
# with `cargo run` gets the generic icon: macOS reads both from the bundle's Info.plist.
#
# Usage: scripts/bundle.sh, then open target/release/Postil.app. Needs only what macOS ships:
# sips and iconutil make the .icns from assets/icon-1024.png.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

cargo build --release --locked
# `cargo pkgid` ends in `#<version>`, or in `#postil@<version>` when the package name differs
# from its directory's.
version="$(cargo pkgid | sed 's/.*[#@]//')"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
if [[ "$target_dir" != /* ]]; then
  target_dir="$root/$target_dir"
fi
release_dir="$target_dir/release"

# The bundle is staged on the same filesystem beside the target so the final swap is an atomic
# rename(2) with rollback on failure, and cleaned up on exit or signal.
work="$(mktemp -d "$release_dir/.postil-bundle.XXXXXX")"
app="$release_dir/Postil.app"
previous="$work/Postil.app.previous"
had_previous=0
swapped=0
cleanup() {
  if [[ "$had_previous" -eq 1 && "$swapped" -eq 0 && ! -e "$app" && ! -L "$app" && ( -e "$previous" || -L "$previous" ) ]]; then
    mv "$previous" "$app" || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
staged="$work/Postil.app"
mkdir -p "$staged/Contents/MacOS" "$staged/Contents/Resources/LICENSES"
cp "$release_dir/postil" "$staged/Contents/MacOS/postil"
cp ui/vendor/dagre.LICENSE ui/icons.LICENSE ui/fonts/OFL.txt "$staged/Contents/Resources/LICENSES/"

# The .icns holds the icon at every size macOS asks for, from 16 to 1024 px.
iconset="$work/Postil.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" assets/icon-1024.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" assets/icon-1024.png \
    --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$staged/Contents/Resources/Postil.icns"

# The identifier is reverse DNS of the project's home, which Postil does not own a domain for.
cat >"$staged/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>Postil</string>
  <key>CFBundleDisplayName</key>
  <string>Postil</string>
  <key>CFBundleIdentifier</key>
  <string>io.github.georgiosdelkos.postil</string>
  <key>CFBundleExecutable</key>
  <string>postil</string>
  <key>CFBundleIconFile</key>
  <string>Postil</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${version}</string>
  <key>CFBundleVersion</key>
  <string>${version}</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSPrincipalClass</key>
  <string>NSApplication</string>
  <key>NSAppleEventsUsageDescription</key>
  <string>A coding agent Postil started wants to control another app.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>Postil uses the microphone for on-device dictation and voice commands.</string>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>Postil uses on-device speech recognition for dictation and voice commands.</string>
</dict>
</plist>
PLIST
plutil -lint "$staged/Contents/Info.plist" >/dev/null

if [[ -e "$app" || -L "$app" ]]; then
  mv "$app" "$previous"
  had_previous=1
fi
mv "$staged" "$app"
swapped=1

echo "built $app ($version)"
