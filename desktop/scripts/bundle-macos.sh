#!/bin/sh
# Build and sign the macOS .app (see the signing note below).
set -eu
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"
IDENTITY="${APPLE_SIGNING_IDENTITY:-auto-resume-dev}"
KC="${AUTO_RESUME_SIGNING_KEYCHAIN:-$HOME/Library/Keychains/auto-resume-dev2.keychain-db}"
APP="$ROOT/dist/Auto Resume.app"
BIN="$ROOT/desktop/target/release/auto-resume-desktop"
# Release builds keep source paths for panic messages; map this machine's folders to
# neutral names so the shipped app carries no account name or local folder layout.
# CARGO_ENCODED_RUSTFLAGS (0x1f-separated) allows paths with spaces.
CARGO_DIR="${CARGO_HOME:-$HOME/.cargo}"
CARGO_ENCODED_RUSTFLAGS="$(printf -- '--remap-path-prefix=%s=/home\037--remap-path-prefix=%s=/cargo\037--remap-path-prefix=%s=/auto-resume' "$HOME" "$CARGO_DIR" "$ROOT")"
export CARGO_ENCODED_RUSTFLAGS
cargo build --release --manifest-path desktop/Cargo.toml
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/auto-resume"
cp "$ROOT/desktop/icons/AutoResume.icns" "$APP/Contents/Resources/AutoResume.icns"
# The version comes from Cargo.toml (change it with scripts/set-version.sh).
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>auto-resume</string>
  <key>CFBundleIconFile</key><string>AutoResume</string>
  <key>CFBundleIdentifier</key><string>io.github.rigel-prometheus.auto-resume</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Auto Resume</string>
  <key>CFBundleDisplayName</key><string>auto-resume</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAccessibilityUsageDescription</key><string>auto-resume only reads the Codex window, to find the open chat. It never clicks, types or changes anything in it.</string>
</dict>
</plist>
PLIST
# Signing: a real identity if given, else the optional local dev identity
# (make-dev-cert.sh), else ad hoc. Ad hoc works for local use, but macOS asks
# for Accessibility again after each rebuild.
PASS_FILE="${AUTO_RESUME_SIGNING_DIR:-$HOME/.auto-resume-signing}/keychain-pass"
if [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
  codesign --force --deep --sign "$APPLE_SIGNING_IDENTITY" \
    --identifier io.github.rigel-prometheus.auto-resume "$APP"
elif [ -f "$KC" ] && security find-identity -v -p codesigning "$KC" 2>/dev/null | grep -q "\"$IDENTITY\""; then
  if [ -n "${AUTO_RESUME_SIGNING_PASSWORD:-}" ]; then
    PASS="$AUTO_RESUME_SIGNING_PASSWORD"
  elif [ -f "$PASS_FILE" ]; then
    PASS="$(cat "$PASS_FILE")"
  else
    echo "note: no Keychain password; signing ad hoc" >&2
    PASS=""
  fi
  if [ -n "$PASS" ]; then
    security unlock-keychain -p "$PASS" "$KC" >/dev/null 2>&1 || true
    codesign --force --deep --keychain "$KC" --sign "$IDENTITY" \
      --identifier io.github.rigel-prometheus.auto-resume "$APP"
  else
    codesign --force --deep --sign - \
      --identifier io.github.rigel-prometheus.auto-resume "$APP"
  fi
else
  echo "note: no signing identity found; signing ad hoc (run make-dev-cert.sh for a stable one)" >&2
  codesign --force --deep --sign - \
    --identifier io.github.rigel-prometheus.auto-resume "$APP"
fi
codesign --verify --deep --strict --verbose=2 "$APP"
echo "signed app: $APP"
