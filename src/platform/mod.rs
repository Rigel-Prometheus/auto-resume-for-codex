//! The only OS-dependent layer.
//!
//! Business logic (scheduler, queue client, matcher) must not call `cfg!` or
//! shell out to OS tools directly. Add a new OS by implementing [`Platform`]
//! (and [`GuiPlatform`] for the desktop app) and registering it in [`current`]
//! and [`gui`].
//!
//! The command-line tools use only [`current`]. Desktop-only services (dialogs,
//! the overlay window, self-update) are in [`GuiPlatform`], built only with the
//! `gui` feature that the desktop app turns on.

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub mod fallback;
mod codex_id;
mod window_pick;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
mod uia;
#[cfg(windows)]
pub mod windows;
pub mod wsl;

/// How this copy of the desktop app can replace itself with a newer release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfUpdate {
    /// Installed by the setup program: the new setup program upgrades it.
    Installer,
    /// An app bundle this user may update: in place when the bundle is theirs, or
    /// by swapping it within a folder they may write to.
    AppBundle(PathBuf),
}

/// Outcome of requesting a graceful Codex Desktop restart from the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartCodexOutcome {
    Restarted,
    Opened,
    TimedOutWaitingToQuit,
    Unsupported,
    /// Not attempted: a scheduled prompt is being sent or run through Codex right now.
    Busy,
}

/// A frontmost Codex window in screen coordinates. `logical` is true when
/// the platform reports points (macOS Accessibility), false for physical pixels.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub logical: bool,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub enum TitleProbe {
    Available(String),
    Unavailable(String),
}

/// What the header reader may collect. Only text in the top band or
/// inside a toolbar is returned, so message text further down is never read into
/// memory beyond the comparison of its position. The text typed in the message box is
/// read only with `message_box`.
#[derive(Debug, Clone)]
pub struct UiQuery {
    /// Height of the top band, in points/DIPs from the window's top edge.
    pub band: f64,
    /// Skip list subtrees entirely (the sidebar's chat rows).
    pub skip_lists: bool,
    pub max_elements: usize,
    pub max_depth: usize,
    /// Also read the text typed in the message box, met on the way: a walk of its own
    /// (`codex_prompt_box`) would slow this one down.
    pub message_box: bool,
}

/// Where a chat title can be, in the coordinates of `UiText`. Around it are the sidebar
/// (left), and the window's own buttons and offers (right).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct TitleArea {
    /// The main pane's left edge.
    pub left: f64,
    /// The middle of the message box, which Codex centres in the pane: titles start before it.
    pub middle: f64,
    /// Titles start above this.
    pub bottom: f64,
}

impl TitleArea {
    pub fn holds(&self, t: &UiText) -> bool {
        t.x + t.width > self.left && t.x < self.middle && t.y < self.bottom
    }
}

/// One text-bearing element near the top of the Codex window.
#[derive(Debug, Clone, Serialize)]
pub struct UiText {
    pub text: String,
    /// Platform-neutral role: "text", "textfield", "heading", "button", "link", "other".
    pub role: String,
    /// Left edge relative to the window's left, in points/DIPs.
    pub x: f64,
    /// Top edge relative to the window's top, in points/DIPs.
    pub y: f64,
    /// Height in points/DIPs. Off-screen (scrolled-away) elements report ~0.
    pub height: f64,
    /// Width in points/DIPs (~0 off-screen, like `height`).
    pub width: f64,
    /// Inside an element with the toolbar role.
    pub in_toolbar: bool,
    /// Document (pre-order) position, for tie-breaking by reading order.
    pub order: usize,
}

/// The header reader's result for the Codex window.
#[derive(Debug, Clone, Serialize)]
pub enum UiProbe {
    Available {
        window_title: Option<String>,
        /// Title of the web content (the page title).
        page_title: Option<String>,
        texts: Vec<UiText>,
        /// Whether a visible multiline composer input was present in the window
        /// (read-only role/geometry check).
        has_composer: bool,
        title_area: Option<TitleArea>,
        /// The message box's text, if asked for and found; None: not read.
        prompt_box: Option<PromptBox>,
        /// Visible button/popup labels near the composer (matched in memory only,
        /// never stored or logged).
        composer_controls: Vec<String>,
        /// Other names there, of elements that are no button or popup (matched in memory
        /// only, as whole names of a project or a WSL distro).
        composer_names: Vec<String>,
        visited: usize,
        millis: u64,
        /// What the walk came across, for the log: counts and roles, never any text.
        note: String,
    },
    Unavailable(String),
    /// The window's accessibility tree is still being built (Chromium builds it only once
    /// asked, and again after a long idle spell): ask again shortly.
    Loading,
}

/// What Codex's message box holds. Read only when the panel opens or its button is
/// clicked; the text goes to the panel and is never logged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "text", rename_all = "snake_case")]
pub enum PromptBox {
    Text(String),
    /// Nothing typed. Codex's gray suggestion counts as nothing: it isn't readable until
    /// Tab accepts it.
    Empty,
    /// The window can't be read (yet), or shows no message box.
    Unreadable,
    /// Not implemented on this platform.
    Unsupported,
}

/// Strip line-ending differences, non-breaking spaces, and invisible/placeholder characters
/// from message-box text. Shared by the platform readers so both `value` and child `lines`
/// follow the same emptiness rule.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn clean_prompt_text(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\u{a0}', " ")
        // Stand-ins for embedded objects, and characters that show nothing.
        .replace(['\u{fffc}', '\u{200b}', '\u{feff}'], "")
        .trim()
        .to_owned()
}

/// The message box's text from the two places it can be read: the box's own `value`, or
/// the texts inside it (`lines`, one per paragraph) should the value stop giving it.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn prompt_box(value: Option<&str>, lines: &[String]) -> PromptBox {
    let text = value
        .map(clean_prompt_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| clean_prompt_text(&lines.join("\n")));
    if text.is_empty() {
        PromptBox::Empty
    } else {
        PromptBox::Text(text)
    }
}

/// A keep-awake assertion. `ensure(None)` releases it.
pub trait KeepAwake: Send {
    fn ensure(&mut self, until: Option<DateTime<Utc>>) -> Result<bool>;
    fn stop(&mut self);
}

/// OS services used by both the command-line tool and the desktop app. Keep
/// this the only place that knows about process names, Accessibility/Windows
/// APIs, power management, and path roots. Desktop-only services are in
/// [`GuiPlatform`].
pub trait Platform: Send + Sync {
    fn name(&self) -> &'static str;
    fn app_running(&self) -> bool;
    fn app_process_names(&self) -> Vec<String>;
    fn focused_window_title(&self) -> TitleProbe;
    /// Whether the window title can name the chat. Codex shows only the static app
    /// name on every platform, so detection goes straight to the accessibility header.
    fn title_names_chat(&self) -> bool {
        false
    }
    /// Read text near the top of Codex's focused window through the OS
    /// accessibility API (read-only). See [`UiQuery`].
    fn focused_window_ui(&self, _query: &UiQuery) -> UiProbe {
        UiProbe::Unavailable("reading the chat header is not implemented on this platform yet".into())
    }
    /// Read the text typed in the message box of Codex's window, through the same API.
    fn codex_prompt_box(&self) -> PromptBox {
        PromptBox::Unsupported
    }
    /// Whether `codex_prompt_box` is implemented here.
    fn reads_prompt_box(&self) -> bool {
        false
    }
    /// The frontmost Codex window, or None when Codex is not the active app.
    fn active_window(&self) -> Option<WindowInfo>;
    /// Codex's current window even while another app is in front (e.g. this
    /// overlay, right after the user clicked it). For keeping the overlay on
    /// Codex as it moves; whether to show the overlay still goes by
    /// `active_window`. Read-only, like `active_window`.
    fn codex_window(&self) -> Option<WindowInfo> {
        self.active_window()
    }
    /// Whether the desktop app is set to open at login (opt-in from its tray popover).
    fn login_item_enabled(&self) -> bool {
        false
    }
    /// Turn opening at login on (running `exe`) or off, with the platform's
    /// documented per-user mechanism; no admin rights, nothing system-wide.
    fn set_login_item(&self, on: bool, _exe: &Path) -> Result<()> {
        if on {
            bail!("opening at login is not supported on this platform");
        }
        Ok(())
    }
    /// Hand `link` (from [`wake_chat`]) to the Codex app without bringing it to the
    /// front. `false` = Codex isn't running, or not provided on this platform.
    fn open_codex_link(&self, _link: &str) -> Result<bool> {
        Ok(false)
    }
    fn keep_awake(&self) -> Box<dyn KeepAwake>;
    fn data_dir(&self) -> Result<PathBuf>;
    /// The user's home folder, for showing paths shortened with `~`.
    fn home_dir(&self) -> Option<PathBuf>;
    /// Real Codex executable. Windows must reject `.cmd`/`.bat`/`.ps1` shims.
    fn codex_executable(&self) -> Result<PathBuf>;

    /// OpenAI's command that installs the Codex CLI, for the panel to show when there is
    /// none. Only where the desktop app's own copy can't be used instead. Never run here.
    fn codex_install_command(&self) -> Option<&'static str> {
        None
    }
    // Future: schedule_wake, window_bounds, open_app, accessibility_status.
}

/// Ask the running Codex app to load a chat that has a queued prompt. Codex unloads
/// chats not used for a while and runs a queue only in a loaded chat, so without this
/// the prompt waits until the user opens the chat. The link is not documented by
/// OpenAI; if Codex stops knowing it, the prompt waits in the queue as before.
/// `false` = not asked (Codex closed, unsupported platform, or not a chat ID).
pub fn wake_chat(thread_id: &str) -> Result<bool> {
    match wake_link(thread_id) {
        Some(link) => current().open_codex_link(&link),
        None => Ok(false),
    }
}

/// Only a real chat ID goes into the link, never other text.
fn wake_link(thread_id: &str) -> Option<String> {
    let id = uuid::Uuid::parse_str(thread_id).ok()?;
    Some(format!("codex://threads/wake/{id}"))
}

/// OS services only the desktop app uses: its overlay window, dialogs, single
/// instance and self-update. Behind the `gui` feature, so command-line builds
/// never link them (Windows: the About dialog needs a newer comctl32.dll than a
/// console program loads, and would stop the program from starting).
#[cfg(feature = "gui")]
pub trait GuiPlatform: Platform {
    /// Ask the OS for accessibility permission. UI must call this explicitly;
    /// polling never prompts.
    fn request_accessibility(&self) -> bool {
        false
    }
    /// Bring the Codex app/window back after an overlay closes.
    fn activate_codex(&self) -> bool {
        false
    }
    /// Gracefully quit and relaunch Codex Desktop (or launch it if closed).
    /// Never force-kills the app if it refuses to exit within the timeout.
    fn restart_codex(&self) -> Result<RestartCodexOutcome> {
        Ok(RestartCodexOutcome::Unsupported)
    }
    /// Whether `restart_codex` is implemented here (otherwise the panel doesn't offer it).
    fn can_restart_codex(&self) -> bool {
        false
    }
    /// Seconds since the user's last keyboard or mouse input (read-only), if the
    /// platform can tell.
    fn user_idle_secs(&self) -> Option<f64> {
        None
    }
    /// Whether Codex is the frontmost app right now (read-only).
    fn codex_is_frontmost(&self) -> bool {
        false
    }
    /// Make this app active for `away`, then give focus back to Codex. Codex lists a
    /// session made outside it when its window becomes active again, so this shows
    /// one that just finished without a restart. Only when Codex is in front;
    /// `false` = not done (not in front, refused, or not provided here).
    /// `own_window`: this app's window, for platforms that need it.
    fn bounce_codex_focus(&self, _own_window: isize, _away: std::time::Duration) -> bool {
        false
    }
    /// When the running Codex app was launched, if the platform can tell. The panel
    /// stops asking for a restart once Codex has been started after a session was made.
    fn codex_launched_at(&self) -> Option<DateTime<Utc>> {
        None
    }
    /// How Codex's window was last recognised, for the desktop log (no paths or
    /// other personal data). `None` where there is nothing to say.
    fn codex_match_note(&self) -> Option<String> {
        None
    }
    /// Atomically position, size, and show the closed pill without activating it
    /// (Win32 `SetWindowPos` + `SWP_NOACTIVATE`). Returns `true` when handled natively.
    fn place_overlay_noactivate(
        &self,
        _raw_hwnd: isize,
        _x: i32,
        _y: i32,
        _w: i32,
        _h: i32,
    ) -> bool {
        false
    }
    /// Move and resize a window of this app in one step (Win32 `SetWindowPos`), so
    /// it never shows at its new size in its old place; nothing else changes (not
    /// shown, not activated, same z-order). `false` = not handled here.
    fn set_window_bounds(&self, _raw_hwnd: isize, _x: i32, _y: i32, _w: i32, _h: i32) -> bool {
        false
    }
    /// Let a window of this app (`ns_window`: its NSWindow pointer) show on every
    /// Space, a full-screen app's included, so the pill stays with Codex there.
    /// `false` = not handled here.
    fn show_on_all_spaces(&self, _ns_window: *mut std::ffi::c_void) -> bool {
        false
    }
    /// Show a window of this app (`ns_window`: its NSWindow pointer) without giving
    /// it the keyboard. Main thread only. `false` = not handled here.
    fn show_without_focus(&self, _ns_window: *mut std::ffi::c_void) -> bool {
        false
    }
    /// Make a window of this app (`ns_window`: its NSWindow pointer) a floating
    /// panel that can take keyboard focus without activating the app. Only such
    /// a panel may show on another app's full-screen Space. Call once, before
    /// `show_on_all_spaces`. `false` = not handled here.
    fn make_overlay_panel(&self, _ns_window: *mut std::ffi::c_void) -> bool {
        false
    }
    /// Hide the overlay window natively (Win32 `ShowWindow(SW_HIDE)`).
    fn hide_overlay_native(&self, _raw_hwnd: isize) -> bool {
        false
    }
    /// Show a window hidden by `hide_overlay_native`, without taking focus.
    /// Needed because the toolkit's own show() doesn't know about a native hide
    /// and does nothing. `false` = not handled here.
    fn show_overlay_native(&self, _raw_hwnd: isize) -> bool {
        false
    }
    /// True when the overlay's own native window currently holds OS foreground focus.
    fn is_own_window_foreground(&self, _raw_hwnd: isize) -> bool {
        false
    }
    /// Whether an Accessibility grant this host needs is missing right now.
    fn accessibility_permission_needed(&self) -> bool {
        false
    }
    /// Acquire the GUI's single-instance lock (CLI unaffected).
    fn acquire_single_instance(&self) -> bool {
        true
    }
    /// A native About dialog with the app's own icon: `heading` in large type,
    /// `body` below, two buttons. `Some(true)` when the first (`ok`) is chosen;
    /// `None` = not provided here (the GUI then uses its generic dialog).
    fn about_dialog(&self, _heading: &str, _body: &str, _ok: &str, _cancel: &str) -> Option<bool> {
        None
    }
    /// Whether this user may write to `path` (a folder), asked of the system without
    /// writing anything: a test file inside an app bundle would itself be a change
    /// that macOS's App Management protection guards.
    fn can_write(&self, _path: &Path) -> bool {
        false
    }
    /// How the desktop app running from `exe` can update itself. `None`: it can't
    /// (the portable zip, a bare executable), so the release page is offered.
    fn self_update(&self, _exe: &Path) -> Option<SelfUpdate> {
        None
    }
    /// The end of the release file name that updates this system's app.
    fn self_update_asset_suffix(&self) -> Option<&'static str> {
        None
    }
    /// Install `package`, downloaded into `work` and already checked against the
    /// SHA-256 GitHub publishes. On success the new version is starting; the caller
    /// quits.
    fn install_self_update(&self, _how: &SelfUpdate, _package: &Path, _work: &Path) -> Result<()> {
        bail!("updating in place is not supported on this system")
    }
    /// Tell the user, in a native dialog where there is no console, why a second
    /// copy of the GUI is not starting.
    fn tell_already_running(&self, _text: &str) {}
}

pub const CODEX_ENV: &str = "AUTO_RESUME_CODEX";

/// Whether "auto refresh" (`bounce_codex_focus`) is on until the user chooses. On
/// macOS and Windows Codex lists a session made outside it when its window becomes
/// active again (Windows since late 2026), so it is on; Linux has no desktop app yet.
pub const FOCUS_REFRESH_DEFAULT: bool = cfg!(any(target_os = "macos", windows));

/// Is this path a shell shim that cannot safely carry a multi-line argv?
pub fn is_script_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let e = e.to_ascii_lowercase();
            e == "cmd" || e == "bat" || e == "ps1"
        })
        .unwrap_or(false)
}

/// Script shims that may sit next to (or instead of) a real executable on PATH.
const SHIM_NAMES: [&str; 3] = ["codex.cmd", "codex.bat", "codex.ps1"];

/// Child processes spawned from the GUI (Windows `windows` subsystem) would
/// otherwise each open a console window. No effect on other platforms.
pub fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub(crate) fn resolve_codex(exe_name: &str, allow_script: bool) -> Result<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    // Explorer launches do not necessarily include tool-manager directories.
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local);
            // The first is where OpenAI's installer puts `codex`; looked up here too because
            // a running program doesn't see the PATH entry the installer adds.
            for rel in ["Programs\\OpenAI\\Codex\\bin", "Programs\\codex", "Microsoft\\WindowsApps", "pnpm"] {
                dirs.push(base.join(rel));
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let base = PathBuf::from(home);
            for rel in [".local\\bin", ".bun\\bin", ".volta\\bin", ".cargo\\bin"] {
                dirs.push(base.join(rel));
            }
        }
        if let Some(programs) = std::env::var_os("ProgramFiles") {
            dirs.push(PathBuf::from(programs).join("Codex"));
        }
    }
    // Finder/LaunchServices launches do not inherit the shell PATH.
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            // `~/.local/bin` is where the standalone installer puts the `codex`
            // command; the rest are npm/global managers and user-local bins.
            // Codex's own folder (~/.codex, CODEX_HOME) is never searched; the
            // desktop app's copy comes last (below). Keep this in step with the
            // README.
            for rel in [
                ".local/bin",
                "bin",
                ".npm-global/bin",
                "Library/pnpm",
                ".bun/bin",
                ".volta/bin",
                ".asdf/shims",
                ".local/share/mise/shims",
                ".fnm/aliases/default/bin",
                ".nix-profile/bin",
            ] {
                dirs.push(home.join(rel));
            }
            // nvm does not use a stable directory; add each installed node.
            if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
                for entry in entries.flatten() {
                    dirs.push(entry.path().join("bin"));
                }
            }
        }
        for d in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/opt/local/bin",
            "/nix/var/nix/profiles/default/bin",
        ] {
            dirs.push(PathBuf::from(d));
        }
        // Last, so an installed CLI always wins: the copy inside the desktop app,
        // for people who never installed one. Its place is not documented by
        // OpenAI and may move with an app update.
        const BUNDLED: [&str; 2] = [
            "Applications/ChatGPT.app/Contents/Resources/codex-cli/bin",
            "Applications/ChatGPT.app/Contents/Resources", // before September 2026
        ];
        let home = std::env::var_os("HOME").map(PathBuf::from);
        for rel in BUNDLED {
            dirs.push(Path::new("/").join(rel));
            dirs.extend(home.as_ref().map(|h| h.join(rel)));
        }
    }
    // Desktop-file launches do not necessarily inherit the shell PATH either.
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            // `~/.local/bin` is where the standalone installer puts the `codex`
            // command; the rest are npm/global managers and user-local bins.
            // Codex's own folder (~/.codex, CODEX_HOME) is never searched; the
            // desktop app's copy comes last (below). Keep this in step with the
            // README.
            for rel in [
                ".local/bin",
                "bin",
                ".npm-global/bin",
                ".local/share/pnpm",
                ".bun/bin",
                ".volta/bin",
                ".asdf/shims",
                ".local/share/mise/shims",
                ".nix-profile/bin",
            ] {
                dirs.push(home.join(rel));
            }
            if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
                for entry in entries.flatten() {
                    dirs.push(entry.path().join("bin"));
                }
            }
        }
        for d in ["/usr/local/bin", "/usr/bin", "/nix/var/nix/profiles/default/bin"] {
            dirs.push(PathBuf::from(d));
        }
        // Last, as on macOS: the copy the desktop app's package ships.
        dirs.push(PathBuf::from("/usr/lib/chatgpt/resources"));
    }
    let path = std::env::join_paths(dirs).ok();
    let chosen = std::env::var_os(CODEX_ENV)
        .filter(|v| !v.to_string_lossy().trim().is_empty())
        .or_else(chosen_codex);
    resolve_codex_in(
        chosen.as_deref(),
        path.as_deref(),
        exe_name,
        allow_script,
    )
}

/// The `codex` chosen in the panel or with `auto-resume config`, while it is there: one
/// that was removed doesn't get in the way of an installed one.
fn chosen_codex() -> Option<std::ffi::OsString> {
    let path = crate::store::Store::open().ok()?.codex_path()?;
    Path::new(&path).is_file().then(|| path.into())
}

/// Testable core of [`resolve_codex`]: the override and PATH are parameters.
fn resolve_codex_in(
    override_path: Option<&OsStr>,
    path_var: Option<&OsStr>,
    exe_name: &str,
    allow_script: bool,
) -> Result<PathBuf> {
    if let Some(v) = override_path.filter(|v| !v.to_string_lossy().trim().is_empty()) {
        let p = PathBuf::from(v);
        if !allow_script && is_script_shim(&p) {
            if let Some(exe) = p.parent().and_then(|d| npm_native_codex(d, exe_name)) {
                return Ok(exe);
            }
            bail!(
                "{} points to a script shim ({}). Point it to a real codex executable \
                 (codex.exe); shims cannot pass a multi-line message safely.",
                CODEX_ENV,
                p.display()
            );
        }
        if !p.is_file() {
            bail!("{} does not exist: {}", CODEX_ENV, p.display());
        }
        return Ok(p);
    }
    let dirs: Vec<PathBuf> = path_var.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    if let Some(p) = dirs.iter().map(|d| d.join(exe_name)).find(|p| p.is_file()) {
        return Ok(p);
    }
    if !allow_script {
        let shim = dirs
            .iter()
            .flat_map(|d| SHIM_NAMES.iter().map(move |n| d.join(n)))
            .find(|p| p.is_file());
        if let Some(shim) = shim {
            // An npm install: the shim only starts Node, which starts the native
            // codex.exe shipped in the package. Use that executable directly.
            if let Some(exe) = shim.parent().and_then(|d| npm_native_codex(d, exe_name)) {
                return Ok(exe);
            }
            bail!(
                "found only {} on PATH, which can't pass a multi-line prompt safely, and not the \
                 codex.exe it starts. Reinstall with `npm install -g @openai/codex@latest`, or set \
                 {} to the full path of a real {}.",
                shim.display(),
                CODEX_ENV,
                exe_name
            );
        }
    }
    bail!("`{exe_name}` not found on PATH; install the Codex CLI or set {CODEX_ENV}")
}

/// The native executable inside a global npm install of `@openai/codex` whose
/// shim sits in `prefix` (e.g. `%APPDATA%\npm`). The layout follows the package's
/// public npm launcher (`bin/codex.js`, open source): the platform package
/// `@openai/codex-win32-<arch>` holds `vendor/<target>/bin/codex.exe`, found next
/// to the main package or nested in it, else the main package's own `vendor`.
fn npm_native_codex(prefix: &Path, exe_name: &str) -> Option<PathBuf> {
    let (pkg, target) = if cfg!(target_arch = "aarch64") {
        ("codex-win32-arm64", "aarch64-pc-windows-msvc")
    } else {
        ("codex-win32-x64", "x86_64-pc-windows-msvc")
    };
    let modules = prefix.join("node_modules").join("@openai");
    let main = modules.join("codex");
    [
        main.join("node_modules").join("@openai").join(pkg),
        modules.join(pkg),
        main.clone(),
    ]
    .into_iter()
    .map(|root| root.join("vendor").join(target).join("bin").join(exe_name))
    .find(|p| p.is_file())
}

/// This system's OS services shared by the command-line tool and the desktop app.
pub fn current() -> &'static dyn Platform {
    #[cfg(target_os = "macos")]
    {
        static P: macos::MacPlatform = macos::MacPlatform;
        &P
    }
    #[cfg(windows)]
    {
        static P: windows::WindowsPlatform = windows::WindowsPlatform;
        &P
    }
    #[cfg(target_os = "linux")]
    {
        static P: linux::LinuxPlatform = linux::LinuxPlatform;
        &P
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        static P: fallback::FallbackPlatform = fallback::FallbackPlatform;
        &P
    }
}

/// This system's OS services including the desktop-only ones.
#[cfg(feature = "gui")]
pub fn gui() -> &'static dyn GuiPlatform {
    #[cfg(target_os = "macos")]
    {
        static P: macos::MacPlatform = macos::MacPlatform;
        &P
    }
    #[cfg(windows)]
    {
        static P: windows::WindowsPlatform = windows::WindowsPlatform;
        &P
    }
    #[cfg(target_os = "linux")]
    {
        static P: linux::LinuxPlatform = linux::LinuxPlatform;
        &P
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        static P: fallback::FallbackPlatform = fallback::FallbackPlatform;
        &P
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command-line tools reach the OS layer only through `current()`. This
    /// keeps its table of methods in the test program, which (like the command-line
    /// tools) has no Windows manifest: it must still start.
    #[test]
    fn the_message_box_has_two_sources() {
        let text = |s: &str| PromptBox::Text(s.into());
        let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // The value wins; the texts inside stand in when it says nothing.
        assert_eq!(prompt_box(Some("Run the tests\r\nthen commit\n"), &[]), text("Run the tests\nthen commit"));
        assert_eq!(prompt_box(None, &lines(&["Run the tests", "then commit"])), text("Run the tests\nthen commit"));
        assert_eq!(prompt_box(Some("\n"), &lines(&["Run\u{a0}the tests"])), text("Run the tests"));
        // Empty, or only a suggestion (its value is a lone line break, with no texts).
        assert_eq!(prompt_box(Some("\n"), &[]), PromptBox::Empty);
        assert_eq!(prompt_box(None, &lines(&["", "\u{200b}"])), PromptBox::Empty);
        assert_eq!(prompt_box(Some("\u{fffc}"), &[]), PromptBox::Empty);
        // Placeholder-only value falls back to child paragraph texts.
        assert_eq!(prompt_box(Some("\u{fffc}\u{200b}"), &lines(&["Run tests"])), text("Run tests"));
        // What the panel receives.
        let json = serde_json::to_string(&text("Hi")).unwrap();
        assert_eq!(json, r#"{"state":"text","text":"Hi"}"#);
    }

    #[test]
    fn the_shared_platform_is_available_without_the_gui() {
        assert!(!current().name().is_empty());
    }

    #[test]
    fn only_a_chat_id_becomes_a_wake_link() {
        assert_eq!(
            wake_link("01A23326-4205-70e0-ac44-f3824a731860").as_deref(),
            Some("codex://threads/wake/01a23326-4205-70e0-ac44-f3824a731860")
        );
        for other in ["", "My chat", "../settings", "01a23326-4205-70e0-ac44-f3824a731860/x", "a?b=c"] {
            assert_eq!(wake_link(other), None, "{other}");
        }
    }

    #[test]
    fn rejects_script_shims() {
        assert!(is_script_shim(Path::new("codex.cmd")));
        assert!(is_script_shim(Path::new("codex.PS1")));
        assert!(!is_script_shim(Path::new("codex.exe")));
        assert!(!is_script_shim(Path::new("codex")));
    }

    fn path_of(dirs: &[&Path]) -> std::ffi::OsString {
        std::env::join_paths(dirs).unwrap()
    }

    #[test]
    fn empty_override_falls_back_to_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("codex"), "").unwrap();
        let path = path_of(&[dir.path()]);
        let got = resolve_codex_in(Some(std::ffi::OsStr::new("")), Some(&path), "codex", true).unwrap();
        assert_eq!(got, dir.path().join("codex"));
    }

    #[test]
    fn strict_lookup_finds_exe_and_names_a_shim_only_install() {
        let shim_dir = tempfile::tempdir().unwrap();
        std::fs::write(shim_dir.path().join("codex.cmd"), "").unwrap();
        let path = path_of(&[shim_dir.path()]);
        let err = resolve_codex_in(None, Some(&path), "codex.exe", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("codex.cmd") && err.contains(CODEX_ENV), "{err}");

        let exe_dir = tempfile::tempdir().unwrap();
        std::fs::write(exe_dir.path().join("codex.exe"), "").unwrap();
        let path = path_of(&[shim_dir.path(), exe_dir.path()]);
        assert_eq!(
            resolve_codex_in(None, Some(&path), "codex.exe", false).unwrap(),
            exe_dir.path().join("codex.exe")
        );
    }

    #[test]
    fn npm_shim_resolves_to_the_packaged_codex_exe() {
        let target = if cfg!(target_arch = "aarch64") {
            ("codex-win32-arm64", "aarch64-pc-windows-msvc")
        } else {
            ("codex-win32-x64", "x86_64-pc-windows-msvc")
        };
        // Nested (npm global) and hoisted platform-package layouts.
        for nested in [true, false] {
            let prefix = tempfile::tempdir().unwrap();
            std::fs::write(prefix.path().join("codex.cmd"), "").unwrap();
            let modules = prefix.path().join("node_modules").join("@openai");
            let root = if nested {
                modules.join("codex").join("node_modules").join("@openai").join(target.0)
            } else {
                modules.join(target.0)
            };
            let bin = root.join("vendor").join(target.1).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("codex.exe"), "").unwrap();
            let path = path_of(&[prefix.path()]);
            assert_eq!(
                resolve_codex_in(None, Some(&path), "codex.exe", false).unwrap(),
                bin.join("codex.exe")
            );
        }
    }

    #[test]
    fn plain_lookup_finds_codex_or_reports_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("codex"), "").unwrap();
        let path = path_of(&[dir.path()]);
        assert_eq!(
            resolve_codex_in(None, Some(&path), "codex", true).unwrap(),
            dir.path().join("codex")
        );
        let empty = tempfile::tempdir().unwrap();
        let path = path_of(&[empty.path()]);
        let err = resolve_codex_in(None, Some(&path), "codex", true).unwrap_err().to_string();
        assert!(err.contains("not found"), "{err}");
    }

    #[test]
    fn override_must_exist_and_not_be_a_shim_when_strict() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("codex.cmd");
        std::fs::write(&shim, "").unwrap();
        assert!(resolve_codex_in(Some(shim.as_os_str()), None, "codex.exe", false).is_err());
        let missing = dir.path().join("nope.exe");
        assert!(resolve_codex_in(Some(missing.as_os_str()), None, "codex.exe", false).is_err());
        let exe = dir.path().join("codex.exe");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(resolve_codex_in(Some(exe.as_os_str()), None, "codex.exe", false).unwrap(), exe);
    }
}
