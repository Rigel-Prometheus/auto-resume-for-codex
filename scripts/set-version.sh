#!/bin/sh
# Set the app's version everywhere it is recorded:
#
#   ./scripts/set-version.sh 0.2.0
#
# The version lives in Cargo.toml (the single source) and must match in
# desktop/Cargo.toml; both Cargo.lock files record it too. Everything else reads it
# at build time: the About item, `auto-resume --version`, the macOS app's Info.plist
# (bundle-macos.sh), the .dmg and Windows release names, the installer, and the
# Windows .exe properties. CI fails if the two Cargo.toml files disagree.
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
NEW="${1:?usage: set-version.sh <version, e.g. 0.2.0>}"
if ! printf '%s' "$NEW" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
  echo "not a version like 1.2.3 or 1.2.3-beta.1: $NEW" >&2
  exit 1
fi

# Replace only the [package] version (the first top-level `version = ...` line).
for manifest in "$ROOT/Cargo.toml" "$ROOT/desktop/Cargo.toml"; do
  python3 -I - "$manifest" "$NEW" <<'PY'
import re, sys
path, new = sys.argv[1:]
text = open(path, encoding="utf-8").read()
text, n = re.subn(r'(?m)^version = "[^"]*"', f'version = "{new}"', text, count=1)
if n != 1:
    sys.exit(f"no [package] version in {path}")
open(path, "w", encoding="utf-8").write(text)
PY
done

# Record the new version in both lock files (no downloads).
cargo update --offline --quiet -p auto-resume --manifest-path "$ROOT/Cargo.toml"
cargo update --offline --quiet -p auto-resume -p auto-resume-desktop --manifest-path "$ROOT/desktop/Cargo.toml"

echo "version set to $NEW in Cargo.toml, desktop/Cargo.toml and both Cargo.lock files"
