# Windows Native Test Report (`win-native-test`)

- **Branch**: `win-native-test` (branched cleanly from `origin/main` @ `9787538`, unmerged)
- **Date**: 2026-11-26
- **Branch Housekeeping Notice**: Please **delete the old `win-smoke` branch** on the remote repository. This fresh `win-native-test` branch supersedes `win-smoke` with a clean history rooted directly on `origin/main` (`9787538`) and contains only native Windows UI/platform fixes using documented OS and CLI APIs.
- **Compliance & Privacy**: Uses exclusively documented public Codex CLI commands (`codex queue`, read-only `codex app-server`), standard read-only Windows UI Automation (`AutomationElementMode_None`), and standard Win32 windowing APIs (`IsIconic`, `SetWindowPos`, `ShowWindow`, `GetForegroundWindow`). All user paths, usernames, chat names, thread IDs, and prompts are omitted.

---

## 1. Environment & Upstream (`9787538`) Verification

```text
Windows version: Windows 11 (NT 10.0.26200.0, x64)
Displays: Dual-monitor setup (1080x1920 portrait + 2560x1440)
WebView2 runtime: 157.0.4341.60
Codex CLI: standalone npm codex-cli 0.171.0 (`codex queue: supported`, via AUTO_RESUME_CODEX)
App process name: ChatGPT.exe (`doctor` app running: true; account type: chatgpt; limits OK)
UIA header detection (`auto-resume detect --explain`): WORKED (#101 text y=58 h=18 toolbar=true candidate=true matches_a_chat=true)
Tests H & I (GUI schedule, edit, + New, sequential delete, per-chat isolation): PASSED
Test I2 (Appearance Dark/Light/System, Language zh-CN/en-US/System, Open at login HKCU\...\Run key): PASSED
Console windows seen at any point: none
```

### Redacted `auto-resume detect --explain` Candidate Table (Case 1)
```text
header candidates (text not shown):
  #17    link      y=6      h=33    toolbar=false candidate=false matches_a_chat=false
  #18    text      y=13     h=0     toolbar=false candidate=false matches_a_chat=false
  #20    button    y=2      h=33    toolbar=false candidate=false matches_a_chat=false
  #22    button    y=4      h=28    toolbar=false candidate=false matches_a_chat=false
  #23    button    y=4      h=28    toolbar=false candidate=false matches_a_chat=false
  #35    button    y=49     h=37    toolbar=false candidate=false matches_a_chat=false
  #49    button    y=50     h=33    toolbar=false candidate=false matches_a_chat=false
  #50    button    y=53     h=29    toolbar=false candidate=false matches_a_chat=false
  #51    button    y=53     h=29    toolbar=false candidate=false matches_a_chat=false
  #101   text      y=58     h=18    toolbar=true  candidate=true  matches_a_chat=true
  #103   button    y=53     h=29    toolbar=true  candidate=false matches_a_chat=false
  #104   button    y=53     h=29    toolbar=true  candidate=false matches_a_chat=false
  #105   button    y=53     h=29    toolbar=true  candidate=false matches_a_chat=false
  #114   button    y=50     h=33    toolbar=false candidate=false matches_a_chat=false
  #200   button    y=0      h=36    toolbar=false candidate=false matches_a_chat=false
  #201   button    y=0      h=35    toolbar=false candidate=false matches_a_chat=false
  #202   button    y=0      h=36    toolbar=false candidate=false matches_a_chat=false
  #203   button    y=0      h=36    toolbar=false candidate=false matches_a_chat=false
```

---

## 2. Native Windows Fixes Included & Verified on `win-native-test`

All 5 Windows issues logged in Issue #4 were fixed on this branch and **re-verified on Windows 11 with great results**:

| Area | Issue Observed on `9787538` | Fix on `win-native-test` | Re-Test Result |
| :--- | :--- | :--- | :--- |
| **Pill hide on minimize/switch & top-left jump** | Minimizing Codex or switching apps left the pill lingering; clicking & closing `×` jumped the pill to the top-left corner for ~2 s before hiding. | Filtered minimized windows (`IsIconic`) in `active_window()`; placed the closed pill via Win32 `SetWindowPos(..., SWP_NOACTIVATE)` so it never steals/latches focus; added ~80 ms live `GetForegroundWindow()` hide check in Rust `start_follower`; hid immediately in `toggle_panel(open=false)` when no live Codex window exists (`src/platform/windows.rs`, `desktop/src/main.rs`). | **Verified — PASSED** |
| **Cross-monitor drag bezel stall** | Dragging Codex across two monitors stalled the pill at the starting monitor's bezel until >50% of Codex crossed over, then snapped. | Added `layout_multi()` choosing the pill's own target monitor and allowing the closed pill to glide smoothly across shared adjacent bezels (`desktop/src/main.rs`, unit-tested). | **Verified — PASSED** |
| **Delayed `Reset position`** | Tray **Reset position** waited 1–2 s (next JS poll) before moving the pill back. | Repositioned immediately on `codex_window()` inside the `reset_position` tray handler (`desktop/src/main.rs`). | **Verified — PASSED** |
| **3–5 s panel chat detection latency** | Every panel open spawned a fresh `codex app-server` and ran UIA sequentially. | Reused a warm read-only `AppServer` (auto-reconnecting on error) and ran `thread/list` + Windows UIA header read in parallel via `std::thread::scope` (`src/service.rs`). | **Verified — PASSED** |
| **`desktop.log` concurrent interleaving & rotation** | Concurrent `diag()` calls interleaved lines; Windows `rename` fails when `desktop.log.old` already exists. | Serialized `diag()` with a `Mutex` and removed existing `desktop.log.old` before renaming (`desktop/src/main.rs`). *(Note: non-ASCII path mojibake when viewing `desktop.log` in Windows PowerShell 5.1 is a PowerShell default ANSI decoding quirk — `Get-Content -Encoding UTF8` displays UTF-8 cleanly.)* | **Verified — PASSED** |

---

## 3. Build & Test Verification (`win-native-test`)

- `cargo test --locked` (root): **55 passed, 0 failed** (52 lib + 3 cli)
- `cargo test --locked --manifest-path desktop\Cargo.toml`: **11 passed, 0 failed** (including `pill_glides_across_adjacent_monitors_without_bezel_stall`)
- `cargo build --locked --release` (root + desktop): **succeeded**

---

## 4. Open Tracked Items (GitHub Issues)

- **Issue #1**: Product scope discussion — standard Codex sessions work cleanly; ChatGPT workspace/task sessions inside the integrated desktop app are not yet exposed by public `codex-cli 0.171.0`.
- **Issue #3**: Remaining UX polish — panel collapse button `×` → `−`.
- **Issue #4**: Full Round 4 Windows bug report (all 5 engineering items addressed and verified in this `win-native-test` branch).
