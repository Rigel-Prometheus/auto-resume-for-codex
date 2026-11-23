# auto-resume

A reset-aware prompt scheduler that works with the Codex CLI.

> Independent project. Not affiliated with, endorsed by, or sponsored by OpenAI. Codex and ChatGPT are
> trademarks of OpenAI.

auto-resume leaves a prompt for one of your Codex chats and delivers it later: after your usage window
resets, or at a time you choose. It never starts a turn itself and never touches the Codex app. At the
chosen time it inserts the prompt with the documented `codex queue` command, and Codex's own window
runs the turn and handles approvals and questions. Its only other use of Codex is read-only:
`account/read`, `account/rateLimits/read` and `thread/list` through `codex app-server`.

> **Status: command-line preview (M1).** The GUI is not built yet.
> - **macOS:** tested by the maintainer.
> - **Windows:** preview, untested by the maintainer. See [TESTING-WINDOWS.md](TESTING-WINDOWS.md).
>
> Wake scheduling is deferred.

## What you need

- The Codex desktop app, signed in with ChatGPT (an API-key login is refused).
- The Codex CLI with `codex queue`.
  - **macOS:** `codex` on `PATH`.
  - **Windows:** a real `codex.exe`. The npm `codex.cmd` shim is refused, because it can't pass a
    multi-line message safely.
  - Either way, `AUTO_RESUME_CODEX=<full path>` overrides the lookup.

## Build (development only)

Building needs Rust. Testers can download unsigned binaries from a CI run's **Artifacts** section
instead.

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

`--keep-awake` prevents idle sleep while the `run` daemon waits, and for 5 minutes after the prompt is
queued so Codex can pick it up (macOS `caffeinate`; Windows Power Request). While the turn runs, turn on
Codex's own "keep awake while running" setting; auto-resume doesn't track the turn. It cannot wake a
machine that is already asleep; privileged wake scheduling is a future opt-in. A one-shot
`run --once` does not hold the assertion. You are
responsible for a prompt that needs no questions or permission escalations. The tool can't see or
control the app's approval behavior.

## Stagger and settings

When several schedules become due together, auto-resume inserts them with a deterministic stagger:

- earliest created first;
- different chats: `stagger_minutes` apart (default 2);
- the same chat: back to back, because Codex serializes them;
- after-reset schedules re-check the limits before each insertion; if the fresh window is used up,
  the later schedule returns to `waiting_reset`;
- one due schedule is never delayed.

```bash
auto-resume config                    # list settings
auto-resume config get stagger-minutes
auto-resume config set stagger-minutes 2
auto-resume config set stagger-minutes 0   # disable; prints the risks
```

`0` inserts due schedules back to back. Parallel turns can use the window at once, and prompts queued
after it runs out may fail; after-reset limits are still re-checked before each insertion.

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
```

Schedule states:
- `pending` / `waiting_reset`: waiting for the time or the reset.
- `queued`: `codex queue` succeeded. Codex runs it; completion isn't tracked.
- `failed`: `codex queue` reported an error. Nothing was queued.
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

## Session recognition (M1b, temporary test tool)

The session-recognition library is in `src/detection.rs`. A temporary wrapper, `m1b-detect`, is for
testing only and isn't part of the shipped CLI:

```bash
cargo run --bin m1b-detect -- --title 'Test session (2) — Codex' --expect-name 'Test session (2)'
```

- **Live title:** without `--title` it reads the title of the Codex app's frontmost window. That window
  doesn't need focus, so this works from a terminal.
  - macOS: System Events, which needs the Automation/Accessibility grant.
  - Windows: the app's top-level windows, no permission needed. **Untested.** The app's process is
    assumed to be `ChatGPT.exe`; `AUTO_RESUME_APP_PROCESS` overrides it.
- **Typed title:** `--title` skips the probe and matches the title you pass.
- **Matching:** the chat name must appear in the title as whole words, separated from any extra text by
  spaces or separators (`—`, `|`, `:` …). So a chat named "code" doesn't match "Codex".
- **Duplicate names:** never resolved automatically. The result is `ambiguous`, and the caller must
  show a picker.

macOS results:
- The default `thread/list` includes desktop-app chats (source `vscode`).
- The live title probe resolves the focused chat exactly.
- Switching, renaming, duplicate names and new chats behave as expected.

Windows is still untested.
