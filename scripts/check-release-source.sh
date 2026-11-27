#!/bin/sh
# Check the source archives GitHub will publish with a release for personal data,
# before the release goes out.
#
#   ./scripts/check-release-source.sh            # the current commit (HEAD)
#   ./scripts/check-release-source.sh v0.1.0     # a tag or any commit
#
# GitHub builds a release's "Source code (zip / tar.gz)" with git archive from the
# release tag. This builds the same two archives of the same commit in a temporary
# folder, checks every file in them, and deletes them again. It exits with an
# error, listing what it found, if anything personal or secret is in them.
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
REF="${1:-HEAD}"
COMMIT="$(git rev-parse --verify "$REF^{commit}")"
VERSION="$(git show "$COMMIT:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)"
NAME="auto-resume-v$VERSION"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT

if [ "$REF" = "HEAD" ] && [ -n "$(git status --porcelain)" ]; then
  echo "note: uncommitted changes are NOT included; archiving the last commit $(git rev-parse --short HEAD)" >&2
fi

ZIP="$OUT/$NAME.zip"
TGZ="$OUT/$NAME.tar.gz"
git archive --format=zip --prefix="$NAME/" -o "$ZIP" "$COMMIT"
git archive --format=tar.gz --prefix="$NAME/" -o "$TGZ" "$COMMIT"

# Check every file in both archives, binary files too, as UTF-8 and UTF-16.
# Looked for: this machine's account name and home folder, the git email (unless
# it is GitHub's no-reply address), any user-folder path, and common secret formats.
ACCOUNT="$(id -un)" HOME_DIR="$HOME" GIT_EMAIL="$(git config user.email || true)" \
python3 -I - "$ZIP" "$TGZ" <<'PY' || exit 1
import os, re, sys, tarfile, zipfile

literals = {os.environ["ACCOUNT"], os.environ["HOME_DIR"]}
email = os.environ.get("GIT_EMAIL", "")
if email and not email.endswith("@users.noreply.github.com"):
    literals.add(email)
literals = [s for s in literals if len(s) >= 3]
patterns = [
    (rb"/Users/[A-Za-z0-9._-]+", "macOS user folder"),
    (rb"(?i)[A-Z]:\\+Users\\+[A-Za-z0-9._-]+", "Windows user folder"),
    (rb"/home/[A-Za-z0-9._-]+/", "Linux home folder"),
    (rb"-----BEGIN [A-Z ]*PRIVATE KEY-----", "private key"),
    (rb"\b(?:ghp|gho|ghu|ghs|github_pat)_[A-Za-z0-9_]{20,}", "GitHub token"),
    (rb"\bsk-[A-Za-z0-9_-]{20,}", "API key (sk-)"),
    (rb"\bAKIA[0-9A-Z]{16}\b", "AWS access key"),
]

def files(path):
    if path.endswith(".zip"):
        with zipfile.ZipFile(path) as z:
            for n in z.namelist():
                if not n.endswith("/"):
                    yield n, z.read(n)
    else:
        with tarfile.open(path) as t:
            for m in t.getmembers():
                if m.isfile():
                    yield m.name, t.extractfile(m).read()

problems = []
for archive in sys.argv[1:]:
    count = 0
    for name, data in files(archive):
        count += 1
        if name.split("/", 1)[-1].startswith((".git/", "dist/", "target/")):
            problems.append(f"{name}: should not be in a source archive")
        views = [data]
        try:
            views.append(data.decode("utf-16-le", "ignore").encode())
        except Exception:
            pass
        for view in views:
            for s in literals:
                if s.encode() in view:
                    problems.append(f"{name}: contains this machine's {'email' if '@' in s else 'account/home path'}")
            for rx, what in patterns:
                if re.search(rx, view):
                    problems.append(f"{name}: {what}")
    print(f"checked {count} files in the {'zip' if archive.endswith('.zip') else 'tar.gz'} archive")

if problems:
    print("NOT SANITIZED:", *sorted(set(problems)), sep="\n  ", file=sys.stderr)
    sys.exit(1)
print("sanitized: no account name, home path, personal email, user-folder path or secret found")
PY
echo "commit checked: $(git rev-parse --short "$COMMIT") ($NAME)"
