# Testing auto-resume on Windows

Thanks for helping. This takes about an hour. Use a **disposable Codex chat**: the test sends it a
few short messages.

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
  recognition test tool) and `auto-resume-desktop.exe` (the desktop app, step 6).
- **Or build from source:** `cargo build --release` with Rust installed, plus
  `cargo build --release --manifest-path desktop\Cargo.toml` for the desktop app.

Run the commands below in PowerShell from that folder: `.\auto-resume.exe …`.

## 2. Check that it finds `codex.exe`

```powershell
where.exe codex
```

- **If it lists a `codex.exe`:** you're set.
- **If it lists only `codex.cmd` or `codex.ps1`** (an npm install): auto-resume doesn't run the shim,
  because a shell shim can't pass a multi-line message safely. It uses the `codex.exe` inside the
  npm package instead (`doctor` in step 3 shows that path). Only if `doctor` can't find it (for
  example with pnpm), look for the real executable inside the package:

  ```powershell
  Get-ChildItem (Join-Path (npm root -g) '@openai\codex') -Recurse -Filter 'codex*.exe'
  ```

  Then point auto-resume at it. Set it for your user account, so that **every** PowerShell window
  sees it, including the second one that runs the scheduler in step 5:

  ```powershell
  [Environment]::SetEnvironmentVariable('AUTO_RESUME_CODEX', 'C:\full\path\to\that\codex.exe', 'User')
  ```

  Close and reopen PowerShell afterwards; only new windows pick it up. Remove it when you're done
  testing with the same command and `$null` as the value.

## 3. Environment check (Codex app open)

```powershell
.\auto-resume.exe doctor
```

Note:
- whether `codex:` shows a path, and the `codex version`;
- **`app running:`**, which should be `true` with the app open. Also note the app's process name in
  Task Manager (Details tab). The tool currently looks for `ChatGPT.exe`;
- `account type:` (expected `chatgpt`), and whether the `limits:` line appears without an error;
- `codex queue:` should say `supported`. If it says `NOT SUPPORTED`, that Codex CLI is too old:
  update it the way you installed it (OpenAI's install instructions, or
  `npm install -g @openai/codex@latest`), then run `doctor` again. If another up-to-date `codex.exe`
  is installed elsewhere, you can point `AUTO_RESUME_CODEX` at it as in step 2.

Then close the app's window and check Task Manager:
- Does the app keep running (e.g. in the tray), or does it exit?
- Does `doctor` still say `app running: true`?

## 4. Session recognition

With the app open on your disposable chat:

```powershell
.\m1b-detect.exe --expect-name '<your test chat name>'
```

- **Report:** the number of chats listed, their `source` values, and whether `expected … present` is YES.
- **Disposable chat's UUID:** copy it from the output (the quoted id on its line). You need it in step 5.
- **Window title:** on Windows the Codex window title is the app name (e.g. `ChatGPT`), not the
  chat name, so it does not follow chat switches. Do not use the old live-title test for detection;
  use **4b** below instead.
- **Typed-title smoke (not live):** exercise the matcher with a synthetic title, for example:

  ```powershell
  .\m1b-detect.exe --title '<your test chat name> — Codex'
  ```

- **Report** for the typed-title run only: the `tier`, the `confidence`, and whether it resolved to
  your chat. This proves the matcher, not live Windows detection.

### 4b. Chat detection

The desktop app now finds the open chat from the chat title shown at the top of the Codex window,
through Windows UI Automation (the interface screen readers use). It only reads. Check it with the
command-line tool; it prints the matched chat, and with `--explain` only element types and positions,
never other text:

```powershell
.\auto-resume.exe detect --explain
```

Run it with Codex showing, in turn:
1. your disposable chat;
2. a different chat (open it; send nothing);
3. the "new chat" screen (nothing sent): it should find **no** chat;
4. your disposable chat with another app in front of Codex;
5. your disposable chat again right after switching to it (the first read may take up to a second).

- **Report** for each: `route`, `header source`, `tier`, whether `open chat` is the right one (yes/no),
  and the `header: read … elements in … ms` line. Also send the `--explain` list for case 1; it has no
  chat names in it.
- If it says the content "isn't available to UI Automation yet", run it again and note whether the
  second run works.

## 5. Queue tests

Start the scheduler in a second PowerShell window, opened after any step 2 or step 4 settings, and
leave it running:

```powershell
.\auto-resume.exe run
```

**A. App open (on another chat):**

```powershell
.\auto-resume.exe schedule --thread <uuid> --message "Reply with exactly: win-open-ok" --in-min 2
```

After about 2–3 minutes:
- `.\auto-resume.exe list` should show `queued`.
- The disposable chat should get **exactly one** new turn replying `win-open-ok`.

**B. App fully closed, then opened.** Exit the app completely, including the tray, then run:

```powershell
.\auto-resume.exe schedule --thread <uuid> --message "Reply with exactly: win-closed-ok" --in-min 2
```

Wait until `list` shows `queued`, then open the app. Does the turn run, exactly once, and how long
after launch?

**C. Multi-line message:**

```powershell
.\auto-resume.exe schedule --thread <uuid> --message "Line one`nLine two: reply with exactly: win-multiline-ok" --in-min 2
```

Does the message arrive with both lines intact?

**D. Keep-awake (optional, needs an admin PowerShell for the check):**

```powershell
.\auto-resume.exe schedule --thread <uuid> --message "Reply with exactly: win-awake-ok" --in-min 10 --keep-awake
```

While `run` is waiting, open PowerShell **as administrator** and run:

```powershell
powercfg /requests
```

Under `SYSTEM:`, there should be an entry for `auto-resume.exe` that says it's waiting to queue a
scheduled Codex prompt. About 5 minutes after the prompt is queued, run it again: the entry should be
gone. If you know your laptop uses Modern Standby, note whether it still went to sleep while the entry
was listed.

**E. Settings, log, cancel.**

```powershell
.\auto-resume.exe config
.\auto-resume.exe config get stagger-minutes
.\auto-resume.exe config set stagger-minutes 2
.\auto-resume.exe log --limit 5
```

`config` should show `stagger-minutes = 2`; `log` should show the recent `queued` insertions with their
queue item ids.

Then test cancel before insertion:

```powershell
.\auto-resume.exe schedule --thread <uuid> --message "cancel test" --in-min 10
.\auto-resume.exe list
.\auto-resume.exe cancel <the new schedule id or prefix>
.\auto-resume.exe list
```

The state should become `canceled`, and no queue call should happen. Stop the scheduler with Ctrl+C when
done.

## 6. Desktop app

The desktop app (`auto-resume-desktop.exe`) is a small "auto-resume +" button (the pill) that sits on
the Codex window, plus an icon in the notification area. It uses the same schedule store as the
command-line tool and runs the scheduler itself while it is open. It needs WebView2, which Windows
10/11 normally already has.

**Before you start:** stop the `auto-resume.exe run` window from step 5 (Ctrl+C), so the tests below
show the app's own scheduler at work. Then launch the app from a **new** PowerShell window, so it sees
any settings from steps 2 and 4:

```powershell
.\auto-resume-desktop.exe
```

Throughout, watch for **console windows** flashing up (black command-prompt windows). There should be
none.

If something goes wrong (for example the pill never appears), the app keeps a short event log at
`%LOCALAPPDATA%\auto-resume\desktop.log`: start-up, when the pill was shown or hidden, and any
automatic reload of the panel. It has no chat names or prompts; please include its last few lines.

**F. Start-up and the pill.**
- A coloured auto-resume icon appears in the notification area (it may be under the `^` overflow).
- Bring Codex to the front: the pill appears on the Codex window. Switch to another app: it disappears.
  Back to Codex: it reappears.
- Run `.\auto-resume-desktop.exe` again from another window: the second copy should say that
  auto-resume is already running and exit.

**G. The pill and the panel.** With Codex in front, open your disposable chat.
- The pill sits in the middle of Codex's right edge, with soft rounded edges. Look closely for a **thin
  border, a square outline or a cut-off shadow** around the pill or, later, the panel: borderless
  see-through windows sometimes get one on Windows 10/11. Does the pill cover anything of Codex's?
- Click the pill: the panel grows out of it with the cursor in the prompt box. Is it **entirely on
  screen**, with nothing cut off at the bottom while it's still looking for the chat?
- With the panel open and some text typed, switch to another app: the panel disappears. Back to
  Codex: it returns, with your text still there.
- The top line shows your disposable chat's name quickly (about how long?). If it shows an amber line
  (**Confirm** or **Choose ▾**) instead, note which.
- Drag the pill (press and move): marks slide in from the Codex window's edges, an L in each corner
  and a bar in the middle of each edge; the one nearest the pill is longer and blue, and changes as
  you drag. They should sit on Codex's own edges, not the screen's, and slide back into the edge when
  you let go. Close to the blue mark the pill snaps onto it. Drop it
  near the bottom middle, above the input box. It should follow the mouse smoothly and stay there; a
  plain click still opens the panel, which now opens **upward**. Resize Codex taller and shorter: the
  pill stays the same distance above the bottom edge.
  Try Codex **maximized**, and on a second monitor with different display scaling if you have one.
- Right-click (or click) the notification-area icon → **Reset position**: within a second or two the pill
  is back in the middle of the right edge.
- **Minimize** Codex, then restore it: the pill disappears and comes back in its place; it must never
  jump to a corner of the screen. If you can open a **second Codex window**, put both side by side and
  switch between them: the pill should stay on the one you used last.
- Click the chat name at the top of the panel (there's a small ▾ after it): a list of your chats opens,
  fully visible, each with its folder and when it was last edited. Chats with a schedule show a small
  stopwatch and a number. Press Esc to close it without choosing.
- Collapse the panel with **−** at its top right (or Esc): it shrinks back into the pill and Codex is the
  active window again. The notification-area menu no longer has an "Open auto-resume" item.

**H. Schedule from the app.** In the panel, on your disposable chat:
- Prompt: `Reply with exactly: win-gui-ok`; open the timing chip (it says **After reset …**), choose
  **At time…** and set about 2 minutes ahead (the **+15m**/**+1h** buttons and HH:MM boxes); click
  **Queue** (or Ctrl+Enter). A small "Scheduled ✓" should appear without anything else moving, and the
  pill should show a countdown.
- With no `auto-resume.exe run` running, after about 2–3 minutes `.\auto-resume.exe list` should show
  `queued`, and the chat should get **exactly one** new turn.

**I. Edit, delete, and another chat.**
- Schedule another prompt on the disposable chat, 10 minutes ahead. Close and reopen the panel: it
  should open that schedule for editing. Change the prompt: the button becomes **Update** with a dot;
  click it, and `list` should show the new text.
- Click **+ New** at the bottom (next to **Delete**): the form clears for the same chat. Queue a second
  prompt 10 minutes ahead. Now click **Delete**, then **Confirm?**: the panel should switch to the
  **other** remaining schedule (not an empty form); delete that one too, and only then does the form
  go empty. `list` should show both as `canceled`.
- Schedule one more 10-minute prompt on the disposable chat. Then switch Codex to a **different** chat
  and open the panel. The form should be **empty and set to that other chat**; it must not show the
  disposable chat's schedule. **Don't queue anything there**; close the panel, then delete the
  disposable chat's schedule from the list under **N scheduled** at the bottom right (Delete → Confirm?).

**I2. Tray settings.** From the notification-area icon:
- **Appearance → Dark**, then **Light**: the pill and panel switch at once.
- Tick **Open at login**, then in PowerShell:
  `Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run | Select-Object auto-resume`
  should show the path to `auto-resume-desktop.exe`. Untick it and run the command again: the value
  should be gone. (Optionally leave it ticked, sign out and back in: the app should start.)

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
- Write `win-draft-check` again, then **Quit auto-resume** from the notification-area icon and start
  it again: the panel shows the ready-made prompt (unsent prompts are kept only while the app runs).

**J. Quitting stops the scheduler.**
- Schedule a prompt on the disposable chat 3 minutes ahead (`Reply with exactly: win-quit-ok`), then
  choose **Quit auto-resume** from the notification-area icon.
- Wait until the time has passed: `list` should still show it `pending`, and nothing should arrive.
- Relaunch the app: within about a minute it should be `queued`, with exactly one turn.

**K. About and updates.**
- Notification-area icon → **About auto-resume**: a dialog with the app's icon, "auto-resume
  <version>" as its heading, and **Website**, which opens the project page in your browser.
- **Check for updates…**: with the newest release installed it says you have the latest version.
  With Wi-Fi off, it says it couldn't reach GitHub.
- (Only with a release newer than the installed copy.) The installed copy offers **Install**,
  **What's new** and **Later**. **What's new** opens that release's page in your browser. **Install**: after
  it, auto-resume closes, upgrades in the same folder and starts again; About shows the new version.
  The portable copy offers **Download page** instead.

**L. Removing it (do this last).** Tick **Open at login** first.
- Portable: choose **Quit auto-resume**, then double-click `clear_reg.cmd` in the folder. It should
  say it removed "Open at login", and the `Run` value from I should be gone (same PowerShell command).
  Run it again: it should say there's nothing to remove.
- Installer: uninstall from Settings > Apps. It asks whether to delete your schedules and settings:
  answer **No**. auto-resume disappears from Settings > Apps and the Start menu, the `Run` value is
  gone, `%LOCALAPPDATA%\io.github.rigel-prometheus.auto-resume` is gone, and
  `%LOCALAPPDATA%\auto-resume` is still there.

## 7. Redacted summary to send back

```
Windows version:
Codex app version (Settings/About):
codex version (from doctor):
codex queue support (from doctor):
codex.exe found directly / needed AUTO_RESUME_CODEX / failed:
App process name in Task Manager:
doctor "app running" with app open / window closed / app exited:
Closing the window: app exits / keeps running in tray
account type / limits line OK:
m1b-detect: chat count, source values, expected name present (yes/no):
Window title observed (should be the static app name):
Typed-title matcher (--title): tier, confidence, resolved to the right chat (yes/no):
detect --explain (4b): per case 1–5: route / header source / tier / right chat (yes/no) / ms; needed a second run (yes/no):
Test A (app open): queued? one turn? delay:
Test B (closed then opened): queued? ran after launch? once? delay after launch:
Test C (multi-line): lines intact (yes/no):
Test D (keep-awake): listed in powercfg /requests while waiting (yes/no), gone after (yes/no), slept anyway (yes/no/not tried):
config list/get/set: value before/after:
log: shows queued insertions with queue ids (yes/no):
Test E (cancel): state canceled, no queue call (yes/no):
Desktop app F (start-up): tray icon shown (yes/no), pill only while Codex in front (yes/no), second copy exits (yes/no):
Desktop app G (pill/panel): border or square outline around pill/panel (none / where), pill covers something of Codex's (no / what), panel fully on screen (yes/no), chat shown after about … s, right chat (yes/no / amber line), drag smooth and kept (yes/no), edge marks on Codex's own edges (yes/no), stays by the input box on resize (yes/no), panel opens upward near the bottom (yes/no), Reset position works (yes/no), minimize/restore OK (yes/no), two Codex windows OK (yes/no/not tried), chat list fully visible with last-edit times (yes/no), maximized OK (yes/no), multi-monitor/scaling (OK / problem / not tried), focus back to Codex on close (yes/no):
Desktop app H (schedule): queued without auto-resume run (yes/no), exactly one turn (yes/no), delay:
Desktop app I (edit/delete/other chat): update saved (yes/no), + New then delete moved to the other schedule (yes/no), both canceled (yes/no), other chat opened empty for that chat (yes/no):
Desktop app I2 (tray): appearance switches (yes/no), Open at login adds/removes the Run value (yes/no), starts after sign-in (yes/no/not tried):
Desktop app I3 (attachments): panel stayed in front over Explorer (yes/no), two dropped files added and × on hover (yes/no), Browse and Ctrl+V added (yes/no), Done kept the items (yes/no), file opened Explorer / image previewed (yes/no), one turn answering both (yes/no):
Desktop app I4 (skills): list opened on $ and narrowed (yes/no), pill steps/deletes/undoes as one piece (yes/no), cube button and Esc (yes/no), CJK input before a pill OK (yes/no), pill even and never split in Segoe UI / Dark (yes/no), copy-paste kept pills, Notepad got $name, Codex chip pasted as pill (yes/no), new skill appeared after reopening (yes/no), Codex showed the skill chip and the reply named it (yes/no):
Desktop app I5 (unsent prompts): draft came back after reopening (yes/no), empty box not kept (yes/no), gone after quitting the app (yes/no):
Desktop app J (quit): stayed pending while quit (yes/no), fired once after relaunch (yes/no), delay:
Desktop app K (about/updates): About shows the app icon (yes/no), Website opens the page (yes/no), check says latest (yes/no), offline message (yes/no), Install upgraded and restarted (yes/no/not tried):
Console windows seen at any point (none / when):
Anything odd (errors, console windows, duplicates; last lines of desktop.log if relevant):
```
