# `new-session` Branch Handoff & Cherry-Pick Guide

This branch (`new-session`) packages our Windows-tested implementation of **Scheduled New Sessions** along with several earlier exploratory commits built on the same working branch.

It is intentionally **not merged into `main`**, so maintainers and collaborators can selectively cherry-pick the **Scheduled New Session** commits (or specific pieces) and skip anything that overlaps with work already in progress upstream (such as `$` skill input or `/mcp` prompt references).

---

## 1. Primary Feature: Scheduled New Session

### What it does
Allows scheduling a **fresh, persistent Codex session** that creates a new thread and runs its first turn automatically at the chosen time — even when Codex Desktop is closed — without touching any existing chat's settings or approvals.

### Desktop UI
- **Target picker (`+ New session`)**: Added at the top of the chat chooser (`#chooser`). Selecting it switches the panel into new-session mode.
- **Project & workspace selection**:
  - Custom bounded project dropdown (`#session-project` / `#session-project-options`, backed by `project/list`) that fits cleanly inside the `380px` panel card and displays **project names only** (deduplicated per project using its primary root, with full path in hover tooltip).
  - **Browse folder** (`#session-browse`) for custom non-project directories; the inline folder label only appears when a custom directory (not a registered Codex project) is chosen.
- **Session options**:
  - Optional title with `{date}` expansion at trigger time (`YYYY-MM-DD`).
  - Unattended first-turn sandbox selector: `Workspace write` (default) or `Read only`, with explicit notice that the first turn runs without interactive approvals (`approvalPolicy: "never"`).
  - **Session mode segmented control** (`Default` | `Plan` | `Goal`), also synced with `/default`, `/plan`, and `/goal` shortcuts in the prompt box.
    - **Plan mode** resolves the `plan` preset from `collaborationMode/list` and passes `collaborationMode` to `turn/start`.
    - **Goal mode** uses the main prompt directly (no separate objective box and no token budget input), setting `thread/goal/set` with `origin: "user"`, `objective` from the trimmed prompt (capped safely at 4,000 Unicode characters), and `tokenBudget: null`.
- **Recurrence (`Every reset`)**:
  - Available exclusively for new-session schedules (`#when-menu`).
  - Fires at most once per eligible usage reset epoch (`last_reset_epoch` deduplication), resets back to `waiting_reset` after a successful run, and **retains template attachments (including embedded images)** across cycles until canceled.
  - Failed, refused, or unconfirmed (`unknown`) runs stop the repeat automatically.
- **Recent run receipts & visibility feedback**:
  - Dedicated **Recent new sessions** section (`#recent-sessions`) at the bottom of the panel displays recent `completed`, `failed`, `refused`, and `unknown` runs with workspace/project label, timestamp, and a **Clear** button.
  - When a run fell back to a standalone `codex app-server`, the receipt includes a clear hint to refresh the Codex sidebar or reopen Codex if the new thread does not appear immediately.
  - Completed runs also refresh the warm `Threads` cache (`refresh_threads`) so the new chat appears in `auto-resume`'s own chat chooser.

### CLI
```text
auto-resume schedule --new-session --cd <DIR> [--project-id <ID>] [--title <NAME>]
                     [--sandbox workspace-write|read-only]
                     [--repeat once|every-reset]
                     [--mode default|plan|goal]
                     --message <TEXT> [--after-reset | --at ... | --in-min ...]
                     [--file <PATH> ...] [--image <PATH> ...]
```
- `auto-resume list` distinguishes `new session` vs `new session (every reset)`.
- `auto-resume log` prints `new Codex session: <thread_id>` and `app-server transport: proxy|standalone`.

### Protocol, Reliability & Safety Boundaries
- **Public Codex interfaces only**: Uses only public `codex app-server` JSON-RPC methods (`project/list`, `collaborationMode/list`, `experimentalFeature/list`, `account/read`, `thread/start`, `thread/name/set`, `thread/goal/set`, `turn/start`) and `codex app-server proxy`. Does not inspect or unpack Codex internals.
- **Existing chats untouched**: Plan mode, Goal mode, `Every reset`, and `turn/start` are restricted strictly to explicit new-session schedules; existing chats remain queue-only.
- **Proxy-first connection with safe fallback**:
  - Attempts `codex app-server proxy` (3 s startup timeout) first so live daemons receive real-time events when available; falls back automatically to a standalone `codex app-server` (e.g., when Codex Desktop is closed) **only before** `thread/start`.
  - After `thread/start`, never switches connections or retries automatically (`unknown` on disconnect/timeout).
- **Persistence & Windows hygiene**:
  - Calls `thread/name/set` immediately after `thread/start` (with a post-turn retry if the early call fails).
  - Normalizes Windows verbatim `\\?\` drive/UNC path prefixes (`normalized_workspace`) so `cwd` matches `project/list` entries cleanly.
  - Omits custom `threadSource` so Codex applies its default classification.
  - `AppServer::drop` closes stdin gracefully and waits up to 3 seconds before falling back to `kill()`.
- **SQLite migrations**: Idempotent column additions (`target_kind`, `new_session_policy`, `reset_epoch`, `last_reset_epoch`, `runs.created_thread_id`, `runs.session_transport`, plus dismissal state for recent receipts) and backward-compatible deserialization for earlier saved Goal policy JSON.

---

## 2. Other Features & Commits on This Branch (Potential Overlap Warning)

Because this branch evolved from an earlier multi-feature prototype, it also contains commits **outside** the core New Session scope. Some of these overlap with work collaborators may already be developing independently:

| Feature / Change | Commit(s) | Overlap / Conflict Risk | Notes for Collaborator |
| :--- | :--- | :--- | :--- |
| **Native `$` Codex skill references** (`skills/list`, `UserInput::skill`, `--skill`, `$` composer autocomplete & chips) | `7168054` (and minor touchpoints in `71a9a95`, `8d6b2f4`, `dd29789`) | **High** — overlaps if upstream is already implementing `$` skill input | Skip `7168054` if implementing skills separately; see conflict notes in Section 3. |
| **`/mcp` server/tool/resource discovery & references** (`mcpServerStatus/list`, `Attachment::Mcp`, `/mcp` picker in composer) | Part of `8d6b2f4` | **High** — overlaps with prompt composer / MCP reference work | `8d6b2f4` mixes **Plan/Goal directives** with **`/mcp` references**. Keep only the Plan/Goal pieces (or drop `/mcp` hunks) if building MCP separately. |
| **Windows CLI startup crash fix** (dynamic `LoadLibraryExW`/`GetProcAddress` for `comctl32.dll!TaskDialogIndirect`) | `74e93df` | **Low** — completely self-contained Windows fix | Fixes `STATUS_ENTRYPOINT_NOT_FOUND` (`0xC0000139`) in manifest-less CLI binaries (`auto-resume.exe`, `m1b-detect.exe`). Safe standalone cherry-pick if not already on `main`. |
| **Local `0.2.1-rc` version bump** | `2abf246` | N/A (local test bump) | Skip when cherry-picking onto `main`. |
| **Initial feasibility proposal (`docs/new-feat-proposal.md`, Chinese)** | `f916bc3` | None (docs only) | Background proposal doc; optional/safe to skip. |

---

## 3. Commit-by-Commit Cherry-Pick Map (`main..new-session`)

Ordered from oldest to newest after `main` (`acdc500`):

1. `74e93df` — `Fix Windows CLI startup crash from static TaskDialogIndirect import`
   - **Category**: Standalone Windows bugfix
   - **Recommendation**: **Optional standalone pick** (independent of new sessions).
2. `2abf246` — `Bump version to 0.2.1-rc on local test branch`
   - **Category**: Local version bump
   - **Recommendation**: **Skip**.
3. `f916bc3` — `Add new-feature feasibility analysis and implementation proposal for 0.2.1-rc+`
   - **Category**: Working doc
   - **Recommendation**: **Skip** (or reference only).
4. `7168054` — `Support native Codex skill references in scheduled prompts`
   - **Category**: `$` SKILL input (out of core new-session scope)
   - **Recommendation**: **Skip** if collaborator is building SKILL support separately.
5. `71a9a95` — `Schedule new Codex sessions and repeat on quota reset`
   - **Category**: **Core New Session (#1)** — SQLite schema, `NewSession` model, `project/list`, `thread/start` + `turn/start`, `every_reset`, CLI `--new-session`, UI `+ New session`.
   - **Recommendation**: **Pick**.
6. `8d6b2f4` — `Add scheduled Plan and Goal directives and MCP references`
   - **Category**: **Mixed** — New Session Plan/Goal directives + `/mcp` references + README updates.
   - **Recommendation**: **Selective pick** — keep the Plan/Goal backend & docs pieces (`collaborationMode/list`, `experimentalFeature/list`, `thread/goal/set`); drop `Attachment::Mcp`, `list_mcp`/`verify_mcp`, and the `/mcp` UI picker if unwanted.
7. `dd29789` — `Refine new-session scheduling and expose recent run results`
   - **Category**: **Core New Session (#2)** — bounded custom project-name-only picker, 3-way `Default | Plan | Goal` segmented control, simplified Goal mode (main prompt, no token budget), `codex app-server proxy` + fallback, graceful `AppServer::drop`, early `thread/name/set`, Windows `\\?\` normalization, recent run receipts & `refresh_threads`.
   - **Recommendation**: **Pick** (paired with `71a9a95` and the Plan/Goal parts of `8d6b2f4`).

### Expected Conflict Seams When Skipping `7168054` (Skills) or `/mcp`
If cherry-picking `71a9a95` + `8d6b2f4` (Plan/Goal) + `dd29789` without `7168054` or `/mcp`, expect localized merge conflicts in these shared spots:
- `src/codex.rs`: `rich_input(...)` and `verify_skills` / `verify_mcp` calls at the top of `run_new_session`.
- `src/service.rs`: `check_sendable` and `AttachmentInput` / `AttachmentView` enum variants (`Skill`, `Mcp`).
- `src/scheduler.rs`: rich-queue check (`uses_rich_queue`) and pre-queue verification in `deliver`.
- `src/main.rs`: `--skill` arg in `ScheduleArgs` and attachment display arms in `list()`.
- `desktop/src/main.rs`: `list_skills` and `list_mcp` Tauri command registrations.
- `desktop/ui/app.js` & `desktop/ui/locales/*.json`: `#composer-menu` handlers (`$` skills and `/mcp`) adjacent to the `/default` / `/plan` / `/goal` slash shortcuts.

---

## 4. Verification Status

- `cargo test --locked`: **80 passed, 0 failed** (including Windows `\\?\` normalization, Goal 4,000-char Unicode boundary, legacy Goal JSON migration, recent receipt dismissal, `every_reset` claim deduplication, and `platform_vtable_loads_without_comctl32_v6_manifest`).
- `cargo test --locked --manifest-path desktop/Cargo.toml`: **18 passed, 0 failed** (1 network release check ignored; includes `windows_task_dialog_resolves_with_tauri_manifest`).
- Portable Windows CLI synthetic end-to-end suite (`existing`, `default`, `plan`, `goal`, `recurring`, `disconnect`, `proxy`, `proxy_preflight`, `proxy_refused`, `proxy_disconnect`): **10/10 PASS**.
- Headless UI regression across `en-US` and `zh-CN` at `100%`, `125%`, and `150%` scaling: **PASS**.
- Real Windows Desktop + CLI testing confirmed scheduled new-session creation, UI layout, project-name-only picker, Plan/Goal modes, and recent run results work as expected.
