#!/usr/bin/env bash
# Package an already-built native executable; do not build or launch the app.
# Local bundles are previews. Main-app promotion and upstream distribution are explicit.
set -euo pipefail
cd "$(dirname "$0")/.."
if [ "$(uname -s)" != Darwin ]; then
  echo 'macOS app bundles must be packaged on macOS.' >&2
  exit 1
fi

native_profile="${1:-release}"
native_target="${2:-${CARGO_TARGET_DIR:-crates/monocode-gpui/target}}/$native_profile"
native_version="${3:-$(sed -n 's/^version = "\([^"]*\)".*/\1/p' crates/monocode-gpui/Cargo.toml)}"
native_role="${5:-preview}"
case "$native_role" in
  main)
    native_name="Monocode"
    native_identifier="dev.usemono.gpui"
    native_directory="Monocode Development"
    ;;
  preview)
    native_name="Monocode Preview"
    native_identifier="dev.usemono.gpui.preview"
    native_directory="${MONOCODE_PREVIEW_DIRECTORY:-Monocode Preview}"
    ;;
  distribution)
    native_name="Monocode Native"
    native_identifier="dev.usemono.gpui"
    native_directory="Monocode Development"
    ;;
  *) echo "Unknown bundle role: $native_role" >&2; exit 1 ;;
esac
if [ "$native_role" = distribution ] && [ "$native_profile" = release ]; then
  native_data_mode="${4:-monocode-data}"
else
  native_data_mode="${4:-dev-data}"
fi
case "$native_data_mode" in
  dev-data|monocode-data) ;;
  *) echo "Unknown data mode: $native_data_mode" >&2; exit 1 ;;
esac
native_bundle="$native_target/$native_name.app"
native_binary="$native_target/monocode-gpui"
if [ ! -f "$native_binary" ]; then
  echo "Missing native executable: $native_binary" >&2
  echo 'Build it with cargo first, or use npm run native:build.' >&2
  exit 1
fi

# Reuse the installed Preview's profile so WebKit sign-in survives updates.
# Fixtures explicitly opt out; distribution/main packaging never reads profiles.
native_source="${MONOCODE_PREVIEW_SOURCE:-$HOME/Library/Application Support/Monocode Development}"
native_existing_directory=""
if [ "$native_role" = preview ] && [ "$native_data_mode" = dev-data ] && \
   [ "${MONOCODE_PREVIEW_COPY_SETUP:-1}" != 0 ] && \
   [ "${MONOCODE_PREVIEW_FRESH_SETUP:-0}" != 1 ] && [ -z "${MONOCODE_PREVIEW_DIRECTORY:-}" ]; then
  native_existing_directory="$(PYTHONDONTWRITEBYTECODE=1 python3 scripts/prepare-preview-build.py \
    --support "$HOME/Library/Application Support" \
    --reuse-installed "$HOME/Applications/Monocode Preview.app")"
  if [ -n "$native_existing_directory" ]; then native_directory="$native_existing_directory"; fi
fi
if [ "$native_role" = preview ] && [ "$native_data_mode" = dev-data ] && \
   [ "${MONOCODE_PREVIEW_COPY_SETUP:-1}" != 0 ] && [ -z "$native_existing_directory" ] && \
   [ -f "$native_source/monocode.db" ]; then
  native_helper="$native_target/examples/migrate_desktop"
  # Cargo calls its development profile `dev`, but writes it under `debug`.
  native_cargo_profile="$native_profile"
  if [ "$native_cargo_profile" = debug ]; then native_cargo_profile=dev; fi
  cargo build --locked --manifest-path crates/monocode-gpui/Cargo.toml \
    -p monocode-core --example migrate_desktop --profile "$native_cargo_profile" \
    --target-dir "$(dirname "$native_target")" >&2
  native_directory="$(PYTHONDONTWRITEBYTECODE=1 python3 scripts/prepare-preview-build.py \
    --source "$native_source" --support "$HOME/Library/Application Support" \
    --helper "$native_helper" --label "$native_version")"
fi

mkdir -p "$native_bundle/Contents/MacOS" "$native_bundle/Contents/Resources"
# Replace the inode atomically so macOS does not reuse an older signature cache.
cp "$native_binary" "$native_bundle/Contents/MacOS/monocode-gpui.next"
mv -f "$native_bundle/Contents/MacOS/monocode-gpui.next" "$native_bundle/Contents/MacOS/monocode-gpui"
cp src-tauri/icons/icon.icns "$native_bundle/Contents/Resources/monocode.icns"
# macOS 26 draws the Liquid Glass icon from Assets.car; the .icns covers older releases.
cp src-tauri/macos/Assets.car "$native_bundle/Contents/Resources/Assets.car"
# Ship the app's attribution and the license texts for GPUI and embedded assets.
# Add these before signing so the signature covers the notices too.
native_licenses="$native_bundle/Contents/Resources/licenses"
mkdir -p "$native_licenses"
cp LICENSE NOTICE docs/native/LICENSE-GPUI-APACHE docs/native/LICENSE-MERMAID-MIT docs/native/LICENSE-TIKTOKEN-MIT "$native_licenses/"
cp crates/monocode-gpui/assets/hugeicons.LICENSE \
  crates/monocode-gpui/assets/dark-plus.LICENSE \
  crates/monocode-gpui/assets/native-editor.LICENSE.txt "$native_licenses/"
cp crates/monocode-gpui/assets/material/LICENSE "$native_licenses/material-icons.LICENSE"
cp crates/monocode-gpui/src/file_editor/document-assets/LICENSES.txt "$native_licenses/document-engines.LICENSES.txt"
rm -f "$native_licenses/Geist-OFL.txt"
# Launch the binary itself: an exec'ing launcher changes the pid version, and macOS
# then refuses the menu bar item. The app reads MonocodeDataMode from Info.plist.
native_executable="monocode-gpui"
native_short_version="${native_version%%-*}"
native_build_version="$native_short_version"
if [[ "$native_version" == *-preview.* ]]; then
  native_build_version="${native_version##*-preview.}"
fi
rm -f "$native_bundle/Contents/MacOS/monocode-launcher"
cat > "$native_bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$native_executable</string>
<key>MonocodeDataMode</key><string>$native_data_mode</string>
<key>MonocodeDevelopmentDirectory</key><string>$native_directory</string>
<key>MonocodeBundleRole</key><string>$native_role</string>
<key>CFBundleIdentifier</key><string>$native_identifier</string>
<key>CFBundleName</key><string>$native_name</string>
<key>CFBundleDisplayName</key><string>$native_name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$native_short_version</string>
<key>CFBundleVersion</key><string>$native_build_version</string>
<key>MonocodeNativeVersion</key><string>$native_version</string>
<key>CFBundleIconFile</key><string>monocode.icns</string>
<key>CFBundleIconName</key><string>AppIcon</string>
<key>NSPrincipalClass</key><string>NSApplication</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
# Bundle cua-driver when present on the build machine so the app can run
# it under MonoCode's own macOS permissions (no second grant needed for
# the user). Signed with the bundle identity below.
for cua_candidate in "$HOME/.local/bin/cua-driver" "$(command -v cua-driver 2>/dev/null || true)"; do
  if [ -n "$cua_candidate" ] && [ -f "$cua_candidate" ]; then
    cp "$cua_candidate" "$native_bundle/Contents/MacOS/cua-driver"
    chmod +x "$native_bundle/Contents/MacOS/cua-driver"
    break
  fi
done
native_identity="${MONOCODE_NATIVE_SIGNING_IDENTITY:--}"
if [ -f "$native_bundle/Contents/MacOS/cua-driver" ]; then
  if [ "$native_identity" = - ]; then
    codesign --force --sign - "$native_bundle/Contents/MacOS/cua-driver"
  else
    codesign --force --sign "$native_identity" --options runtime --timestamp \
      "$native_bundle/Contents/MacOS/cua-driver"
  fi
fi
if [ "$native_identity" = - ]; then
  codesign --force --sign - "$native_bundle"
else
  codesign --force --sign "$native_identity" --options runtime --timestamp \
    --entitlements src-tauri/Entitlements.plist "$native_bundle"
fi
printf 'App: %s\n' "$native_bundle"
