# macOS desktop app

## Development build

```bash
./desktop/scripts/make-dev-cert.sh   # optional: one-time local identity, no Apple account
./desktop/scripts/bundle-macos.sh
open "dist/Auto Resume.app"
```

`make-dev-cert.sh` is optional. Without it, `bundle-macos.sh` signs ad hoc; that works, but macOS asks
for Accessibility again after every rebuild. With it, rebuilding with the same certificate keeps the
grant. The script creates a dedicated Keychain with a random password (stored in
`~/.auto-resume-signing/keychain-pass`, mode 600), lets only `codesign` use the key, and trusts the
certificate for code signing only, for your user only. Each contributor creates **their own**; nothing
from `~/.auto-resume-signing` or the Keychain is committed.

If an older checkout left an `auto-resume-dev2` Keychain but no `keychain-pass` file, either set
`AUTO_RESUME_SIGNING_PASSWORD` for one build or remove that Keychain and rerun `make-dev-cert.sh`.
Otherwise `bundle-macos.sh` deliberately falls back to an ad-hoc signature rather than guessing the
old password.

The panel lists only active (pending/waiting-for-reset) schedules. It opens on the detected chat: if
that chat already has an active schedule, the schedule opens for editing; otherwise the form is a new
schedule for that chat. Another chat's schedule is never loaded automatically. **+ New** starts another
schedule for the same chat; clicking a row under **N scheduled** opens that schedule. **Delete** cancels
the open schedule and moves to the chat's next one, if any. Queued and finished schedules are history
and are hidden.

The app is a menu-bar accessory (`LSUIElement`); the pill only appears while Codex is the frontmost
app. For normal use launch the `.app` bundle so macOS attributes TCC to Auto Resume. The raw executable
still runs for development, but its Accessibility request will be attributed to the terminal. Quit from
the menu-bar icon's panel. A second launch exits because a single-instance lock is held.

The app runs the scheduler loop (the same one as `auto-resume run`) in a background thread while it is
open. Quitting it stops that scheduler; pending schedules stay saved and fire once the app (or
`auto-resume run`) runs again.

## Using it

- Click the pill on the Codex window. The panel opens with the cursor in the prompt; ⌘↵ (Ctrl+↵ on
  Windows) queues it, Esc closes. If the open chat already has a schedule, it opens for editing.
- The chip next to the button sets when it's sent: after the next usage reset (default, with the time
  shown), at a time you pick, or now. The pill shows a countdown to the next scheduled prompt.
- Click the chat name to send to another chat; `N scheduled` lists the other schedules.
- The paperclip at the bottom of the prompt box turns the panel into a drop box: it stays up and in
  front (it doesn't step aside) while you drag files over from Finder / Explorer, has **Browse…** for
  the system file picker, and accepts a pasted screenshot; **Done** or Esc returns. Pasting an image
  straight into the prompt box works too. Attachments sit in
  one row that scrolls, with a counter for those out of view; × on hover removes one. Clicking a file
  reveals it in Finder / Explorer (never opens it); clicking an image previews it, the panel growing to
  at most 640 × 480 points and 70% of the screen. Images need Codex's experimental queue API.
- Skills: `$` in the prompt, or the cube next to the paperclip, opens a list of the chat's skills
  (`list_skills`, from Codex's read-only `skills/list` for the chat's folder, re-scanned on every
  panel open so a newly installed skill shows up without restarting). A picked skill shows
  as a pill: a layer behind the transparent textarea draws the text with each skill tinted and a
  cube icon (`ui/tokens.js`, tested with `node --test desktop/ui-tests/tokens.test.cjs`). The schedule stores plain text:
  `$name`, or `[$name](path)` when two skills share the name. A shared name with no copy chosen is
  an amber pill and blocks queueing until one is picked. Copy puts the saved form on the
  clipboard as plain text and each pill as an HTML span with the attributes the Codex app uses
  for its own skill pills, so pills paste back as pills here and between this panel and Codex's
  message box; a typed `$name` stays text.
- Unsent prompts: closing the panel keeps an edited, unqueued prompt (or an edited schedule not
  yet updated) for its chat, and opening the panel on that chat brings it back. Choosing another
  chat moves the prompt being written there, as before. Drafts live only in the page's memory
  (never on disk or in localStorage), so quitting the app clears them; Queue, Update or Delete
  drops the chat's draft, and an emptied prompt isn't kept (the default prompt comes back).
- The pill sits in the middle of Codex's right edge. Drag it anywhere on the Codex window: marks on
  Codex's edges show the eight anchor points (an L in each corner, a bar in the middle of each edge),
  the nearest one longer and in the accent colour, and the pill keeps its distance from that point as
  Codex moves or resizes. Near the bottom middle, for example, it stays by the input box. The marks
  are solid shapes that slide in from the edge rather than fade (see below). **Reset position** in
  the tray popover brings it back.
- The open panel steps aside while another app is in front and comes back with Codex, keeping what
  you typed.
- When the open chat already has a schedule, **+ New** in the footer starts another one.
- **+ New session** in the chat list (chosen automatically when Codex shows its New session screen)
  schedules a brand-new session instead: a Codex project (`project/list`; other folders are refused)
  or **No project**, the gray default as in Codex (the run makes `<base>/<date>/<name>` and starts the session there without
  `projectId`; the base folder is in the settings, default `~/Documents/Codex`),
  and under **Session settings** model, reasoning, mode, sandbox and title. The scheduler runs it on
  its own `codex app-server` (`thread/start`, then the first `turn/start` with approvals set to
  never); the pill's dot pulses blue while it runs, and quitting or updating asks first. A receipt
  by the pill shows the outcome. Codex lists the session when its window next becomes active; if it is
  already in front, the app takes focus for a moment and gives it back (**Auto refresh**). A session
  that ran in WSL shows only after Codex restarts, so there the receipt offers **Restart Codex**. If the process stopped during the
  first turn, the next start resumes the thread (`thread/resume`) and sends one follow-up turn
  (empty by default; "Continue where you left off." with **If interrupted: Continue** in the
  settings).
- The settings window (`ui/settings.html`, `src/settings.rs`) is an ordinary fixed-size window with every
  setting, one page per topic, and **About** with the same update check. It saves at once through the
  popover's commands; the code both pages use is in `ui/settings-common.js`. Closing it hides it. On
  macOS, opening the panel also puts it away, since focusing the panel would bring it over Codex.
- The tray icon opens a popover instead of a menu (`ui/popover.html`, `src/popover.rs`): a small
  window placed by the icon that hides when it loses focus, as a menu would. It shows what is
  scheduled (or that a new session is running) and has the settings used most: **Appearance**
  (System, Light or Dark: set it to match Codex's own theme, which the app can't read), **Language**,
  **Open at login** and **Default prompt**. Below them are **More settings…** and **About** (both open
  the settings window), **Reset position**, the ↻ check for updates (only when chosen:
  one request to GitHub's API for the latest release; a newer one opens an update view in the
  popover with its notes up to their first `---` line, drawn as text, never HTML; **Install**, where offered, downloads the release's installer, checks GitHub's SHA-256 digest, and on macOS that the new app meets the running
  app's code-signing requirement, then installs it: a silent setup on Windows, an in-place update and
  relaunch on macOS. A user-installed app bundle is updated in place without an administrator prompt;
  if the bundle is not writable, the Download page is offered instead; with no update it answers in
  place: up to date, or couldn't check) and **Quit** (asks in place while a new session runs). Quitting stops the
  scheduler. Open at login registers the app with Apple's SMAppService on macOS 13+ (listed under System
  Settings → General → Login Items, and removed by macOS when the app is deleted; a LaunchAgent file
  left by earlier versions is replaced at start-up), writes a per-user LaunchAgent
  (`~/Library/LaunchAgents`) on macOS 12, or adds a `Run` entry under HKEY_CURRENT_USER on
  Windows; unticking it removes it. On Windows there is one entry, so with two copies installed, the
  one started last is the one that opens at login.
- No translucent pixels: on some Windows setups, translucent overlay pixels reach the screen much
  brighter than intended (screen captures don't show it), so indicators use solid colours, and
  animate by size and position, never opacity.

If the pill doesn't appear, `desktop.log` in the data folder (`~/Library/Application Support/auto-resume`
on macOS, `%LOCALAPPDATA%\auto-resume` on Windows) records start-up, when the pill was shown or hidden, and
any automatic reload of the panel. It contains no chat names or prompts.

## Languages

English (US), Spanish (Latin America, also used for Spain), Brazilian Portuguese (also used for
Portugal), Japanese, Korean and Simplified Chinese are included (Spanish, Portuguese and Korean
are machine-drafted and still need proofreading by native speakers); the app follows the system language unless you
pick one under **Language** in the tray popover or the settings window. All text lives in `ui/locales/`; see
`ui/locales/README.md` to improve a translation or add a language.

## Permissions

- **Accessibility** — labeled **Device Control & Data Access** on macOS 27.0 to 27.2 and **System & App
  Protection Override** from 27.3 on — is needed for the exact focused Codex window title/bounds, and
  for reading the chat title at the top of the Codex window when the window title can't identify the
  chat (see "Finding the open chat" in the main README). The app only reads through it: it never
  clicks, types or changes anything in Codex. macOS has no read-only version of the permission.
- Click **Grant Accessibility…** in the menu-bar icon's panel, or add `Auto Resume.app` manually under
  System Settings → Privacy & Security. From macOS 27.3 on the app asks for access to Codex alone; in
  the list, use **+** and choose only the Codex app (shown as ChatGPT). The button also opens that
  pane, because macOS can suppress its own prompt without showing anything.
- If macOS lists the app but it still says the permission is off (usual after installing a new
  unsigned build, and possible right after a macOS update), quit the app and open it again. If that
  doesn't help, quit it, remove it from the list with **−** or run
  `tccutil reset Accessibility io.github.rigel-prometheus.auto-resume`, and grant it again. The
  permission is not requested automatically at startup. If macOS offers to grant **Terminal** instead, quit the app and launch the `.app` from Finder; do not run the raw executable.
- Without Accessibility, the overlay still appears using CoreGraphics metadata, but the title is not
  available and the chat picker is used.
- The CLI uses the same Accessibility API for `auto-resume detect` and `m1b-detect` (detection from a
  terminal). That needs Accessibility for the terminal app that runs it. This is expected: the earlier
  `osascript`/System Events probe needed Automation permission instead.

## Distribution

The build has no Developer ID, so Gatekeeper blocks a downloaded copy on first launch. Since macOS 15,
right-click → **Open** no longer bypasses this: open the app once, then choose **Open Anyway** in System
Settings → Privacy & Security. Alternatively, remove the quarantine flag:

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

The binary is `desktop\target\release\auto-resume-desktop.exe`. It finds `codex.exe` the same way as
the command-line tool (`AUTO_RESUME_CODEX`, then `PATH` and common install folders), and `doctor`
checks that it supports `codex queue`. Its icon comes from
`desktop\icons\icon.ico` (required by the Windows build). It uses Tauri/WebView2 (Windows 10/11), a notification-area icon, `SetForegroundWindow` for focus return, a named mutex for single-instance, and no Accessibility permission step. It is unsigned; SmartScreen may warn.
