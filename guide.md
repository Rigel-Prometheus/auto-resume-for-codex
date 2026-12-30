---
layout: default
title: "auto-resume guide: install, use and troubleshoot"
description: "The full guide to auto-resume for Codex: what you need, installing and removing it, using the panel, WSL, privacy, limitations and troubleshooting."
guide: true
lang: en-US
image: { path: /assets/preview.png, width: 1200, height: 630, alt: "A white dragon beside a house at night, watching the open laptop in the window. Go to sleep. Codex carries on after the reset." }
---

# auto-resume guide

[Home](./) · **English (US)** · [简体中文](guide.zh-CN.html)

**🌐 The app itself is in 11 languages:** English · Deutsch · Español · Français · Italiano ·
Português (Brasil) · 日本語 · 한국어 · 简体中文 · 繁體中文（台灣） · 繁體中文（香港）

**[Source code on GitHub](https://github.com/Rigel-Prometheus/auto-resume-for-codex)** · [Downloads](https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/latest) · [Issues](https://github.com/Rigel-Prometheus/auto-resume-for-codex/issues)

<p align="center">
  <img src="assets/A%20Ride%20On%20The%20Gentle%20Luminous%20Dragon.webp" alt="A Ride On The Gentle Luminous Dragon" width="480"><br>
  <sub><i>A Ride On The "Gentle" Luminous Dragon</i>, drawn by GPT Image</sub>
</p>

Leave a prompt for one of your Codex chats, or for a brand-new Codex session, and have it sent for
you later: right after your usage limit resets, or at a time you pick. In Chinese it's called
**自动续跑**.

**Install it with your AI agent.** Paste this into Codex, or another agent that can run commands on
your computer:

<pre><code style="white-space: pre-wrap; user-select: all">Install auto-resume for me from https://github.com/Rigel-Prometheus/auto-resume-for-codex: follow "Installing it for a user" in its README, download only from that repository's latest release, check the file against the SHA-256 GitHub lists, and leave security warnings and permissions to me.</code></pre>

It isn't code-signed yet, and it was [built almost entirely by AI agents](#️-how-this-was-made-read-before-using).
Prefer to do it yourself? See [Getting it](#getting-it).

**Scope:** it works only with Codex chats (sessions). ChatGPT workspace and document-style sessions
aren't supported.

**Translations:** Deutsch, Español, Français, Italiano, Português (Brasil) and 한국어 still need
proofreading. If you speak one of these, corrections are welcome: the text is in
[desktop/ui/locales](desktop/ui/locales).

> Independent project. Not affiliated with, endorsed by, or sponsored by OpenAI. Codex and ChatGPT are
> trademarks of OpenAI.

## Why I built this

I kept running into Codex's usage limit in the middle of long tasks, often late at night. The only way
to continue was to stay up until the limit reset, just to type "continue". Codex used to let you
schedule a task for a single chat, but a recent update (26.1117.31558) removed that option.
So I built a small tool that waits for the reset and hands the next prompt to Codex for me.

## ⚠️ How this was made: read before using

**This project was built almost entirely by AI coding agents** ("vibe coding"). The code was written,
reviewed, tested and debugged by DeepSeek, Anthropic's Claude and Google's Gemini. I directed the
work, set the rules and tested it; I did not write the code by hand.

If you'd rather not use software made this way, please don't use this tool.

## What it does

**It lives on your Codex window.** A small **pill** sits on Codex itself, so you schedule from the
chat you're already in: no separate app to switch to, no chat IDs to look up, no panel to dig out.

<p align="center">
  <img src="assets/demo.gif" alt="Clicking the pill on the Codex window, writing a prompt with an image, a skill and an MCP server, queuing it for after the usage reset, the pill counting down, and deleting the schedule again" width="600">
</p>

- Click the pill: the chat you're looking at is already chosen. Keep the ready-made prompt
  ("Continue the task from where you left off.", or your own as **Default prompt** in the
  settings window) or write your own, pick when to send it, and click **Queue**. The pill then counts down
  to the next scheduled prompt.
- Already typed your next prompt in Codex, or pressed Tab to accept the one it suggests? The panel
  opens with that text instead of the ready-made prompt.
- **After reset** (the default) sends the prompt once your usage window has reset, and shows you the
  actual reset time. You can also pick a time, or send now.
- It recognises which chat is open in Codex, so you rarely have to choose one. When it isn't sure, it
  asks.
- At the chosen time it hands the prompt to Codex with Codex's own `codex queue` command. **Codex
  runs the turn**, in that chat, with that chat's own settings and permissions.
- You can attach files and images to the prompt, as in Codex's own message box.
- You can add the chat's Codex skills to the prompt, shown as pills as in Codex.
- You can point Codex to an MCP server, or to one of its tools or resources.
- It can also **start a new Codex session** at the chosen time, in one of your Codex projects or with
  no project, with the model, reasoning, mode (Default, Plan or Goal) and sandbox you pick.
- Everything stays on your computer. There's no account, server or telemetry.

**Status:** works on macOS and Windows 11, both tested on real machines; on Linux the
command-line tool works, [experimentally](https://github.com/Rigel-Prometheus/auto-resume-for-codex#linux-experimental). Waking a
sleeping computer at the scheduled time isn't supported yet (see [Limitations](#limitations)).

## What you need

- The **Codex desktop app**, signed in with your ChatGPT account (an API-key login is refused).
- The **Codex CLI**, recent enough to have `codex queue`.
  - **macOS:** nothing to do. auto-resume uses the `codex` you installed, or the copy inside
    the Codex app if there is no other.
  - **Windows:** install it yourself: Windows doesn't let other programs start the copy inside the
    Codex app. If it's missing, the panel shows the command to run. With an npm install, the app uses
    the `codex.exe` inside the package rather than the `codex.cmd` shim, which can't pass a multi-line
    prompt safely.
  - If it's somewhere unusual, choose it in the panel (Windows) or set
    `AUTO_RESUME_CODEX` to its full path.

### WSL (Windows, experimental)

If you use the Codex app's WSL connection, those chats live inside the WSL distro, apart from the
Windows ones. auto-resume lists both and sends each prompt through the Codex that has the chat. For a
new session, the panel has a Windows/WSL switch beside the project (while the distro is running). Codex
doesn't report the projects it opens in WSL, so there the panel offers the folders of your WSL chats.

- **Install the Codex CLI inside the distro** and sign in there (`codex login`) with the same ChatGPT
  account. Check with `type -a codex` in the distro: a path under `/mnt/c/` is the Windows Codex,
  which auto-resume skips.
- **Only running distros are looked at**, so opening the panel never starts one. The Codex app keeps
  its distro running while it is connected. A distro you pick yourself is started when needed.
- **A new session in WSL shows in Codex only after Codex restarts.** When one finishes, the panel
  offers **Restart Codex** (turn that off with **Offer restart** in the settings).
- **Don't use Codex in WSL?** Turn off **WSL chats** in the settings (shown when a distro is
  installed), and auto-resume stops looking there. While it is on, a WSL that is slow to answer can
  hold up finding the open chat by up to about 5 seconds.
- To use only one distro, run `auto-resume config set wsl-distro Ubuntu` (`auto` for all, `native` for none).
- On the command line, `schedule` finds the Codex that has the chat or project; `--backend` chooses one.

## Getting it

Download it from the [Releases page](https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases). The builds aren't code-signed yet, so your system will
warn you the first time (see the [code signing policy](https://github.com/Rigel-Prometheus/auto-resume-for-codex#code-signing-policy)).

- **Windows:** either the installer (`…-windows-x64-setup.exe`: installs for your user only, no
  admin rights, with a Start menu entry and an uninstaller) or the portable zip (`…-windows-x64-portable.zip`: unzip
  anywhere and run `auto-resume-desktop.exe`). Both include a `README.txt`. When SmartScreen warns,
  choose **More info → Run anyway**.
- **macOS (Apple Silicon):** open the `.dmg` and drag **Auto Resume** to **Applications**. The first
  time you open it, macOS blocks it; go to **System Settings → Privacy & Security** and click
  **Open Anyway**. On an Intel Mac, [build it from source](https://github.com/Rigel-Prometheus/auto-resume-for-codex#building-from-source). Then click its menu-bar icon
  and **Grant Accessibility…**, or add the app under
  **System Settings → Privacy & Security → Accessibility** (called **Device Control & Data Access**
  on macOS 27.0 to 27.2). On macOS 27.3 or later the list is **System & App Protection Override**: click
  **+**, choose **Auto Resume**, and allow it for the Codex app (shown as ChatGPT) only; it doesn't need your whole Mac.
  It uses that permission to see which chat is open. It only reads the Codex window, and never clicks,
  types or changes anything in it, but macOS has no read-only version of this permission.

**Removing it:**

- **Windows, installed copy:** uninstall from **Settings → Apps**. This also removes Open at login and
  the app's browser cache, and asks whether to delete your schedules and settings too.
- **Windows, portable copy:** quit it, run `clear_reg.cmd` in its folder (removes Open at login), then
  delete the folder. To remove everything, also delete `%LOCALAPPDATA%\auto-resume` (schedules and
  settings) and `%LOCALAPPDATA%\io.github.rigel-prometheus.auto-resume` (browser cache).
- **macOS:** choose **Quit** in the menu-bar icon's panel and move the app to the Trash; macOS 13 and later remove its
  login item with it (on macOS 12, untick **Open at login** first). Like most Mac apps, it leaves its
  folders in your Library; to remove everything, also delete
  `~/Library/Application Support/auto-resume` (schedules and settings),
  `~/Library/WebKit/io.github.rigel-prometheus.auto-resume` and
  `~/Library/Caches/io.github.rigel-prometheus.auto-resume` (browser data).

## Using it

1. **Open the chat** you want to continue in Codex.
2. **Click the pill.** The panel opens with that chat already chosen. If it's the wrong chat, click
   its name (▾) to pick another; the list shows each chat's folder and when it was last edited.
3. **Write the prompt.** Make it something Codex can do without asking you anything (see below).
4. **Choose when:** *After reset* (default), *At time…*, or *Now*.
5. Click **Queue** (or ⌘↵ / Ctrl+↵).

A few more things:

- **Editing:** open the panel on a chat that already has a schedule and it opens for editing.
  **+ New** adds another one for the same chat; **Delete** removes the open one. **N scheduled** at
  the bottom lists all of them.
- **Unsent prompts:** a prompt you closed the panel on without queueing (or a schedule you edited
  without updating) comes back when you open the panel on that chat again. It's kept only in the
  app's memory, never on disk, so quitting the app clears it.
- **Attachments:** the paperclip in the prompt box opens a drop box that stays in front while you drag
  files over from Finder or Explorer (or use **Browse…**); you can also paste a screenshot. Click a
  file to show it in Finder or Explorer, or an image to preview it. A file is read by Codex when the
  prompt runs; an image is sent with the prompt.
- **Skills:** type `$` in the prompt, or click the cube next to the paperclip, and pick one of the
  chat's skills: it shows as a pill. Where two skills have the same name, the list shows the folder
  each comes from; a pill whose name two skills share turns amber until you pick which one (click
  it). The prompt keeps skills as text Codex understands: `$name`, or `[$name](path)` for a shared
  name. The list is read again each time the panel opens, so a newly installed skill appears without
  restarting, and pills copied between this panel and Codex's message box paste back as pills.
- **MCP servers:** type `/mcp` in the prompt, or click the plug next to the cube, and pick a server, or
  one of its tools or resources. It's added to the end of the prompt as a hint; Codex decides whether
  to use it.
- **New sessions:** pick **+ New session** in the chat list (it's chosen for you when Codex shows
  its own New session screen). Choose one of your Codex projects, or **No project**: as in Codex, the
  session then gets its own folder, `~/Documents/Codex/<date>/<name>` (change the base folder under
  **New sessions** in the settings, for example to match Codex's own setting). **Session settings** sets the model,
  reasoning, mode, sandbox and an optional title (`{date}` becomes the date). At the chosen time
  auto-resume starts the session and runs its first turn in the background. That turn never asks for
  approval: anything the sandbox doesn't allow fails instead. While it runs, the pill's dot pulses
  blue. Afterwards a small "new session finished" note sits by the pill; open it to see how it went.
  Codex usually lists the session when its window next becomes active; if Codex is already
  in front, auto-resume briefly takes focus and gives it back once you pause, so the session shows
  without you doing anything (**Auto refresh** in the settings). Now and then Codex lists it a
  little later instead, by itself. (A session in [WSL](#wsl-windows-experimental) needs a Codex
  restart.) Then continue in Codex as usual.
- **Text from Codex's message box:** when you open the panel on a chat with no scheduled prompt or
  unsent draft, it starts with what is typed there. To put that text in at any other time, click the
  box with an arrow under the prompt; ⌘Z / Ctrl+Z brings back what it replaced. Codex's gray
  suggestion can't be read until you press Tab in Codex. The text also stays in Codex's box, so clear
  it there once it's scheduled. Only the text comes along, not attachments. To always start with the
  default prompt, turn off **Start with Codex's text** in the settings window.
- **Moving the pill:** drag it anywhere on the Codex window. Marks on the window's edges show the
  corners and edges it can attach to; the longer blue one is where it attaches. It keeps that place
  as Codex moves or resizes. Keep it near the input box, for example. **Reset position** in the icon's
  panel puts it back.
- **The app's icon** (menu bar on macOS, notification area on Windows) opens a small panel: what is
  scheduled, **Appearance**, **Language** (11 to choose from) and **Open at login**. Its foot has **Reset position**, **About** and **Quit**; the
  ↻ by the version checks for updates. Codex's own theme can't be read, so set Appearance to match it
  if needed.
- **The settings window** (**More settings…** in that panel) has every setting: **General** (the ones
  above, **Start with Codex's text** and **Default prompt**), **Sending** (the wait and retries for a
  prompt that doesn't start), **New sessions** (**Auto refresh**, **If interrupted** and the folder for
  sessions with no project),
  [**WSL**](#wsl-windows-experimental) where WSL is installed, and **About** (version, license and
  updates). Changes apply at once.

**Please keep in mind:**

- **Keep the app running.** Prompts are only sent while it's running. Quitting it pauses sending; your
  schedules are kept and go out once it runs again.
- **Keep Codex open.** Codex only runs a queued prompt in a chat it currently has loaded, and it
  unloads chats you haven't used for a while. On macOS and Windows auto-resume therefore asks Codex to load the
  chat when it sends the prompt, in the background. If Codex is closed at that time (or on Linux, if
  the chat isn't loaded), the prompt stays in Codex's queue until you open **that chat**; opening
  Codex alone isn't enough. The link used for this (`codex://threads/wake/…`) isn't documented by
  OpenAI: if a Codex update drops it, prompts for unloaded chats wait like that too. The loading limit
  was measured and documented by [codex-auto-resume-windows](https://github.com/songyb111-gachon/codex-auto-resume-windows); see its
  "Please read this limitation first".
- **If a prompt can't be sent**, a note next to the pill says so and what to do. While Codex can't be
  reached (you're offline, for example), auto-resume keeps trying.
- **If a prompt doesn't start**, auto-resume asks Codex once more after 5 minutes. If it still hasn't
  started, a yellow note next to the pill says so: open that chat in Codex. You can change the wait and
  the number of retries in the settings. A prompt is never sent twice. The note can also appear
  when the chat is still busy with one long command; the prompt then runs after it.
- **Stopping a reply pauses that chat's queue.** After you stop Codex mid-reply, prompts sent to that
  chat are accepted but don't run until you click **Resume** in the chat or send it a message.
- **New sessions run inside auto-resume until their first turn is done.** Quitting or updating
  auto-resume then stops that turn (the app asks first). When it starts again it picks the session
  back up and sends one follow-up turn: by default (**If interrupted: Report**) an empty one, as
  Codex itself does after a restart, so the model reports where it stopped. With **Continue**, the
  follow-up is "Continue where you left off." and the model carries on with the task, which may run
  the interrupted step again.
- **Write prompts that need no answers or approvals.** auto-resume can't see or answer Codex's
  questions or permission prompts; Codex's own window handles those.
- **Try it on a throwaway chat first**, with a harmless prompt like `Reply with exactly: test-ok`.
  Queued prompts really run, with that chat's permissions.

## How it stays safe

- It uses **public Codex interfaces**. It does not read existing conversation content or Codex's
  internal files, settings or credentials, and it does not modify existing turns, settings,
  approvals or message contents.
- **For an existing chat** it adds only the scheduled user message to Codex's queue; Codex owns
  delivery and the resulting new turn. Images use Codex's experimental queue API; that call is still
  only a queue insertion. It never calls `turn/start` for an existing chat.
- **For a new session** it starts its own `codex app-server` and uses Codex's app-server API: it
  creates the session (`thread/start`) in the Codex project you chose (or, with no project, in the new
  folder it makes for it), with the settings you chose,
  and starts its first turn (`turn/start`) with approvals set to never, so nothing is ever approved
  for you. If auto-resume stopped during that first turn, it reopens only that session
  (`thread/resume`) and sends one follow-up turn; a session that already has more turns is left
  alone. The project list and the Plan and Goal modes are experimental in Codex, so a Codex update
  could change them.
- **Restart Codex** runs only when you click it, and never while a scheduled prompt or session is
  running: it asks Codex to quit the normal way (on Windows through the Restart Manager, as
  installers do), never forcing it, and opens it again once it has quit.
- To see which chat is open, it reads what Codex shows on screen through the operating system's
  accessibility interface (the one screen readers use). It only compares that with your chat names
  and keeps nothing but the chosen chat's ID; it never stores or logs message text.
- It reads the text in Codex's message box only when you open the panel (you can turn that off) or
  click the button for it. The text goes into the panel's prompt and nowhere else: it is saved only if
  you schedule it, never logged, and nothing is written to Codex's box.
- When it can't tell which chat is open (no match, two chats with the same name), it asks you instead
  of guessing.
- Each schedule is sent at most once. If a send may or may not have gone through, it's marked
  `unknown` and never retried automatically.

## Privacy

- All data stays local: `~/Library/Application Support/auto-resume` on macOS,
  `%LOCALAPPDATA%\auto-resume` on Windows. Nothing is written into Codex's own folders.
- No telemetry, and no network access of its own: the only network traffic is what the Codex CLI
  itself does. The one exception is the **check for updates** button (↻), and only when you choose it: one
  request to GitHub's public API for this project's latest release (GitHub sees your IP address, as
  with any web request). Nothing checks on its own. If a newer version exists and you click
  **Install**, it downloads that release's installer from this project's GitHub releases, checks it
  against the checksum GitHub publishes (on macOS also that it's signed like the app you have), and
  installs it. The panel shows what's new in that release (from the same answer, no other request)
  before you choose. The Windows portable copy only offers the release page.
- A text-only prompt is passed to `codex queue` as a command-line argument (it has no other input
  option), so while that command runs, other programs on your computer can see the prompt in the
  process list. Image schedules and new sessions use the local app-server instead of argv.
  Text-only prompts are capped at 20,000 characters; image schedules use Codex's app-server limit.

## Limitations

- **It can't wake a sleeping computer.** Its keep-awake option only stops an awake computer from going
  to sleep while it waits (and for 5 minutes after sending), and a closed laptop lid still sleeps. For
  the turn itself, turn on Codex's own keep-awake setting.
- **Codex updates can change what's on screen.** If chat recognition stops working after an update,
  you can still pick the chat yourself (see also [Troubleshooting](#troubleshooting)).
- **Codex chats only.** It can schedule only the chats the public Codex CLI lists. Other kinds of
  sessions in the ChatGPT app (for example workspace or document-style ones) don't appear in its chat
  list and can't be scheduled. That would need a public interface from OpenAI. The pill also offers a
  new session on the ChatGPT app's new-chat page, but what it starts there is a Codex session, not a
  ChatGPT chat.
- **New sessions in a Codex project or with no project, not in any folder.** Codex has no public way
  to add a folder as a project, and a session started in another folder would show in Codex without
  one. Add the folder as a project in Codex first.
- **A new session isn't visible in Codex while its first turn runs.** It runs inside auto-resume and
  shows in Codex's sidebar afterwards, usually when Codex's window next becomes active. One that ran in
  WSL shows only after Codex restarts, and so do all of them in older Codex versions: for those, run
  `auto-resume config set restart-prompt true`, and the app offers to restart Codex.
- **No code signing yet,** on either platform, so your system warns you the first time (see
  [Getting it](#getting-it)).

## FAQ

**How do I make Codex continue automatically after my usage limit resets?** Open the chat in the
Codex app, click the auto-resume pill on the Codex window, keep the ready-made prompt ("Continue the
task from where you left off.") or write your own, leave **After reset** selected and click **Queue**.
auto-resume sends it with Codex's own `codex queue` command as soon as the usage window resets.

**Can I send a prompt to Codex at a specific time?** Yes: choose **At time…** instead of After reset,
or use `auto-resume schedule --thread <chat-id> --message "…" --at "2026-12-01 09:30"`.

**Can it start a new Codex session at a set time?** Yes: pick **+ New session** in the panel's chat
list, choose a Codex project (or none) and the session settings, and queue it as usual. From the command line:
`auto-resume schedule --new-session --cwd <project folder> --message "…" --after-reset` (or
`--no-project` instead of `--cwd`).

**Does Codex have to be open?** Yes, and auto-resume (the desktop app, or `auto-resume run`) has to be
running at that time. The chat itself doesn't have to be open: on macOS and Windows auto-resume asks
Codex to load it. On Linux, open the chat in Codex shortly before.
It can't wake a sleeping computer. A new session doesn't need Codex open: it runs inside auto-resume.

**Does it read my Codex login or files?** No. It never reads Codex's credentials, settings or internal
files; it uses public Codex interfaces and never reads existing conversation content. See
[How it stays safe](#how-it-stays-safe).

**Does it work with the Codex CLI alone, or with ChatGPT chats?** It schedules prompts for chats
(sessions) of the Codex desktop app, and sends them with the Codex CLI ([what you need](#what-you-need)). ChatGPT
workspace and document-style sessions aren't supported.

**Which systems?** macOS (Apple Silicon; Intel by building from source) and Windows 10/11, including [WSL chats](#wsl-windows-experimental).

**Can an AI agent use it?** Yes, through the command-line tool: see [For AI agents](https://github.com/Rigel-Prometheus/auto-resume-for-codex#for-ai-agents).

## Troubleshooting

- **The pill doesn't appear:** make sure Codex is the app in front, and on macOS that Auto Resume has
  the Accessibility permission (System & App Protection Override on macOS 27.3 or later). If macOS lists
  Auto Resume there but the panel still says it is off (it can happen right after a macOS update), quit
  Auto Resume and open it again. If that doesn't help, remove it from the list with **−** and grant it
  again. The data folder (see
  [Privacy](#privacy)) has a short log, `desktop.log`, of start-up, when the pill was shown or
  hidden, and why no chat was recognised; it has no chat names or prompts and stays under 1 MB.
- **The wrong chat, or none, is recognised:** click the chat name in the panel to pick it. To see what
  went wrong, run `auto-resume detect` (see [Chat recognition](https://github.com/Rigel-Prometheus/auto-resume-for-codex#chat-recognition)).
- **A prompt wasn't sent:** check that the app was running and Codex open at the time, and run
  `auto-resume list`; the [schedule states](https://github.com/Rigel-Prometheus/auto-resume-for-codex#command-line-reference) explain what happened.

---

## Credits

[@YanagionSabigi](https://github.com/YanagionSabigi) · [@Rethvick](https://github.com/Rethvick) · [@dmcallejo](https://github.com/dmcallejo) · [@FelipeEstevanatto](https://github.com/FelipeEstevanatto) · [@jgkme](https://github.com/jgkme) · [what each contributed](https://github.com/Rigel-Prometheus/auto-resume-for-codex#credits)

---

*Full source, build, release, command-line, detection and testing documentation is in the [GitHub README](https://github.com/Rigel-Prometheus/auto-resume-for-codex#readme).*

