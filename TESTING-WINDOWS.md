# Testing auto-resume on Windows

Thanks for helping. This takes about 30 minutes. Use a **disposable Codex chat**: the test sends it a
few short messages.

Earlier rounds already covered the command-line queue tests, chat detection, and the desktop app's
pill, panel, scheduling, editing and tray settings; those steps are no longer listed. What's left is
keep-awake, and the newer parts of the desktop app: attachments, skills, unsent prompts, quitting,
the icon's panel with About and updates, scheduled new sessions (also in WSL), and removal.

**Set one up first:** in the Codex app, start a new chat in a throwaway project folder with nothing
important in it, and give it a distinctive name (e.g. `auto-resume test`). Never use a chat you care
about; queued prompts run with that chat's own settings and permissions.

**Please share only the redacted summary at the end.** Leave out usernames, file paths, chat names,
chat or thread IDs, and message text.

## 1. Get the binaries

- **Download:** open the repository's **Actions** tab and pick the latest green run of the branch
  you're testing. Download the `auto-resume-v<version>-windows-x64-portable` artifact and unzip it into
  a new folder (the `…-setup.exe` artifact is the installer, downloaded as the plain file, if you'd rather test that). Builds of a branch
  other than `main` are named `…-windows-x64-test-<commit>-portable` and show "(test build
  <commit>)" after the version in About and in `doctor`: check it, so you know you're running the
  build you meant to. Downloading artifacts needs a GitHub login.
- **SmartScreen warning:** the binaries are unsigned, so Windows may say "Windows protected your PC".
  Choose **More info → Run anyway**, or unblock the files in their Properties.
  The artifact contains `auto-resume.exe` (the command-line tool), `m1b-detect.exe` (a session
  recognition test tool) and `auto-resume-desktop.exe` (the desktop app, step 4).
- **Or build from source:** `cargo build --release` with Rust installed, plus
  `cargo build --release --manifest-path desktop\Cargo.toml` for the desktop app.

Run the commands below in PowerShell from that folder: `.\auto-resume.exe …`.

## 2. Quick check (Codex app open)

```powershell
.\auto-resume.exe doctor
```

It should start (0.2.0 and 0.1.1 could fail here with error `0xC0000139`) and show a `codex:` path,
`app running: true` and `codex queue: supported`. If it can't find `codex.exe` (an npm install that
`doctor` can't resolve), point `AUTO_RESUME_CODEX` at the real `codex.exe` for your user account, as
in earlier rounds, and open a new PowerShell window.

## 3. Keep-awake (needs an admin PowerShell for the check)

Get your disposable chat's ID: open it in the Codex app, then run `.\auto-resume.exe detect`; it
prints `open chat: <name> (<id>)`. Start the scheduler in a second PowerShell window and leave it
running:

```powershell
.\auto-resume.exe run
```

Then schedule:

```powershell
.\auto-resume.exe schedule --thread <id> --message "Reply with exactly: win-awake-ok" --in-min 10 --keep-awake
```

While `run` is waiting, open PowerShell **as administrator** and run:

```powershell
powercfg /requests
```

Under `SYSTEM:`, there should be an entry for `auto-resume.exe` that says it's waiting to queue a
scheduled Codex prompt. About 5 minutes after the prompt is queued, run it again: the entry should be
gone. If you know your laptop uses Modern Standby, note whether it still went to sleep while the entry
was listed. Stop the scheduler with Ctrl+C when done.

## 4. Desktop app

The desktop app (`auto-resume-desktop.exe`) is a small "auto-resume +" button (the pill) that sits on
the Codex window, plus an icon in the notification area. It uses the same schedule store as the
command-line tool and runs the scheduler itself while it is open. It needs WebView2, which Windows
10/11 normally already has.

**Before you start:** stop the `auto-resume.exe run` window from step 3 (Ctrl+C), so the tests below
show the app's own scheduler at work. Then launch the app from a **new** PowerShell window, so it sees
any setting from step 2:

```powershell
.\auto-resume-desktop.exe
```

Throughout, watch for **console windows** flashing up (black command-prompt windows). There should be
none.

If something goes wrong (for example the pill never appears), the app keeps a short event log at
`%LOCALAPPDATA%\auto-resume\desktop.log`: start-up, when the pill was shown or hidden, and any
automatic reload of the panel, and how Codex's window was recognised. It has no chat names or prompts; please include its last few lines.

**I3. Attachments.** In the panel, on your disposable chat:
- Click the paperclip at the bottom left of the prompt box: the panel becomes **Add attachments**,
  with a dashed drop area. Click on Explorer: the panel stays visible and in front.
- Drag two files from Explorer over it at once: the area lights up and says it will add 2. After you
  let go, both appear in a row under it, and hovering one shows a small round ×. Remove one with it.
- **Browse…** opens the Windows file picker; pick a small `.txt` file. Take a screenshot
  (Win+Shift+S) and press Ctrl+V: it appears too.
- **Done** (or Esc) returns to the prompt, with the same items in a row in the prompt box. Clicking a
  file opens Explorer with it selected; clicking the screenshot shows a larger preview (Esc closes it).
- Prompt: `Reply with the first line of the text file and describe the image in five words.`, timing
  **Now**, **Queue**. The chat gets **exactly one** new turn that answers both, and the attachments
  show in Codex's message.

**I4. Skills.** In the panel, on your disposable chat (it needs at least one Codex skill; any user
skill works, the prompt below never runs it):
- Click after the prompt text and type `$`: a list of the chat's skills opens under the prompt box.
  Type a few letters: it narrows. Press ↓ then Enter: the skill appears as a blue pill with a cube.
- The pill acts as one piece: ← / → step over it, Backspace right after it removes it whole, Ctrl+Z
  brings it back.
- Click the cube button next to the paperclip: a `$` is typed and the list opens again. Press Esc:
  the list closes, the panel stays open.
- Type Chinese, Japanese or Korean text right before a pill with an input method: the pill keeps its
  colour while you compose, and Enter that confirms a character neither queues nor picks.
- Look at a pill closely (Windows draws it in Segoe UI): the cube and the name sit inside the tint
  with even room on all four sides, a small gap between cube and name, and a pill near a line's end
  moves to the next line whole (never split, not even at a `-` in its name). Check Dark mode too.
- Copy a selection that holds a pill (Ctrl+C) and paste it (Ctrl+V) at the end: it comes back as a
  pill. Paste the same into Notepad: it reads `$name`. Copy a skill chip from Codex's own message box
  and paste it into the panel: it becomes a pill; a `$name` you typed in Codex stays plain text.
- Leave the panel open, add a skill (for example copy a skill folder into your user skills folder), close
  the panel and open it again: within a second or two the new skill is in the `$` list.
- Prompt: put one pill first, then `Don't run the skill and don't use any tools. Reply with only the
  skill's name.`, timing **Now**, **Queue**. Codex's message shows the skill as a chip, and the reply
  names it.

**I5. Unsent prompts.** In the panel, on your disposable chat:
- Replace the prompt with `win-draft-check` and add a pill, but don't queue. Close the panel (− or
  Esc) and open it again: the same text and pill are back. Clear the box, close, open: the ready-made
  prompt is back (an empty box isn't kept).
- Write `win-draft-check` again, then **Quit** in the notification-area icon's panel and start
  it again: the panel shows the ready-made prompt (unsent prompts are kept only while the app runs).

**J. Quitting stops the scheduler.**
- Schedule a prompt on the disposable chat 3 minutes ahead (`Reply with exactly: win-quit-ok`), then
  choose **Quit** in the notification-area icon's panel.
- Wait until the time has passed: `list` should still show it `pending`, and nothing should arrive.
- Relaunch the app: within about a minute it should be `queued`, with exactly one turn.

**K. The icon's panel, About and updates.**
- Click the notification-area icon (left or right button): a panel opens just above the icon, inside
  the screen. Click the icon again, click elsewhere, or press Esc: it closes. With the taskbar moved
  to the top or a side, it opens next to the icon there.
- Change Appearance, Language and the two new-session settings: each applies at once (the pill
  follows the theme and language), and the panel shows the same values when opened again.
- **About**: the version, license and **Website** (opens the project page in your browser) inside
  the panel; **Back** returns.
- The ↻ by the version: with the newest release installed it shows "Up to date ✓" and the panel stays
  open. With Wi-Fi off, it shows "Couldn't check".
- (Only with a release newer than the installed copy.) The installed copy offers **Install**
  and **Later**, and shows what's new in the panel. **Install**: after
  it, auto-resume closes, upgrades in the same folder and starts again; About shows the new version.
  The portable copy offers **Download page** instead.

**L. A scheduled new session.**
- In the panel, pick **+ New session** in the chat list, choose the throwaway project, write
  `Reply with exactly: win-new-ok`, and schedule it 2 minutes ahead.
- At that time the pill's dot pulses blue; then a bar by the pill says how it went. Leave Codex in front
  and the mouse and keyboard alone: within about 15 seconds the focus leaves Codex for a moment and
  comes back (**Auto refresh**), and the new chat is listed under the project with its reply `win-new-ok`.
- (Only with Codex connected to WSL, and the Codex CLI installed in the distro.) Do the same with the
  **WSL** switch beside the project. Afterwards a note offers **Restart Codex**; click it: Codex closes by itself (no "end task" prompt, nothing forced) and opens
  again within about a minute, with the new WSL chat listed. The tray icon of Codex comes back, and no second Codex window appears.
- Afterwards, `desktop.log` has a line `Codex window: package …`; please copy what follows
  `package` (it names the app's package, not you).

**M. Removing it (do this last).** Tick **Open at login** in the notification-area icon's panel first.
- Portable: choose **Quit**, then double-click `clear_reg.cmd` in the folder. It should
  say it removed "Open at login", and the `Run` value should be gone:
  `Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run | Select-Object auto-resume`.
  Run it again: it should say there's nothing to remove.
- Installer: uninstall from Settings > Apps. It asks whether to delete your schedules and settings:
  answer **No**. auto-resume disappears from Settings > Apps and the Start menu, the `Run` value is
  gone, `%LOCALAPPDATA%\io.github.rigel-prometheus.auto-resume` is gone, and
  `%LOCALAPPDATA%\auto-resume` is still there.

## 5. Redacted summary to send back

```
Windows version:
Codex app version (Settings/About):
auto-resume version (from doctor or About):
doctor: started (yes/no), codex path shown (yes/no), app running (yes/no), codex queue supported (yes/no):
Keep-awake (step 3): listed in powercfg /requests while waiting (yes/no), gone after (yes/no), slept anyway (yes/no/not tried):
Desktop app I3 (attachments): panel stayed in front over Explorer (yes/no), two dropped files added and × on hover (yes/no), Browse and Ctrl+V added (yes/no), Done kept the items (yes/no), file opened Explorer / image previewed (yes/no), one turn answering both (yes/no):
Desktop app I4 (skills): list opened on $ and narrowed (yes/no), pill steps/deletes/undoes as one piece (yes/no), cube button and Esc (yes/no), CJK input before a pill OK (yes/no), pill even and never split in Segoe UI / Dark (yes/no), copy-paste kept pills, Notepad got $name, Codex chip pasted as pill (yes/no), new skill appeared after reopening (yes/no), Codex showed the skill chip and the reply named it (yes/no):
Desktop app I5 (unsent prompts): draft came back after reopening (yes/no), empty box not kept (yes/no), gone after quitting the app (yes/no):
Desktop app J (quit): stayed pending while quit (yes/no), fired once after relaunch (yes/no), delay:
Desktop app K (panel/about/updates): panel opens by the icon and closes on click-away/Esc (yes/no), settings apply (yes/no), About and Website work (yes/no), ↻ says up to date and stays open (yes/no), offline message (yes/no), Install upgraded and restarted (yes/no/not tried):
Desktop app L (new session): pulsed and reported (yes/no), chat listed with its reply by itself (yes/no), WSL: Restart Codex closed and reopened Codex without forcing, chat listed (yes/no/not tried), Codex window line in desktop.log:
Desktop app M (removal): portable clear_reg.cmd removed Open at login (yes/no / not tried), installer uninstall kept the data folder (yes/no / not tried):
Console windows seen at any point (none / when):
Anything odd (errors, console windows, duplicates; last lines of desktop.log if relevant):
```
