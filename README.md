# auto-resume

**English (US)** · [简体中文](README.zh-CN.md)

**🌐 The app itself is in 11 languages:** English · Deutsch · Español · Français · Italiano ·
Português (Brasil) · 日本語 · 한국어 · 简体中文 · 繁體中文（台灣） · 繁體中文（香港）

**[Project website](https://rigel-prometheus.github.io/auto-resume-for-codex/)** · [Downloads](https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/latest) · [Issues](https://github.com/Rigel-Prometheus/auto-resume-for-codex/issues)

<p align="center">
  <img src="assets/A%20Ride%20On%20The%20Gentle%20Luminous%20Dragon.webp" alt="A Ride On The Gentle Luminous Dragon" width="480"><br>
  <sub><i>A Ride On The "Gentle" Luminous Dragon</i>, drawn by GPT Image</sub>
</p>

Leave a prompt for one of your Codex chats, or for a brand-new Codex session, and have it sent for
you later: right after your usage limit resets, or at a time you pick. In Chinese it's called
**自动续跑**.

**Install it with your AI agent.** Paste this into Codex, or another agent that can run commands on
your computer:

```text
Install auto-resume for me from https://github.com/Rigel-Prometheus/auto-resume-for-codex: follow "Installing it for a user" in its README, download only from that repository's latest release, check the file against the SHA-256 GitHub lists, and leave security warnings and permissions to me.
```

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

**Status:** works on macOS and Windows 11, both tested on real machines; Linux support is
[experimental](#linux-experimental). Waking a
sleeping computer at the scheduled time isn't supported yet (see [Limitations](#limitations)).

## What you need

- The **Codex desktop app**, signed in with your ChatGPT account (an API-key login is refused).
- The **Codex CLI**, recent enough to have `codex queue`.
  - **macOS and Linux:** nothing to do. auto-resume uses the `codex` you installed, or the copy inside
    the Codex app if there is no other.
  - **Windows:** install it yourself: Windows doesn't let other programs start the copy inside the
    Codex app. If it's missing, the panel shows the command to run. With an npm install, the app uses
    the `codex.exe` inside the package rather than the `codex.cmd` shim, which can't pass a multi-line
    prompt safely.
  - If it's somewhere unusual, choose it in the panel (Windows), run
    `auto-resume config set codex-path <full path>`, or set `AUTO_RESUME_CODEX`.

### Linux (experimental)

For the official desktop app (`.deb`, installed in `/usr/lib/chatgpt`). Tested on Linux Mint
(Cinnamon, X11) and Ubuntu 24.04 (GNOME on Wayland, and Cinnamon). For now the
[command-line tool](#command-line-reference) works on Linux; the desktop app (the pill) follows in a
later version.

- Codex's window is found through X11 (EWMH). Under Wayland that works while the app runs through
  XWayland, as it does by default; in its native Wayland mode (`--ozone-platform=wayland`) the window
  can't be found, which only matters for recognising the open chat. The window title is always "ChatGPT", so the open chat is
  not recognised yet: pass `--thread`.
- Keep awake holds `systemd-inhibit` and the desktop session's inhibitor (GNOME, Cinnamon, KDE), as
  browsers do. Like elsewhere, it can't stop a suspend you ask for (lid, power key, menu).
- No release builds yet: [build it from source](#building-from-source).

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
warn you the first time (see the [code signing policy](#code-signing-policy)).

- **Windows:** either the installer (`…-windows-x64-setup.exe`: installs for your user only, no
  admin rights, with a Start menu entry and an uninstaller) or the portable zip (`…-windows-x64-portable.zip`: unzip
  anywhere and run `auto-resume-desktop.exe`). Both include a `README.txt`. When SmartScreen warns,
  choose **More info → Run anyway**.
- **macOS (Apple Silicon):** open the `.dmg` and drag **Auto Resume** to **Applications**. The first
  time you open it, macOS blocks it; go to **System Settings → Privacy & Security** and click
  **Open Anyway**. On an Intel Mac, [build it from source](#building-from-source). Then click its menu-bar icon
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
  file to show it in Finder or Explorer, or an image to preview it. A file is read by Codex when the prompt runs; an image is sent with the prompt (see
  `--file` / `--image` in the [command-line reference](#command-line-reference)).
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

**Can an AI agent use it?** Yes, through the command-line tool: see [For AI agents](#for-ai-agents).

## Troubleshooting

- **The pill doesn't appear:** make sure Codex is the app in front, and on macOS that Auto Resume has
  the Accessibility permission (System & App Protection Override on macOS 27.3 or later). If macOS lists
  Auto Resume there but the panel still says it is off (it can happen right after a macOS update), quit
  Auto Resume and open it again. If that doesn't help, remove it from the list with **−** and grant it
  again. The data folder (see
  [Privacy](#privacy)) has a short log, `desktop.log`, of start-up, when the pill was shown or
  hidden, and why no chat was recognised; it has no chat names or prompts and stays under 1 MB.
- **The wrong chat, or none, is recognised:** click the chat name in the panel to pick it. To see what
  went wrong, run `auto-resume detect` (see [Chat recognition](#chat-recognition)).
- **A prompt wasn't sent:** check that the app was running and Codex open at the time, and run
  `auto-resume list`; the [schedule states](#command-line-reference) explain what happened.

---

# For developers and testers

## Building from source

You need Rust.

```bash
cargo build --release                                       # the command-line tool
./desktop/scripts/make-dev-cert.sh                          # macOS, optional, one-time (see below)
./desktop/scripts/bundle-macos.sh                           # macOS: builds "dist/Auto Resume.app"
cargo build --release --manifest-path desktop/Cargo.toml    # Windows: auto-resume-desktop.exe
```

Without the optional local certificate the macOS bundle is signed ad hoc, and macOS asks for the
Accessibility permission again after each rebuild. The build isn't notarized; the scripts use
`APPLE_SIGNING_IDENTITY` when a real Developer ID is available. Details: [desktop/README.md](desktop/README.md).

## Releasing

- **Version:** set it in one go with `./scripts/set-version.sh 0.2.0` (both `Cargo.toml` files and
  both `Cargo.lock` files; everything else reads it at build time). CI fails if they disagree.
- **Windows:** each CI run builds the portable zip (`…-windows-x64-portable`, with `README.txt` and
  `LICENSE.txt`) and the installer (`…-windows-x64-setup.exe`, downloaded as the plain file, not
  zipped) as workflow artifacts. Take release files
  from a run on `main`: runs on other branches are test builds, named `…-windows-x64-test-<commit>-…`
  and showing "(test build <commit>)" after the version.
- **macOS:** `./desktop/scripts/bundle-macos.sh`, then `./desktop/scripts/make-dmg-macos.sh`. Sign
  every release with the same certificate: macOS keeps the Accessibility permission across updates,
  and the in-app update accepts a new app, only if it's signed like the installed one. Keep a backup
  of that certificate and its key. A user-installed app in `/Applications` is updated in place
  without an admin prompt (the app bundle is user-owned); only a non-writable bundle falls back to
  the release page.
- **In-app updates** look for the release files by name (`…-windows-x64-setup.exe`,
  `…-macos-arm64.dmg`) and need GitHub's checksum for each, which GitHub adds to every uploaded
  release file. Keep those names, and publish releases as full releases (drafts and pre-releases
  aren't offered).
- **Before publishing:** `./scripts/check-release-source.sh v<version>` checks the source archives
  GitHub will attach for personal data and secrets.

## Contributing

Please **use a coding agent** for changes rather than editing by hand. The project was built that way,
and its code is organised for it: all operating-system code sits in one platform layer
(`src/platform/`), modules are small and focused, and the safety rules are explicit. Whatever you use,
keep the rules in [How it stays safe](#how-it-stays-safe): public Codex interfaces only, no reading
of existing conversation content or Codex internals, no modifying existing turns, settings or
approvals, no network access of the app's own, and the UI loads nothing remote.

## Credits

Everyone whose work went into a release is listed here.

- **[@YanagionSabigi](https://github.com/YanagionSabigi)**
  - Windows, before the public release: the first port of the command-line tool, and the test rounds
    behind chat recognition and the chat list's search on Windows. Their go-ahead on Windows cleared
    the first public release.
  - MCP references in the prompt (0.3.1).
  - Windows: diagnosed the `0xC0000139` startup crash ([#4](https://github.com/Rigel-Prometheus/auto-resume-for-codex/issues/4), fixed in 0.2.1) and wrote the desktop app's matching fix (0.3.1).
  - The requests behind skills and attachments in prompts ([#2](https://github.com/Rigel-Prometheus/auto-resume-for-codex/issues/2)) and scheduled new sessions ([#3](https://github.com/Rigel-Prometheus/auto-resume-for-codex/issues/3)).
  - Scheduled new sessions (0.4.0): the first implementation, with Plan and Goal modes, and the
    Windows tests that showed new sessions must run inside auto-resume and only in Codex projects.
- **[@Rethvick](https://github.com/Rethvick)**
  - macOS: fixed a crash after granting Accessibility on macOS 27.3, in the code that follows the
    Codex window ([#7](https://github.com/Rigel-Prometheus/auto-resume-for-codex/pull/7), 0.4.4).
- **[@dmcallejo](https://github.com/dmcallejo)**
  - Linux: the platform layer for the command-line tool (window detection, keep awake, open at
    login, CLI lookup) and its CI job ([#8](https://github.com/Rigel-Prometheus/auto-resume-for-codex/pull/8), 0.4.5).
- **[@FelipeEstevanatto](https://github.com/FelipeEstevanatto)**
  - WSL: scheduling Codex chats that live in a WSL distro, the first implementation ([#9](https://github.com/Rigel-Prometheus/auto-resume-for-codex/pull/9), 0.5.0).
- **[@jgkme](https://github.com/jgkme)**
  - macOS: using the Codex app's own CLI when no other is installed, a **Grant Accessibility** button
    that opens the right settings page, and a pill that leaves the keyboard to the app in front
    ([#10](https://github.com/Rigel-Prometheus/auto-resume-for-codex/pull/10), 0.5.3).
  - The open panel follows Codex's window when it moves (#10).

## Command-line reference

The command-line tool covers creating, listing and canceling schedules (for chats and new
sessions), chat detection and diagnostics. The desktop app adds the pill, editing schedules, the appearance and language settings,
and opening at login.

```bash
# Send after the next usage reset (the 5-hour window; the weekly one only when it's the binding limit)
auto-resume schedule --thread <chat-id> --message "Continue the task." --after-reset

# Send at a local time, whatever the usage window
auto-resume schedule --thread <chat-id> --message "Continue the task." --at "2026-11-22 09:30"

# Send in N minutes (handy for testing)
auto-resume schedule --thread <chat-id> --message "Continue the task." --in-min 2

# Also keep an idle computer awake until it's sent (no admin rights)
auto-resume schedule --thread <chat-id> --message "Continue the task." --in-min 30 --keep-awake

# Attach files and images, as in the Codex app's message box (--file and --image repeat)
auto-resume schedule --thread <chat-id> --message "Review this." --after-reset --file spec.md --image screenshot.png

# Start a new Codex session in one of your Codex projects (--title, --sandbox, --mode, --model, --effort optional)
auto-resume schedule --new-session --cwd /path/to/project --message "Run the tests and fix failures." \
  --after-reset --sandbox workspace-write --mode default --title "Nightly fix {date}"

# Or with no project: it gets its own folder, <no-project folder>/<date>/<name>, when it runs
auto-resume schedule --new-session --no-project --message "Draft the weekly summary." --at "2026-12-14 08:00"

auto-resume run                 # the scheduler loop (the desktop app runs the same loop)
auto-resume list                # schedules and their states
auto-resume log --limit 5       # recent sends, with Codex's queue ids
auto-resume cancel <id-prefix>
auto-resume run --once --dry-run
auto-resume doctor              # read-only check: CLI, login, app, limits
auto-resume detect              # which chat is open, and how it was found
auto-resume uninstall           # remove Open at login (--all: also schedules and settings)
auto-resume about               # version, license and project page
```

- `--thread` takes the chat's ID, not its name, because names can repeat. `m1b-detect --expect-name
  '<name>'` (a small test tool in the test builds) lists your chats with their IDs.
- `--at` accepts `YYYY-MM-DD HH:MM` (local time) or RFC 3339. A fixed time never waits for a reset: if
  you're still limited then, Codex may refuse the turn.
- `--file` works like attaching a file in the Codex app: the prompt names the file with its full path,
  and Codex reads it when the prompt runs (so it sees the file as it is then). `--image` embeds a PNG,
  JPEG, GIF or WebP image in the message; images over 5 MB are attached as files instead. Images use
  Codex's **experimental** `thread/queue/add` (checked when you schedule), so a future Codex version
  could change it. A schedule with an image sends its text and file references through that same
  queue call; text-only and file-only schedules use the stable `codex queue`. The image is kept with
  the schedule until it's sent, fails, becomes unknown, or is canceled, then removed from
  auto-resume's active data.
- A skill is text in the prompt, as you would type it in Codex: `$name` (for example
  `--message '$wait-what Recheck the sign.'`; single quotes keep the shell from expanding `$`). When
  two of the chat's skills share a name, write `[$name](/full/path/to/SKILL.md)` to say which, as the
  Codex app does when you pick one. A bare `$name` that two skills share is ignored by Codex.
- `--new-session` needs `--cwd`: the folder of one of your Codex projects (checked when you schedule
  and again before the session starts), or `--no-project`: the session gets a new folder of its own
  when it runs, `<no-project folder>/<YYYY-MM-DD>/<name from the title or prompt>`, as Codex's
  no-project chats do. `--sandbox` is `workspace-write` (default) or `read-only`;
  `--mode` is `default`, `plan` (Codex's Plan mode) or `goal` (Codex's goals feature, when it's
  turned on); left out, `--model` and `--effort` are Codex's defaults when the session starts. Keep
  `auto-resume run` (or the app) running until the first turn finishes.
- Running the app and `auto-resume run` at the same time is safe: each schedule is claimed once. If the
  computer sleeps through a send time, the prompt goes out once, shortly after it wakes.

**Schedule states:** `pending` / `waiting_reset` (waiting), `queued` (handed to Codex; Codex runs it,
completion isn't tracked), `failed` (Codex refused it, e.g. the chat doesn't exist; nothing was
queued), `unknown` (timed out or interrupted mid-send; may or may not be queued, so check the chat;
it's never retried), `refused` (not a ChatGPT login), `canceled`. New sessions also use `running`
(the first turn is running inside auto-resume) and `completed` (the first turn finished); for them,
`refused` also covers a folder that isn't a Codex project.

**Several schedules due at once** are spread out: earliest created first, different chats
`stagger_minutes` apart (default 2), the same chat back to back (Codex runs them in order). After-reset
schedules re-check the limit before each send, and go back to waiting if the new window is already used
up. `list` shows each one's slot.

```bash
auto-resume config                          # list settings
auto-resume config set stagger-minutes 2
auto-resume config set stagger-minutes 0    # no spreading; prints the risks
auto-resume config set start-wait-minutes 10  # how long a prompt gets to start before Codex is asked again (1-60, default: 5)
auto-resume config set start-retries 2      # how often to ask again before the yellow note (0-10, default: 1)
auto-resume config set follow-up continue   # after a restart, finish an interrupted new session (default: empty)
auto-resume config set focus-refresh false  # don't take focus briefly to show a finished new session in Codex (default: true on macOS and Windows)
auto-resume config set restart-prompt true  # offer to restart Codex after a new session, for older Codex versions (default: false)
auto-resume config set restart-prompt-wsl false  # don't offer it after a new session in WSL (default: true)
auto-resume config set no-project-folder ~/Codex-tasks  # where no-project sessions get folders (default: ~/Documents/Codex)
auto-resume config set codex-path /path/to/codex  # use this Codex CLI (default: auto)
```

**Finding the Codex CLI.** `AUTO_RESUME_CODEX` comes first, then the `codex-path` setting, then `PATH`.
Apps opened from Finder don't get your shell's `PATH`, so the macOS lookup also checks `~/.local/bin`
(the standalone installer), Homebrew, MacPorts, Nix, npm/pnpm/bun, Volta, asdf, mise, fnm, nvm and
`~/bin`; Linux and Windows check the usual folders there. Last, on macOS and Linux, comes the copy
inside the Codex app. OpenAI doesn't document where that is, so a Codex update may move it; it's the only thing in
the app that auto-resume uses. Codex's own folder (`~/.codex`) is never searched.

## For AI agents

### Installing it for a user

1. **Tell the user first** that auto-resume is unofficial, isn't code-signed, and was built almost
   entirely by AI coding agents. Go on only if they're fine with that.
2. **Check the computer:** a Mac with Apple Silicon (macOS 12 or later), or 64-bit Windows 11; the Codex
   desktop app installed; and on Windows, `codex queue --help` working (a Mac can use the copy inside
   the Codex app). If the Codex CLI is missing on Windows or too old, see
   [What you need](#what-you-need) and ask before installing or updating it. On an Intel Mac or
   Linux there's no ready-made build: offer [building from source](#building-from-source).
3. **Download** the `…-macos-arm64.dmg` or `…-windows-x64-setup.exe` listed at
   <https://api.github.com/repos/Rigel-Prometheus/auto-resume-for-codex/releases/latest>, and compare
   its SHA-256 with that file's `digest` there. If they differ, or there's no `digest`, stop and say so.
4. **Install.** If auto-resume is already running, ask the user to quit it first.
   - macOS: open the `.dmg`, copy **Auto Resume** to `/Applications`, eject the disk image, open the app.
   - Windows: start the installer and let the user click through it; it needs no admin rights.
5. **Leave these to the user,** and tell them where to click ([Getting it](#getting-it)): any
   Gatekeeper or SmartScreen warning, and the macOS Accessibility permission. Never switch off,
   bypass or approve them yourself.
6. **Finish** by saying that the pill appears on the Codex window when Codex is in front. Don't
   schedule anything unless asked.

### Scheduling a prompt

If a user asks you (an AI agent) to have Codex continue a task later, for example after their usage
limit resets, auto-resume's command-line tool can schedule it. Summary for tools: [llms.txt](llms.txt).

1. **Check it's installed and working:** `auto-resume doctor` (Windows: `auto-resume.exe` in the
   program folder; macOS: the command-line tool comes from [building from source](#building-from-source),
   the app doesn't include it). `codex queue: supported` and `account type: chatgpt` must appear.
2. **Find the chat's ID** (never guess it, names can repeat): with the chat open in the Codex app,
   `auto-resume detect` prints `open chat: <name> (<id>)`.
   For a WSL chat it also prints `backend: wsl:<distro>`.
3. **Schedule:** `auto-resume schedule --thread <id> --message "<prompt>" --after-reset`, or
   `--at "YYYY-MM-DD HH:MM"` / `--in-min N`; add `--file <path>` / `--image <path>` to attach. A skill is `$name` in the message (single-quoted).
   For a brand-new session instead of an existing chat, use `--new-session --cwd <Codex project
   folder>` (or `--new-session --no-project`) in place of `--thread`. The
   prompt must be something Codex can do without asking the user anything; it runs with the chat's
   own settings and permissions.
4. **Check and undo:** `auto-resume list`, `auto-resume cancel <id-prefix>`.

Requirements at send time: the desktop app (or `auto-resume run`) is running, the Codex app is open
(on Linux, with that chat loaded), and the computer is awake. Only schedule prompts the
user asked for, in chats they named.

## Chat recognition

It looks for one of your chats' names in the title at the top of the Codex window, whatever kind of
control Codex shows it as. If there is none, it uses the title of the page inside the window.

- **macOS:** through Accessibility.
- **Windows:** through UI Automation (no permission needed). The first read after Codex comes to the
  front can take up to about a second.

Check it, for example after a Codex update:

```bash
auto-resume detect            # route, match quality, the open chat
auto-resume detect --explain  # what it looked at, by type and position (no text shown)
```

**Adjusting it after a Codex update.** Where it looks and how it pulls the chat name out of the text are
set by a small profile, so you don't have to wait for a new release:

```bash
auto-resume detect --print-default-profile > detection.toml   # edit it
auto-resume detect --profile detection.toml                   # try it
```

Then copy it to `detection.toml` in the data folder. Patterns need a `name` group, for example
`'^.+ / (?P<name>.+)$'`. Whatever a profile extracts is still matched against your own chat list, so
it can't send a prompt anywhere else; an invalid profile is ignored, and `doctor` says why.
auto-resume never downloads profiles; share them as text.

## Testing safely

Tests send real prompts to a real Codex chat, which runs them with its own settings and permissions.
Never point a test at a chat you care about.

1. **Make a disposable chat.** In Codex, start a new chat in a throwaway project folder with nothing
   important in it, and give it a distinctive name.
2. **Use short, harmless prompts,** like `Reply with exactly: test-ok`.
3. **Keep test schedules apart** from real ones by setting `AUTO_RESUME_HOME` to a throwaway folder,
   and use `run --dry-run` to see what would be sent without sending it.

Windows testers: please follow [TESTING-WINDOWS.md](TESTING-WINDOWS.md).

## Code signing policy

Windows releases are to be signed through SignPath's program for open-source projects: free code
signing provided by SignPath.io, certificate by SignPath Foundation. This is planned, not yet in
place: until SignPath approves the project, Windows builds are unsigned.

- **What gets signed:** only files built by this repository's GitHub Actions workflow from its own
  source (the programs, the installer and its uninstaller). Nothing built elsewhere, and nothing
  from third parties.
- **Team:** the repository owner ([Rigel-Prometheus](https://github.com/Rigel-Prometheus)) is the
  author, reviews every change from anyone else before it's merged, and approves each signing
  request by hand.
- **Privacy:** this program will not transfer any information to other networked systems unless
  specifically requested by the user or the person installing or operating it. The prompts you
  schedule go to OpenAI through your own Codex CLI, and the **check for updates** button (↻) asks GitHub for the
  latest release, both only when you ask (see [Privacy](#privacy)).

## License

MIT. See [LICENSE](LICENSE).
