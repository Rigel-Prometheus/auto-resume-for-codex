#!/bin/sh
# Optional, one-time local signing identity for macOS (no Apple fee).
# Without it, bundle-macos.sh signs ad hoc and macOS forgets the Accessibility
# grant after every rebuild; with it, the grant survives rebuilds.
#
# Creates a dedicated Keychain with a random password (kept in
# ~/.auto-resume-signing/keychain-pass, mode 600) and a self-signed certificate
# that is trusted for code signing only, for this user only.
set -eu
DIR="${AUTO_RESUME_SIGNING_DIR:-$HOME/.auto-resume-signing}"
KC="${AUTO_RESUME_SIGNING_KEYCHAIN:-$HOME/Library/Keychains/auto-resume-dev2.keychain-db}"
PASS_FILE="$DIR/keychain-pass"
CERT="auto-resume-dev"
mkdir -p "$DIR"; chmod 700 "$DIR"; cd "$DIR"
umask 077
if [ -n "${AUTO_RESUME_SIGNING_PASSWORD:-}" ]; then
  PASS="$AUTO_RESUME_SIGNING_PASSWORD"
elif [ -f "$PASS_FILE" ]; then
  PASS="$(cat "$PASS_FILE")"
elif [ -f "$KC" ]; then
  echo "existing Keychain has no keychain-pass file; set AUTO_RESUME_SIGNING_PASSWORD" >&2
  echo "or remove $KC and rerun this script." >&2
  exit 1
else
  PASS="$(openssl rand -hex 24)"
fi
printf '%s' "$PASS" > "$PASS_FILE"; chmod 600 "$PASS_FILE"
if [ ! -f dev.crt ] || [ ! -f dev.key ] || [ ! -s dev.p12 ]; then
  openssl req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes \
    -keyout dev.key -out dev.crt -subj "/CN=$CERT" \
    -addext "keyUsage=critical,digitalSignature" \
    -addext "extendedKeyUsage=critical,codeSigning" \
    -addext "basicConstraints=critical,CA:FALSE"
  # OpenSSL 3 needs -legacy for macOS to read the file; Apple's LibreSSL has no such option.
  LEGACY=""
  if openssl pkcs12 -help 2>&1 | grep -q -- -legacy; then LEGACY="-legacy"; fi
  openssl pkcs12 -export $LEGACY -out dev.p12 -inkey dev.key -in dev.crt -passout "pass:$PASS"
fi
if [ ! -f "$KC" ]; then security create-keychain -p "$PASS" "$KC"; fi
security set-keychain-settings -lut 21600 "$KC"
security unlock-keychain -p "$PASS" "$KC"
# Only codesign may use the key (not every app, as `-A` would allow).
security import dev.p12 -k "$KC" -P "$PASS" -T /usr/bin/codesign >/dev/null 2>&1 || true
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$PASS" "$KC" >/dev/null 2>&1 || true
# Trust for code signing only, in this user's trust settings (no -d: not admin-wide).
# macOS may ask for your login password once.
security add-trusted-cert -r trustRoot -p codeSign -k "$KC" dev.crt >/dev/null 2>&1 || true
echo "dev signing identity ready:"
security find-identity -v -p codesigning "$KC"
