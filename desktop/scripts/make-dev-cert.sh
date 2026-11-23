#!/bin/sh
# One-time local development identity for macOS TCC (no Apple fee).
# Creates a dedicated Keychain + self-signed Code Signing certificate.
set -eu
DIR="${AUTO_RESUME_SIGNING_DIR:-$HOME/.auto-resume-signing}"
KC="${AUTO_RESUME_SIGNING_KEYCHAIN:-$HOME/Library/Keychains/auto-resume-dev2.keychain-db}"
PASS="${AUTO_RESUME_SIGNING_PASSWORD:-ar-dev}"
CERT="auto-resume-dev"
mkdir -p "$DIR"; chmod 700 "$DIR"; cd "$DIR"
if [ ! -f dev.crt ] || [ ! -f dev.key ]; then
  openssl req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes \
    -keyout dev.key -out dev.crt -subj "/CN=$CERT" \
    -addext "keyUsage=critical,digitalSignature" \
    -addext "extendedKeyUsage=critical,codeSigning" \
    -addext "basicConstraints=critical,CA:FALSE"
  openssl pkcs12 -export -legacy -out dev.p12 -inkey dev.key -in dev.crt -passout "pass:$PASS"
fi
if [ ! -f "$KC" ]; then security create-keychain -p "$PASS" "$KC"; fi
security set-keychain-settings -lut 21600 "$KC"
security unlock-keychain -p "$PASS" "$KC"
security import dev.p12 -k "$KC" -P "$PASS" -A >/dev/null
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$PASS" "$KC" >/dev/null 2>&1 || true
# Trust it as a root for this user. macOS may ask for authentication once.
security add-trusted-cert -d -r trustRoot -k "$KC" dev.crt >/dev/null 2>&1 || true
echo "dev signing identity ready:"
security find-identity -v -p codesigning "$KC"
