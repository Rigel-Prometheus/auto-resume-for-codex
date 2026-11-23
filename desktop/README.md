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

The panel lists only active (pending/waiting-for-reset) schedules and opens with the most recent one
in edit mode. **Create new schedule** switches to a blank form; **Edit**/row selection reloads an
existing one. **Delete** cancels it. Queued and terminal schedules are history and are hidden.

The app is a menu-bar accessory (`LSUIElement`); the pill only appears while Codex is the frontmost
app. For normal use launch the `.app` bundle so macOS attributes TCC to Auto Resume. The raw executable
still runs for development, but its Accessibility request will be attributed to the terminal. Quit from
the menu-bar icon. A second launch exits because a single-instance lock is held.

## Permissions

- **Accessibility** — labeled **Device Control & Data Access** on macOS 26/27 — is needed for the
  exact focused Codex window title/bounds. Choose **Grant Accessibility…** from the menu-bar icon (or
  add `Auto Resume.app` manually under System Settings → Privacy & Security → Device Control & Data
  Access). It is not requested automatically at startup. If macOS offers to grant **Terminal**
  instead, quit the app and launch the `.app` from Finder; do not run the raw executable.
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


## Windows

Build the GUI with:

```powershell
cargo build --release --manifest-path desktop\Cargo.toml
```

The binary is `desktop\target\release\auto-resume-desktop.exe`. It uses Tauri/WebView2 (Windows 10/11), a notification-area icon, `SetForegroundWindow` for focus return, a named mutex for single-instance, and no Accessibility permission step. It is unsigned; SmartScreen may warn.
