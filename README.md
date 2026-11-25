# auto-resume

A reset-aware prompt scheduler that works with the Codex CLI.

> Independent project. Not affiliated with, endorsed by, or sponsored by OpenAI. Codex and ChatGPT are
> trademarks of OpenAI.

auto-resume leaves a prompt for one of your Codex chats and delivers it later: after your usage window
resets, or at a time you choose. It never starts a turn itself and never touches the Codex app. At the
chosen time it inserts the prompt with the documented `codex queue` command, and Codex's own window
runs the turn and handles approvals and questions. Its only other use of Codex is read-only:
`account/read`, `account/rateLimits/read` and `thread/list` through `codex app-server`.

> **Status: command-line preview.** The GUI is not built yet.
> - **macOS:** tested by the maintainer.
> - **Windows:** preview, untested by the maintainer. See [TESTING-WINDOWS.md](TESTING-WINDOWS.md).
>
> Waking a sleeping machine at the scheduled time is not implemented yet; `--keep-awake` (below) only
> keeps an awake machine from idle-sleeping.

## What you need

- The Codex desktop app, signed in with ChatGPT (an API-key login is refused).
- The Codex CLI with `codex queue`.
  - **macOS:** `codex` on `PATH`.
  - **Windows:** a real `codex.exe`. The npm `codex.cmd` shim is refused, because it can't pass a
    multi-line message safely.
  - Either way, `AUTO_RESUME_CODEX=<full path>` overrides the lookup.

## Build (development only)

Building needs Rust. Testers can instead download unsigned binaries from a CI run's **Artifacts**
section (repository → **Actions** → latest green run). While the repository is private, a tester must be
added as a collaborator to see it.

```bash
cargo build --release
```

## Schedule

```bash
# Queue after the next usage reset (5-hour window; weekly only when it is the binding limit)
auto-resume schedule --thread <uuid> --message "Continue the task." --after-reset

# Queue at an absolute local time, independent of the usage window
auto-resume schedule --thread <uuid> --message "Continue the task." --at "2026-11-22 09:30"

# Queue in N minutes (useful for testing)
auto-resume schedule --thread <uuid> --message "Continue the task." --in-min 2

# Also keep an idle machine awake until the queue insertion (no admin; macOS/Windows)
auto-resume schedule --thread <uuid> --message "Continue the task." --in-min 30 --keep-awake

auto-resume run            # the keep-awake assertion is held by this daemon
```

`--thread` takes the chat's UUID, not its name, because names can collide. `--at` accepts
`YYYY-MM-DD HH:MM` (local) or RFC3339. Absolute times never wait for a reset: if Codex is limited at
that moment, the queued turn may fail, and the tool only records the insertion.

**Keep Codex open.** If it is closed, the item stays queued and runs the next time Codex opens.

**Keep a scheduler running.** Schedules are only inserted while a scheduler loop runs: either
`auto-resume run` in a terminal window, or the desktop app, which runs the same loop while it is open.
**Quitting the desktop app (from its menu-bar or notification-area icon) stops its scheduler**; pending
schedules stay saved and fire once a scheduler runs again. Running both at once is safe: each schedule is
claimed once. If the machine sleeps through a fire time, the prompt is inserted once, shortly after it
wakes.

**Write a prompt that needs no questions or permission escalations.** The tool can't see or control the
app's approval behavior; Codex's own window handles approvals.

`--keep-awake` prevents idle sleep while the `run` loop waits, and for 5 minutes after the prompt is
queued so Codex can pick it up (macOS `caffeinate`; Windows Power Request). While the turn runs, turn on
Codex's own "keep awake while running" setting; auto-resume doesn't track the turn. It can't wake a
machine that is already asleep, and a closed lid still sleeps. A one-shot `run --once` doesn't hold
the assertion.

## Stagger and settings

When several schedules become due together, auto-resume inserts them with a deterministic stagger:

- earliest created first;
- different chats: `stagger_minutes` apart (default 2);
- the same chat: back to back, because Codex serializes them;
- the stagger continues from the last insertion or slot: a schedule for another chat that comes due
  within `stagger_minutes` of it waits for the next slot;
- after-reset schedules re-check the limits before each insertion; if the fresh window is used up,
  the later schedule returns to `waiting_reset`;
- a lone schedule with nothing recently inserted is not delayed.

`list` shows each schedule's slot in the STAGGER column.

```bash
auto-resume config                    # list settings
auto-resume config get stagger-minutes
auto-resume config set stagger-minutes 2
auto-resume config set stagger-minutes 0   # disable; prints the risks
```

`0` inserts due schedules back to back. Parallel turns can use the window at once, and prompts queued
after it runs out may fail; after-reset limits are still re-checked before each insertion.

## macOS development app

The Tauri app in `desktop/` is built into a `.app` bundle:

```bash
./desktop/scripts/make-dev-cert.sh   # optional, one-time, per contributor
./desktop/scripts/bundle-macos.sh
open "dist/Auto Resume.app"
```

Without the optional local certificate the bundle is signed ad hoc, and macOS asks for the
Accessibility permission again after each rebuild. See `desktop/README.md` for the Accessibility prompt
and the Gatekeeper first-launch note. For normal use launch the `.app` bundle; the raw executable also
runs, but macOS then attributes its permission request to the terminal. A second launch exits. The
build is not notarized; the scripts use `APPLE_SIGNING_IDENTITY` when a real Developer ID is available.

## Finding the Codex CLI

Finder-launched builds don't inherit the shell `PATH`. In addition to `PATH` and
`AUTO_RESUME_CODEX`, the macOS lookup checks `~/.local/bin` (where the standalone installer puts
`codex`), Homebrew, MacPorts, Nix, npm/pnpm/bun, Volta, asdf, mise, fnm, nvm versions and `~/bin`.
Codex's own folder (`~/.codex`, `CODEX_HOME`) is never searched; if `codex` lives elsewhere, set
`AUTO_RESUME_CODEX`.

In the GUI, only active pending/waiting schedules are listed under **Scheduled**. If the detected chat
already has one, it opens in edit mode; otherwise the panel opens a new schedule for the detected
chat. **Create new schedule** clears the form, **Edit** reloads a row, and **Delete**
cancels it. Queued and terminal schedules are hidden history.

## Operate

```bash
auto-resume list
auto-resume log             # recent insertion records (outcome, queue id)
auto-resume log --limit 5
auto-resume run --once --dry-run
auto-resume run --once
auto-resume run            # loop; keeps going after transient errors
auto-resume cancel <id-prefix>
auto-resume doctor         # CLI, auth, app state, limits (read-only)
auto-resume detect         # which Codex chat is open, and how it was found (read-only)
```

`list` columns: ID, STATE, FIRE AT (local time; "after reset" until the reset time is known),
STAGGER (assigned slot, or `-`), KIND (`absolute` or `after_reset`), WAKE (`--keep-awake`), THREAD.

Schedule states:
- `pending` / `waiting_reset`: waiting for the time or the reset.
- `queued`: `codex queue` succeeded. Codex runs it; completion isn't tracked.
- `failed`: `codex queue` reported an error, for example because the chat ID doesn't exist. Nothing
  was queued.
- `unknown`: `codex queue` timed out (60 s), or the tool stopped mid-insertion. The prompt may or may not
  be queued, so it is **never retried automatically**. Check the chat in Codex.
- `refused`: not a ChatGPT login.
- `canceled`.

Each schedule is inserted at most once. If two `run` processes share the store, only one of them claims
a schedule.

## Privacy

- All data stays local: `~/Library/Application Support/auto-resume` on macOS, `%LOCALAPPDATA%\auto-resume`
  on Windows. Nothing is stored in `$CODEX_HOME`.
- There is no telemetry, and no network calls except through the Codex CLI you already use.
- The message is passed to `codex queue` as a command-line argument (there is no stdin option). While
  that command runs, other local processes can see the message in the process list. Messages are capped
  at 20,000 characters.

## Finding the open chat

The desktop app preselects the chat that is open in Codex. It reads only what Codex shows, through the
operating system's accessibility API (the one screen readers use), and only ever compares it with your
own chat list from `codex app-server`:

- **macOS:** the window title names the chat, so it is tried first. If it can't decide (for example on
  the New-chat screen, whose title is just the app name), it reads the **chat title at the top of the
  Codex window** instead. Both need the Accessibility permission.
- **Windows:** the window title is always the app name, so only the chat title at the top of the window
  is used, read through Windows UI Automation (no permission needed). **Untested on a real machine
  yet.** The first read after Codex comes to the front can take up to about a second, because the app
  prepares its accessibility information only when asked.

It never reads message text into storage or logs: the header reader collects only text near the top of
the window, compares it with your chat names, and keeps nothing but the chosen chat's ID. When it can't
tell (no match, two chats with the same name, a title naming another chat), it shows the picker instead
of guessing.

Check it, for example after a Codex update:

```bash
auto-resume detect            # route (title/header), match tier, the open chat
auto-resume detect --explain  # header candidates by role and position (their text isn't shown)
```

**Detection profile.** Where to look and how to pull the chat name out of the text are set by a small
profile. To adjust it after a Codex update changes the header, without waiting for a new release:

```bash
auto-resume detect --print-default-profile > detection.toml   # edit it
auto-resume detect --profile detection.toml                   # try it
```

Then copy it to `detection.toml` in the data folder (see Privacy below). Regexes need a `name` group,
for example `'^.+ / (?P<name>.+)$'`. Whatever a profile extracts is still matched against your chat list,
so it can't point a prompt at anything else; an invalid profile is ignored and `doctor` says why.
auto-resume never downloads profiles; share them as text.

## Session recognition (M1b, temporary test tool)

The session-recognition library is in `src/detection.rs`. A temporary wrapper, `m1b-detect`, is for
testing only and isn't part of the shipped CLI:

```bash
# List your chats (with their IDs) and check that one named "<your test chat>" is among them
cargo run --bin m1b-detect -- --expect-name '<your test chat>'

# Match a window title you type, instead of reading the live one
cargo run --bin m1b-detect -- --title '<title as shown in the Codex window>'
```

- **Live title:** without `--title` it reads the title of the Codex app's frontmost window. That window
  doesn't need focus, so this works from a terminal.
  - macOS: the Accessibility API, which needs the Accessibility permission for the app or terminal
    that runs it.
  - Windows: the app's top-level windows, no permission needed. **Untested.** The app's process is
    assumed to be `ChatGPT.exe`; `AUTO_RESUME_APP_PROCESS` overrides it.
- **Typed title:** `--title` skips the probe and matches the title you pass.
- **Matching:** the chat name must appear in the title as whole words, separated from any extra text by
  spaces or separators (`—`, `|`, `:` …). So a chat named "code" doesn't match "Codex".
- **Duplicate names:** never resolved automatically. The result is `ambiguous`, and the caller must
  show a picker.

## Testing safely

Tests send real prompts to a real Codex chat, which then runs them with that chat's own settings and
permissions. Never point a test at a chat you care about.

1. **Create your own disposable chat.** In the Codex app, start a new chat in a throwaway project folder
   with nothing important in it, and give it a distinctive name. Its history may get extra test turns.
2. **Get its ID.** Run `m1b-detect --expect-name '<that name>'`. It lists your chats with their IDs;
   copy the one for your test chat. Use only that ID with `--thread`.
3. **Use short, harmless prompts,** e.g. `"Reply with exactly: test-ok"`, so each queued turn is easy to
   recognise and does nothing else.
4. **Keep test schedules apart from real ones.** Set `AUTO_RESUME_HOME` to a throwaway folder while
   testing, and `run --dry-run` shows what would be queued without queueing it.

Windows testers: follow [TESTING-WINDOWS.md](TESTING-WINDOWS.md), which uses the same disposable-chat
approach.
