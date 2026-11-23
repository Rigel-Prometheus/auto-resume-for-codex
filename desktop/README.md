# macOS desktop app

## Development build

```bash
./desktop/scripts/make-dev-cert.sh   # one-time local identity, no Apple account
./desktop/scripts/bundle-macos.sh
open "dist/Auto Resume.app"
```

Each contributor should create **their own** local certificate and Keychain. Nothing from
`~/.auto-resume-signing` or the Keychain is committed. Rebuilding with the same certificate keeps
the macOS Accessibility grant stable.

The app is a menu-bar accessory (`LSUIElement`); the pill only appears while Codex is the frontmost
app. Quit from the menu-bar icon.

## Permissions

- **Accessibility** is needed for the exact focused Codex window title/bounds. The app prompts once;
  if the prompt is missed, add `Auto Resume.app` under System Settings → Privacy & Security →
  Accessibility.
- Without Accessibility, the overlay still appears using CoreGraphics metadata, but the title is not
  available and the chat picker is used.

## Distribution

The local certificate is self-signed. A downloaded build triggers Gatekeeper's unidentified-developer
warning once; users can right-click **Open** or run:

```bash
xattr -dr com.apple.quarantine "/Applications/Auto Resume.app"
```

There is no notarized/Developer ID build without an Apple Developer Program membership. The release
script accepts `APPLE_SIGNING_IDENTITY` for a future Developer ID certificate.
