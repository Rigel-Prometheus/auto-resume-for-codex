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

# Record the new version in both lock files. Only this project's own entries
# change: `cargo update -p` would also re-resolve some of their dependencies.
for lock in "$ROOT/Cargo.lock" "$ROOT/desktop/Cargo.lock"; do
  python3 -I - "$lock" "$NEW" <<'PY'
import re, sys
path, new = sys.argv[1:]
text = open(path, encoding="utf-8").read()
total = 0
for name in ("auto-resume", "auto-resume-desktop"):
    text, n = re.subn(r'(\[\[package\]\]\nname = "%s"\nversion = )"[^"]*"' % re.escape(name), r'\g<1>"%s"' % new, text)
    total += n
if total == 0:
    sys.exit(f"no auto-resume package in {path}")
open(path, "w", encoding="utf-8").write(text)
PY
done

echo "version set to $NEW in Cargo.toml, desktop/Cargo.toml and both Cargo.lock files"
