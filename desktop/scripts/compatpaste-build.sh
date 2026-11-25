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
# Pin the build output to the directory this script signs and hashes, so an
# inherited CARGO_TARGET_DIR cannot leave an older bundle in its place.
export CARGO_TARGET_DIR="$TAURI_DIR/target"
BUNDLE="$CARGO_TARGET_DIR/release/bundle/macos/$APP_NAME"
ENTITLEMENTS="$TAURI_DIR/entitlements.plist"

# Exactly one identity whose full common name is "$CERT"; sign by its hash so
# codesign cannot pick a partial-name match. No -v: the self-signed
# certificate is not "trusted" but signs fine; only the quoted name is
# compared, not trailing annotations such as (CSSMERR_TP_NOT_TRUSTED). The
# listing repeats identities, so hashes are de-duplicated.
IDENTITIES="$(security find-identity -p codesigning \
  | awk -v name="\"$CERT\"" '$1 ~ /^[0-9]+\)$/ && match($0, /"[^"]*"/) && substr($0, RSTART, RLENGTH) == name { print $2 }' \
  | sort -u)"
COUNT="$(printf '%s' "$IDENTITIES" | grep -c . || true)"
if [[ "$COUNT" != 1 ]]; then
  echo "error: expected exactly one code-signing identity named \"$CERT\", found $COUNT." >&2
  echo "Restore access to the existing signing identity; do not create a replacement." >&2
  exit 1
fi
IDENTITY_HASH="$IDENTITIES"

echo "==> building (compatpaste-build)"
( cd "$TAURI_DIR" && cargo tauri build --features compatpaste-build \
    --config tauri.compatpaste.conf.json --bundles app )

echo "==> signing $APP_NAME with \"$CERT\" ($IDENTITY_HASH)"
codesign --force --deep --options runtime \
  --entitlements "$ENTITLEMENTS" \
  --sign "$IDENTITY_HASH" "$BUNDLE"

echo "==> designated requirement:"
codesign -d -r- "$BUNDLE" 2>&1 | sed -n 's/^designated => /    /p'

EXECUTABLE="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$BUNDLE/Contents/Info.plist")"
echo "==> SHA-256 of Contents/MacOS/$EXECUTABLE:"
shasum -a 256 "$BUNDLE/Contents/MacOS/$EXECUTABLE"

echo "==> done (not installed, not launched). Bundle: $BUNDLE"
