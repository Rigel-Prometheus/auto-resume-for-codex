#!/bin/sh
# Package dist/Auto Resume.app into a drag-to-install disk image for a release.
# Run ./desktop/scripts/bundle-macos.sh first. Uses only built-in macOS tools.
set -eu
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
APP="$ROOT/dist/Auto Resume.app"
if [ ! -d "$APP" ]; then
  echo "no app to package: run ./desktop/scripts/bundle-macos.sh first" >&2
  exit 1
fi
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
# The CPU types the app was built for, e.g. "arm64" (or "x86_64-arm64" for a universal build).
ARCH="$(lipo -archs "$APP/Contents/MacOS/auto-resume" | tr ' ' '-')"
OUT="$ROOT/dist/auto-resume-v$VERSION-macos-$ARCH.dmg"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
# ditto keeps the app's code signature and extended attributes intact.
ditto "$APP" "$STAGE/Auto Resume.app"
# The usual drag-to-install target next to the app.
ln -s /Applications "$STAGE/Applications"

rm -f "$OUT"
# `diskutil image` is the current tool (hdiutil create is deprecated on recent
# macOS); fall back to hdiutil where diskutil has no `image` verb yet. UDZO is the
# widely compatible compressed format.
if diskutil image create from --help >/dev/null 2>&1; then
  diskutil image create from --format UDZO --volumeName "Auto Resume" "$STAGE" "$OUT" >/dev/null
else
  hdiutil create -volname "Auto Resume" -srcfolder "$STAGE" -format UDZO -ov "$OUT" >/dev/null
fi
hdiutil verify "$OUT" >/dev/null
echo "disk image: $OUT"
