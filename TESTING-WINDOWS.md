# Testing auto-resume on Windows

Thanks for helping. This takes about 25 minutes. Use a **disposable Codex chat**: the test sends it a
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
- **Or build from source:** `cargo build --release` with Rust installed.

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
- `account type:` (expected `chatgpt`), and whether the `limits:` line appears without an error.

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

## 6. Redacted summary to send back

```
Windows version:
Codex app version (Settings/About):
codex version (from doctor):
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
Test A (app open): queued? one turn? delay:
Test B (closed then opened): queued? ran after launch? once? delay after launch:
Test C (multi-line): lines intact (yes/no):
Test D (keep-awake): listed in powercfg /requests while waiting (yes/no), gone after (yes/no), slept anyway (yes/no/not tried):
config list/get/set: value before/after:
log: shows queued insertions with queue ids (yes/no):
Test E (cancel): state canceled, no queue call (yes/no):
Anything odd (errors, console windows, duplicates):
```
