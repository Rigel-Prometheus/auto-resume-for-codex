auto-resume {VERSION} for Windows
================================

Leave a prompt for one of your Codex chats, or for a brand-new Codex session,
and have it sent for you later: right after your usage limit resets, or at a
time you pick.

Scope: Codex chats (sessions) only. ChatGPT workspace and document-style
sessions are not supported.

Independent project. Not affiliated with, endorsed by, or sponsored by OpenAI.
Codex and ChatGPT are trademarks of OpenAI.

IMPORTANT: this program was built almost entirely by AI coding agents
(DeepSeek, Anthropic's Claude and Google's Gemini), directed and tested by its
author. If you'd rather not use software made this way, please don't use it.


WHAT'S IN THIS FOLDER
---------------------

  auto-resume-desktop.exe   The app: a small button (the "pill") on the Codex
                            window, and an icon in the notification area.
  auto-resume.exe           The same features from the command line.
  m1b-detect.exe            A small test tool that lists your chats and IDs.
  clear_reg.cmd             Removes "Open at login" (before deleting a
                            portable folder).
  README.txt                This file.
  LICENSE.txt               The license (MIT).

From the portable zip, nothing is installed: keep the folder wherever you like. The
installer (auto-resume-...-setup.exe) puts the same files in
%LOCALAPPDATA%\Programs\auto-resume for your user only (no admin rights) and
adds a Start menu entry.


BEFORE YOU START
----------------

  - The Codex app (OpenAI's desktop app), signed in with your ChatGPT account.
  - The Codex CLI, recent enough to have the "codex queue" command. With an
    npm install, auto-resume uses the codex.exe inside the package, not the
    "codex.cmd" shim. If codex.exe is in an unusual place, set the user
    environment variable AUTO_RESUME_CODEX to its full path.
  - Windows 10 or 11 with WebView2 (normally already installed).

The files are not code-signed, so Windows may show "Windows protected your
PC". Choose "More info", then "Run anyway".


HOW TO USE IT
-------------

  1. Start auto-resume-desktop.exe, then open Codex.
  2. Open the chat you want to continue. A small pill appears on the Codex
     window.
  3. Click the pill. The panel opens with that chat chosen. If it's the wrong
     chat, click its name to pick another.
  4. Write the prompt. Make it something Codex can do without asking you
     anything.
  5. Choose when: "After reset" (the default), "At time...", or "Now".
  6. Click "Queue" (or press Ctrl+Enter).

The pill then counts down to the next scheduled prompt. Open the panel on the
same chat to edit the schedule, add another one ("+ New") or delete it.

To attach files or images, click the paperclip in the prompt box: drag files
onto the box that opens (it stays in front), use "Browse...", or paste a
screenshot with Ctrl+V. Codex reads a file when the prompt runs; an image is
sent with the prompt.

To add a Codex skill, type $ in the prompt (or click the cube next to the
paperclip) and pick one: it shows as a pill.

To start a brand-new Codex session instead, pick "+ New session" in the chat
list and choose one of your Codex projects ("Session settings" sets the model,
reasoning, mode, sandbox and title). Its first turn runs inside auto-resume in
the background and never asks for approval: anything the sandbox doesn't allow
fails. Keep auto-resume running until it's done; Codex usually lists the
session when its window next becomes active, and auto-resume helps with that
if Codex is already in front ("Auto refresh"). The folder must already be a
project in Codex, or leave it at "No project":
the session then gets its own folder under Documents\Codex\<date>\, as in Codex
(the base folder can be changed in the settings).

Codex chats inside WSL work too (experimental): install the Codex CLI in the
distro and sign in there. A new session that ran in WSL shows in Codex only
after Codex restarts; the panel then offers "Restart Codex". If you don't use
Codex in WSL, turn off "WSL chats" in the settings.

A prompt you close the panel on without queueing comes back the next time
you open the panel on that chat. It's kept only while the app runs.

You can drag the pill anywhere on the Codex window; it keeps its place as
Codex moves. Clicking the notification-area icon opens a small panel:
what is scheduled, Appearance (System / Light / Dark), Language (English,
Spanish, Portuguese, Japanese, Korean, Simplified Chinese), Open at login,
Default prompt, Reset position, About, Quit, and a check-for-updates button by
the version. "More settings..." there opens a window with every setting:
General, Sending, New sessions, WSL (where WSL is installed) and About.


PLEASE KEEP IN MIND
-------------------

  - Keep auto-resume running. Prompts are only sent while it runs. Quitting
    pauses sending; your schedules are kept.
  - Keep Codex open. It only runs a queued prompt in a chat it has loaded, so
    auto-resume asks it to load the chat when it sends the prompt. If Codex
    is closed at that time, the prompt stays queued until you open that chat.
  - If a prompt doesn't start, auto-resume asks Codex once more after 5
    minutes, then shows a yellow note next to the pill (the wait and the
    number of retries are in the settings).
  - Stopping a reply in Codex pauses that chat's queue: prompts wait until
    you click Resume in the chat or send it a message.
    (The limit was measured by the codex-auto-resume-windows project.)
  - The prompt runs in that chat with that chat's own settings and
    permissions. auto-resume can't answer Codex's questions or approvals.
  - Try it on a throwaway chat first, with a harmless prompt such as
    "Reply with exactly: test-ok".
  - It can't wake a sleeping computer.


COMMAND LINE (OPTIONAL)
-----------------------

  auto-resume.exe schedule --thread <chat-id> --message "Continue." --after-reset
  auto-resume.exe schedule --thread <chat-id> --message "Review this." --file spec.md --image shot.png
  auto-resume.exe schedule --new-session --cwd <Codex project folder> --message "..." --after-reset
  auto-resume.exe schedule --new-session --no-project --message "..." --after-reset
  auto-resume.exe list
  auto-resume.exe cancel <id-prefix>
  auto-resume.exe doctor
  auto-resume.exe uninstall [--all]

Get a chat's ID with:  m1b-detect.exe --expect-name "<chat name>"


PRIVACY
-------

Everything stays on your computer, in %LOCALAPPDATA%\auto-resume. There is no
telemetry and no network access of its own; only the Codex CLI talks to OpenAI.
The one exception is "Check for updates", and only when you choose it: one
request to GitHub for this project's latest release. Nothing checks on its
own. The panel then shows what's new in it. Installed copies offer "Install",
which downloads that release's setup program from
GitHub, checks its checksum and runs it. The portable copy offers the release
page.


UNINSTALL
---------

  Installed with the setup program: Settings > Apps > Installed apps >
  auto-resume > Uninstall. This also removes "Open at login" and the app's
  browser cache, and asks whether to delete your schedules and settings too.

  From the portable zip:
  1. Quit auto-resume (notification-area icon > Quit).
  2. Double-click clear_reg.cmd in this folder: it removes "Open at login".
  3. Delete this folder.
  To remove everything, also delete %LOCALAPPDATA%\auto-resume (schedules and
  settings) and %LOCALAPPDATA%\io.github.rigel-prometheus.auto-resume (the
  browser cache).


MORE
----

Full documentation, source code and issues:
https://github.com/Rigel-Prometheus/auto-resume-for-codex

License: MIT (see LICENSE.txt).
