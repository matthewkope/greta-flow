#!/usr/bin/env bash
#
# Build and sign the isolated compatibility paste experiment:
#   com.matthewkope.gretchenflow.compatpaste ("Greta Flow Compatibility Test")
# with its own config/history (~/.config/gretchen-flow-compatpaste,
# ~/Library/Application Support/gretchen-flow-compatpaste) and model cache
# (~/.cache/gretchen-flow-compatpaste). See docs/COMPATIBILITY_PASTE.md.
#
# Signs with the existing "Gretchen Flow Signing" identity only. This script
# never creates or exports certificates or keys, never installs or copies the
# app to /Applications, never quits or launches apps, and never touches TCC.
# compatibility_paste stays off until it is set in that build's own config.
set -euo pipefail

CERT="Gretchen Flow Signing"
APP_NAME="Greta Flow Compatibility Test.app"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"   # desktop/
TAURI_DIR="$HERE/src-tauri"
BUNDLE="$TAURI_DIR/target/release/bundle/macos/$APP_NAME"
ENTITLEMENTS="$TAURI_DIR/entitlements.plist"

# NOTE: no -v; the self-signed certificate is not "trusted" but signs fine.
if ! security find-identity -p codesigning | grep -q "$CERT"; then
  echo "error: code-signing certificate \"$CERT\" not found in the keychain." >&2
  echo "Restore access to the existing signing identity; do not create a replacement." >&2
  exit 1
fi

echo "==> building (compatpaste-build)"
( cd "$TAURI_DIR" && cargo tauri build --features compatpaste-build \
    --config tauri.compatpaste.conf.json --bundles app )

echo "==> signing $APP_NAME with \"$CERT\""
codesign --force --deep --options runtime \
  --entitlements "$ENTITLEMENTS" \
  --sign "$CERT" "$BUNDLE"

echo "==> designated requirement:"
codesign -d -r- "$BUNDLE" 2>&1 | sed -n 's/^designated => /    /p'

EXECUTABLE="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$BUNDLE/Contents/Info.plist")"
echo "==> SHA-256 of Contents/MacOS/$EXECUTABLE:"
shasum -a 256 "$BUNDLE/Contents/MacOS/$EXECUTABLE"

echo "==> done (not installed, not launched). Bundle: $BUNDLE"
