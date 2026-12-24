#!/bin/sh
set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
MOBILE_DIR=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)

if [ "$(uname -s)" != "Darwin" ]; then
  printf '%s\n' "This rebuild needs macOS with Xcode installed." >&2
  exit 1
fi

if ! command -v npm >/dev/null 2>&1; then
  printf '%s\n' "npm was not found. Install Node.js LTS, then retry." >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1 || ! command -v rustup >/dev/null 2>&1; then
  printf '%s\n' "Rust and rustup are required to build Monocode's iOS transport." >&2
  exit 1
fi

if ! command -v xcodebuild >/dev/null 2>&1; then
  printf '%s\n' "Xcode command line tools were not found. Install Xcode, then retry." >&2
  exit 1
fi

cd "$MOBILE_DIR"

# The repo's EAS bundle ID belongs to the production Expo team. The previous
# local iPhone build used this Personal Team ID; callers can override it if
# their team no longer has access to that identifier.
IOS_BUNDLE_IDENTIFIER=${IOS_BUNDLE_IDENTIFIER:-com.saitarun.monocode}
EXPO_PUBLIC_DEMO_MODE=0
export IOS_BUNDLE_IDENTIFIER EXPO_PUBLIC_DEMO_MODE
printf 'Using local iOS bundle ID: %s\n' "$IOS_BUNDLE_IDENTIFIER"

if [ ! -x node_modules/.bin/expo ]; then
  printf '%s\n' "Installing the locked mobile dependencies..."
  npm ci
fi

printf '%s\n' "Building the iPhone Rust transport..."
npm run native:ios -- --device-only

printf '%s\n' "Regenerating the ignored iOS project from app.json and config plugins..."
npx expo prebuild --platform ios --clean

printf '%s\n' "Removing the APNs entitlement from this local personal-team build..."
find ios -type f -name '*.entitlements' -print | while IFS= read -r entitlements; do
  if /usr/libexec/PlistBuddy -c 'Print :aps-environment' "$entitlements" >/dev/null 2>&1; then
    /usr/libexec/PlistBuddy -c 'Delete :aps-environment' "$entitlements"
  fi
done

printf '%s\n' "Building and installing the standalone Release app..."
if [ -n "${IOS_DEVICE:-}" ]; then
  npx expo run:ios --device "$IOS_DEVICE" --configuration Release --no-bundler
else
  npx expo run:ios --device --configuration Release --no-bundler
fi

printf '%s\n' "iPhone rebuild complete. The Release app includes its JavaScript bundle and does not need Metro."
