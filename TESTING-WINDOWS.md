# Testing auto-resume on Windows

Thanks for helping. This takes about 45 minutes. Use a **disposable Codex chat**: the test sends it a
few short messages.

**Set one up first:** in the Codex app, start a new chat in a throwaway project folder with nothing
important in it, and give it a distinctive name (e.g. `auto-resume test`). Never use a chat you care
about; queued prompts run with that chat's own settings and permissions.

**Please share only the redacted summary at the end.** Leave out usernames, file paths, chat names,
chat or thread IDs, and message text.

## 1. Get the binaries

- **Download:** open the repository's **Actions** tab and pick the latest green run. Download the
  `auto-resume-Windows` artifact and unzip it into a folder. You need a GitHub login, and while the
  repository is private, the maintainer must add you as a collaborator first.
- **SmartScreen warning:** the binaries are unsigned, so Windows may say "Windows protected your PC".
  Choose **More info → Run anyway**, or unblock the files in their Properties.
  The artifact contains `auto-resume.exe` (the command-line tool), `m1b-detect.exe` (a session
  recognition test tool) and `auto-resume-desktop.exe` (the desktop app, step 6).
- **Or build from source:** `cargo build --release` with Rust installed, plus
  `cargo build --release --manifest-path desktop\Cargo.toml` for the desktop app.

Run the commands below in PowerShell from that folder: `.\auto-resume.exe …`.

## 2. Point it at a real `codex.exe`

```powershell
where.exe codex
```

- **If it lists a `codex.exe`:** you're set.
- **If it lists only `codex.cmd` or `codex.ps1`** (an npm install): auto-resume refuses those, because a
  shell shim can't pass a multi-line message safely. Look for the real executable inside the npm
  package:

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
- **Live window title (new, untested):** with the Codex window open (it doesn't need focus), run it
  without `--title`:

  ```powershell
  .\m1b-detect.exe
  ```

  Under `== title probe ==`, it reads the Codex app's frontmost window title. If it says
  `no visible window of ChatGPT.exe`, find the app's process name in Task Manager (Details tab) and
  set it the same way, so every window sees it, then reopen PowerShell and retry:

  ```powershell
  [Environment]::SetEnvironmentVariable('AUTO_RESUME_APP_PROCESS', 'TheName.exe', 'User')
  ```

  Then switch to another chat in Codex and run it again: does the title follow the chat?
- **Typed title (fallback):** compare with the title shown in the taskbar or Alt-Tab, passed exactly:

  ```powershell
  .\m1b-detect.exe --title 'the title exactly as shown'
  ```

- **Report**, for both: the `tier`, the `confidence`, whether it resolved to your chat, and the title's
  **shape** with the chat name replaced, e.g. `<chat> — Codex`.

### 4b. Chat detection (new, untested)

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

**F. Start-up and the pill.**
- A coloured auto-resume icon appears in the notification area (it may be under the `^` overflow).
- Bring Codex to the front: the pill appears on the Codex window. Switch to another app: it disappears.
  Back to Codex: it reappears.
- Run `.\auto-resume-desktop.exe` again from another window: the second copy should exit at once.

**G. The pill and the panel.** With Codex in front, open your disposable chat.
- The pill sits in the middle of Codex's title bar, with soft rounded edges (no square box or cut-off
  shadow around it). Does it cover anything of Codex's?
- Click the pill: the panel grows out of it with the cursor in the prompt box. Is it **entirely on
  screen**, with nothing cut off at the bottom while it's still looking for the chat?
- The top line shows your disposable chat's name quickly (about how long?). If it shows an amber line
  (**Confirm** or **Choose ▾**) instead, note which.
- Drag the pill (press and move) to a few places on the Codex window: bottom left, right edge, near the
  bottom. It should follow the mouse smoothly and stay there; a plain click still opens the panel. Near
  the bottom the panel opens **upward**. Move and resize Codex: the pill keeps its place on the window.
  Try Codex **maximized**, and on a second monitor with different display scaling if you have one.
- Right-click (or click) the notification-area icon → **Reset position**: within a second or two the pill
  is back in the title bar.
- Close the panel with **×** (or Esc): it shrinks back into the pill and Codex is the active window again.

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
- Click **Delete**, then **Confirm delete?**; `list` should show `canceled`.
- Schedule one more 10-minute prompt on the disposable chat. Then switch Codex to a **different** chat
  and open the panel. The form should be **empty and set to that other chat**; it must not show the
  disposable chat's schedule. **Don't queue anything there**; close the panel, then delete the
  disposable chat's schedule from the list under **N scheduled** at the bottom right (Delete → Confirm?).

**J. Quitting stops the scheduler.**
- Schedule a prompt on the disposable chat 3 minutes ahead (`Reply with exactly: win-quit-ok`), then
  choose **Quit auto-resume** from the notification-area icon.
- Wait until the time has passed: `list` should still show it `pending`, and nothing should arrive.
- Relaunch the app: within about a minute it should be `queued`, with exactly one turn.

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
Live title probe: worked / "no visible window" / error; needed AUTO_RESUME_APP_PROCESS (yes/no):
Live title follows chat switches (yes/no):
Window title shape (name replaced by <chat>):
Match (live and --title): tier, confidence, resolved to the right chat (yes/no):
detect --explain (4b): per case 1–5: route / header source / tier / right chat (yes/no) / ms; needed a second run (yes/no):
Test A (app open): queued? one turn? delay:
Test B (closed then opened): queued? ran after launch? once? delay after launch:
Test C (multi-line): lines intact (yes/no):
Test D (keep-awake): listed in powercfg /requests while waiting (yes/no), gone after (yes/no), slept anyway (yes/no/not tried):
config list/get/set: value before/after:
log: shows queued insertions with queue ids (yes/no):
Test E (cancel): state canceled, no queue call (yes/no):
Desktop app F (start-up): tray icon shown (yes/no), pill only while Codex in front (yes/no), second copy exits (yes/no):
Desktop app G (pill/panel): pill covers something of Codex's (no / what), panel fully on screen (yes/no), chat shown after about … s, right chat (yes/no / amber line), drag smooth and kept (yes/no), panel opens upward near the bottom (yes/no), Reset position works (yes/no), maximized OK (yes/no), multi-monitor/scaling (OK / problem / not tried), focus back to Codex on close (yes/no):
Desktop app H (schedule): queued without auto-resume run (yes/no), exactly one turn (yes/no), delay:
Desktop app I (edit/delete/other chat): update saved (yes/no), delete canceled (yes/no), other chat opened empty for that chat (yes/no):
Desktop app J (quit): stayed pending while quit (yes/no), fired once after relaunch (yes/no), delay:
Console windows seen at any point (none / when):
Anything odd (errors, console windows, duplicates):
```
