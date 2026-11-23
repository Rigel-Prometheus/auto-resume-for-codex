#!/bin/sh
# Build and sign the macOS .app. Uses the local dev identity by default.
set -eu
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"
IDENTITY="${APPLE_SIGNING_IDENTITY:-auto-resume-dev}"
KC="${AUTO_RESUME_SIGNING_KEYCHAIN:-$HOME/Library/Keychains/auto-resume-dev2.keychain-db}"
APP="$ROOT/dist/Auto Resume.app"
BIN="$ROOT/desktop/target/release/auto-resume-desktop"
cargo build --release --manifest-path desktop/Cargo.toml
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/auto-resume"
cp "$ROOT/desktop/icons/AutoResume.icns" "$APP/Contents/Resources/AutoResume.icns"
cat > "$APP/Contents/Info.plist" <<'PLIST'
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
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAccessibilityUsageDescription</key><string>auto-resume reads the focused Codex window title to prefill the active chat.</string>
</dict>
</plist>
PLIST
if [ -f "$KC" ]; then
  security unlock-keychain -p "${AUTO_RESUME_SIGNING_PASSWORD:-ar-dev}" "$KC" >/dev/null 2>&1 || true
  codesign --force --deep --keychain "$KC" --sign "$IDENTITY" \
    --identifier io.github.rigel-prometheus.auto-resume "$APP"
else
  codesign --force --deep --sign "$IDENTITY" \
    --identifier io.github.rigel-prometheus.auto-resume "$APP"
fi
codesign --verify --deep --strict --verbose=2 "$APP"
echo "signed app: $APP"
