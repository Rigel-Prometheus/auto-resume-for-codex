//! The tray popover: what the tray icon opens instead of a menu. Settings apply at
//! once; actions run here. It is its own small window ("popover", ui/popover.html)
//! placed by the tray icon: under it on macOS (menu bar), over it on Windows (taskbar
//! at the bottom) or wherever the icon's screen edge is. It hides when it loses
//! focus, as a menu would. It holds the settings used most; the settings window
//! (settings.rs) has them all.

use crate::{apply_theme, reset_position, stored_locale, stored_theme, LOCALES, LOCALE_KEY, THEME_KEY};
use auto_resume::platform;
use auto_resume::store::{FollowUp, Store};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
use tauri::{Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub const LABEL: &str = "popover";
/// The card's width; must match .pop in ui/popover.css.
const CARD_W: f64 = 304.0;
/// Transparent room around the card for its shadow; must match --pop-pad in
/// ui/popover.css.
const PAD: f64 = 16.0;
/// Gap between the tray icon and the card.
const GAP: f64 = 4.0;
/// A click on the icon right after a hide is the click that hid it (by taking
/// the focus away): it must not reopen the popover.
const REOPEN_GUARD: Duration = Duration::from_millis(350);
/// A click right after the popover opened is the second click of a double-click
/// (Windows users often double-click tray icons): it must not close it again.
const CLOSE_GUARD: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Placement {
    /// The tray icon's last known rectangle, physical pixels: (x, y, w, h).
    icon: Option<(f64, f64, f64, f64)>,
    /// The card's height reported by the page, logical pixels.
    card_h: f64,
    hidden_at: Option<Instant>,
    shown_at: Option<Instant>,
}

static PLACE: Mutex<Option<Placement>> = Mutex::new(None);

fn with_place<T>(f: impl FnOnce(&mut Placement) -> T) -> T {
    let mut guard = PLACE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(|| Placement { card_h: 420.0, ..Default::default() }))
}

/// Create the (hidden) window. Called once at start-up.
pub fn create(app: &tauri::App) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("popover.html".into()))
        .title("auto-resume")
        .inner_size(CARD_W + 2.0 * PAD, 420.0 + 2.0 * PAD)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        .accept_first_mouse(true)
        .visible_on_all_workspaces(true)
        .build()?;
    let handle = app.handle().clone();
    window.on_window_event(move |event| {
        if let WindowEvent::Focused(false) = event {
            if !PICKING.load(std::sync::atomic::Ordering::SeqCst) {
                hide(&handle);
            }
        }
    });
    Ok(())
}

fn window(app: &tauri::AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
}

/// Whether the popover is showing.
pub fn is_open(app: &tauri::AppHandle) -> bool {
    window(app).is_some_and(|w| w.is_visible().unwrap_or(false))
}

pub fn hide(app: &tauri::AppHandle) {
    if let Some(w) = window(app) {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
            with_place(|p| p.hidden_at = Some(Instant::now()));
            // The page goes back to its main view now, so it has its height (and
            // the window its size) before it is shown again.
            let _ = w.emit("popover-hidden", ());
        }
    }
}

/// The tray icon was clicked: open the popover, or close it if it is open.
pub fn on_tray_event(app: &tauri::AppHandle, event: TrayIconEvent) {
    let TrayIconEvent::Click { rect, button, button_state: MouseButtonState::Up, .. } = event else { return };
    if !matches!(button, MouseButton::Left | MouseButton::Right) {
        return;
    }
    let Some(w) = window(app) else { return };
    // Closing the popover now would hide the folder picker with it (see PICKING).
    if PICKING.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if w.is_visible().unwrap_or(false) {
        if !with_place(|p| p.shown_at.is_some_and(|t| t.elapsed() < CLOSE_GUARD)) {
            hide(app);
        }
        return;
    }
    if with_place(|p| p.hidden_at.is_some_and(|t| t.elapsed() < REOPEN_GUARD)) {
        return;
    }
    // Physical already on both systems; the scale only matters if that changes.
    let scale = w.scale_factor().unwrap_or(1.0);
    let pos = rect.position.to_physical::<f64>(scale);
    let size = rect.size.to_physical::<f64>(scale);
    with_place(|p| p.icon = Some((pos.x, pos.y, size.width, size.height)));
    // The page refreshes what it shows (settings can change elsewhere, e.g. the
    // login item in System Settings) and reports its height.
    let _ = w.emit("popover-opened", ());
    place(app, &w);
    with_place(|p| p.shown_at = Some(Instant::now()));
    let _ = w.show();
    let _ = w.set_focus();
}

/// Size and place the window by the icon: centred on it, kept on the icon's
/// screen, on the side of the icon that faces the screen's middle.
fn place(app: &tauri::AppHandle, w: &WebviewWindow) {
    let (icon, card_h) = with_place(|p| (p.icon, p.card_h));
    let Some((ix, iy, iw, ih)) = icon else { return };
    let (cx, cy) = (ix + iw / 2.0, iy + ih / 2.0);
    let monitor = app
        .monitor_from_point(cx, cy)
        .ok()
        .flatten()
        .or_else(|| w.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else { return };
    let s = monitor.scale_factor();
    let area = monitor.work_area();
    let (ax, ay) = (area.position.x as f64, area.position.y as f64);
    let (aw, ah) = (area.size.width as f64, area.size.height as f64);
    let (w_px, h_px, pad) = ((CARD_W + 2.0 * PAD) * s, (card_h + 2.0 * PAD) * s, PAD * s);
    let (x, y) = spot((ix, iy, iw, ih), (ax, ay, aw, ah), (w_px, h_px), pad, GAP * s);
    // Windows: both in one step. Apart, the card shows for a moment at its new size
    // in its old place (a flash, e.g. when an ⓘ note opens and the card grows).
    #[cfg(windows)]
    if let Ok(hwnd) = w.hwnd() {
        let (px, py) = (x.round() as i32, y.round() as i32);
        if platform::gui().set_window_bounds(hwnd.0 as isize, px, py, w_px.round() as i32, h_px.round() as i32) {
            return;
        }
    }
    // Size first, then move: macOS keeps a window's bottom edge when it resizes, so
    // a resize after the move would push the card off the icon.
    let size = PhysicalSize::new(w_px.round() as u32, h_px.round() as u32);
    let _ = w.set_size(size);
    let _ = w.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
    // Windows rescales a window that lands on a screen with another scale; size it
    // again there (a resize keeps the top-left corner on Windows).
    #[cfg(windows)]
    let _ = w.set_size(size);
}

/// The window's top-left corner, all in physical pixels. The card sits `pad`
/// inside the window; the card (not the shadow room) is kept inside `area`.
fn spot(icon: (f64, f64, f64, f64), area: (f64, f64, f64, f64), win: (f64, f64), pad: f64, gap: f64) -> (f64, f64) {
    let (ix, iy, iw, ih) = icon;
    let (ax, ay, aw, ah) = area;
    let (w, h) = win;
    let clamp = |v: f64, lo: f64, hi: f64| if hi < lo { lo } else { v.clamp(lo, hi) };
    let (cx, cy) = (ix + iw / 2.0, iy + ih / 2.0);
    // A taskbar on the left or right: the card opens sideways, level with the icon.
    let side = iy + ih > ay && iy < ay + ah && (ix + iw <= ax + 1.0 || ix >= ax + aw - 1.0);
    if side {
        let x = if cx < ax + aw / 2.0 { ax + gap - pad } else { ax + aw - gap - w + pad };
        let y = clamp(cy - h / 2.0, ay - pad, ay + ah - h + pad);
        return (x, y);
    }
    let x = clamp(cx - w / 2.0, ax - pad + gap, ax + aw - w + pad - gap);
    let y = if cy < ay + ah / 2.0 {
        // Below the icon (menu bar, top taskbar).
        (iy + ih).max(ay) + gap - pad
    } else {
        // Above it (bottom taskbar).
        iy.min(ay + ah) - gap - h + pad
    };
    (x, y)
}

/// The page's card height (logical pixels): resize and keep it by the icon.
#[tauri::command]
pub fn popover_resize(app: tauri::AppHandle, height: f64) {
    if !height.is_finite() || height < 40.0 {
        return;
    }
    with_place(|p| p.card_h = height.min(900.0));
    if let Some(w) = window(&app) {
        place(&app, &w);
    }
}

#[derive(serde::Serialize)]
pub struct PopoverState {
    version: String,
    license: &'static str,
    theme: String,
    locale: String,
    /// (tag, name in its own language)
    languages: Vec<(&'static str, &'static str)>,
    autostart: bool,
    focus_refresh: bool,
    /// Offer to restart Codex after a session in WSL (shown while WSL is in use).
    restart_prompt_wsl: bool,
    /// Start with the text in Codex's message box; None where it can't be read.
    prompt_box: Option<bool>,
    /// The panel's starting prompt for an open chat; empty: the built-in one.
    default_prompt: String,
    /// The base folder for sessions with no project, "~" for the home folder.
    projectless_root: String,
    projectless_default: bool,
    /// Minutes a queued prompt gets to start, and how often Codex is then asked again.
    start_wait: i64,
    start_retries: i64,
    /// "empty" (Codex reports where it stopped) or "continue"
    follow_up: &'static str,
    needs_accessibility: bool,
    sessions_running: bool,
    /// Whether chats in WSL are looked for; None without WSL (no switch to show).
    wsl_chats: Option<bool>,
}

/// Off the main thread: the store can wait on a lock (up to its busy timeout).
#[tauri::command]
pub async fn popover_state() -> Result<PopoverState, String> {
    tauri::async_runtime::spawn_blocking(state).await.map_err(|e| e.to_string())
}

fn state() -> PopoverState {
    let store = Store::open().ok();
    PopoverState {
        version: auto_resume::version_label(),
        license: auto_resume::LICENSE_LINE,
        theme: stored_theme(),
        locale: stored_locale(),
        languages: LOCALES.to_vec(),
        autostart: platform::gui().login_item_enabled(),
        focus_refresh: store.as_ref().map_or(platform::FOCUS_REFRESH_DEFAULT, |s| s.focus_refresh()),
        restart_prompt_wsl: store.as_ref().is_none_or(|s| s.restart_prompt_wsl()),
        prompt_box: platform::current()
            .reads_prompt_box()
            .then(|| store.as_ref().is_none_or(|s| s.prompt_box())),
        default_prompt: store.as_ref().and_then(|s| s.default_prompt()).unwrap_or_default(),
        projectless_root: auto_resume::service::projectless_root()
            .map(|p| home_short(&p.to_string_lossy()))
            .unwrap_or_default(),
        projectless_default: store.as_ref().is_none_or(|s| s.projectless_root().is_none()),
        start_wait: store.as_ref().map_or(5, |s| s.start_wait_minutes()),
        start_retries: store.as_ref().map_or(1, |s| s.start_retries()),
        follow_up: store.as_ref().map(|s| s.follow_up()).unwrap_or(FollowUp::Empty).as_str(),
        needs_accessibility: platform::gui().accessibility_permission_needed(),
        sessions_running: auto_resume::codex::standalone_sessions_running() > 0,
        // The choice in effect: AUTO_RESUME_WSL_DISTRO wins over the saved one.
        wsl_chats: auto_resume::wsl::installed()
            .then(|| auto_resume::wsl::configured().is_none_or(|b| b.is_wsl())),
    }
}

/// `path` with the home folder shown as "~".
fn home_short(path: &str) -> String {
    match platform::current().home_dir() {
        Some(home) => {
            let home = home.to_string_lossy();
            match path.strip_prefix(home.as_ref()) {
                Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("~{rest}"),
                _ => path.to_owned(),
            }
        }
        None => path.to_owned(),
    }
}

/// Change one setting. Keys: theme (auto/light/dark), locale (auto or a tag),
/// autostart, focus_refresh, prompt_box and restart_prompt_wsl (true/false), default_prompt (text, empty for the
/// built-in one), follow_up (empty/continue), start_wait (minutes), start_retries,
/// projectless_root (a folder, or empty for the default),
/// wsl_chats (true/false; one distro only is a command-line setting, `wsl-distro`).
#[tauri::command]
pub async fn popover_set(app: tauri::AppHandle, key: String, value: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || set(&app, &key, &value))
        .await
        .map_err(|e| e.to_string())?
}

/// The popover and the settings window read the settings again.
fn saved(app: &tauri::AppHandle) {
    let _ = app.emit("settings-saved", ());
}

fn set(app: &tauri::AppHandle, key: &str, value: &str) -> Result<(), String> {
    let store = || Store::open().map_err(|e| format!("{e:#}"));
    match key {
        "theme" => {
            if !matches!(value, "auto" | "light" | "dark") {
                return Err(format!("unknown theme {value}"));
            }
            store()?.set_setting(THEME_KEY, value).map_err(|e| format!("{e:#}"))?;
            apply_theme(app);
        }
        "locale" => {
            if value != "auto" && !LOCALES.iter().any(|(id, _)| *id == value) {
                return Err(format!("unknown language {value}"));
            }
            store()?.set_setting(LOCALE_KEY, value).map_err(|e| format!("{e:#}"))?;
            let _ = app.emit("locale-changed", value.to_string());
        }
        "autostart" => {
            let exe = std::env::current_exe().map_err(|e| format!("no executable path: {e}"))?;
            platform::gui().set_login_item(value == "true", &exe).map_err(|e| format!("{e:#}"))?;
        }
        "focus_refresh" => {
            store()?.set_focus_refresh(value == "true").map_err(|e| format!("{e:#}"))?;
        }
        "prompt_box" => {
            store()?.set_prompt_box(value == "true").map_err(|e| format!("{e:#}"))?;
        }
        "restart_prompt_wsl" => {
            store()?.set_restart_prompt_wsl(value == "true").map_err(|e| format!("{e:#}"))?;
        }
        "default_prompt" => {
            store()?.set_default_prompt(value).map_err(|e| format!("{e:#}"))?;
            let _ = app.emit("default-prompt-changed", value.trim().to_string());
        }
        "follow_up" => {
            let next = if value == "continue" { FollowUp::Continue } else { FollowUp::Empty };
            store()?.set_follow_up(next).map_err(|e| format!("{e:#}"))?;
        }
        "start_wait" | "start_retries" => {
            let n: i64 = value.parse().map_err(|_| format!("not a number: {value}"))?;
            let store = store()?;
            if key == "start_wait" { store.set_start_wait_minutes(n) } else { store.set_start_retries(n) }
                .map_err(|e| format!("{e:#}"))?;
        }
        "wsl_chats" => {
            let value = if value == "true" { "" } else { "native" };
            store()?.set_wsl_distro(value).map_err(|e| format!("{e:#}"))?;
            auto_resume::wsl::clear_active();
            let _ = app.emit("settings-changed", value);
        }
        "projectless_root" => {
            let value = value.trim();
            if !value.is_empty() {
                auto_resume::service::check_projectless_root(value).map_err(|e| format!("{e:#}"))?;
            }
            store()?.set_projectless_root(value).map_err(|e| format!("{e:#}"))?;
        }
        _ => return Err(format!("unknown setting {key}")),
    }
    saved(app);
    Ok(())
}

/// What ↻ found: {"status": "latest" | "failed" | "busy" (an install is running)}, or
/// {"status": "newer", "offer": …} for the popover's update view.
#[tauri::command]
pub async fn popover_check_updates() -> Result<serde_json::Value, String> {
    if crate::update::offering() {
        return Ok(serde_json::json!({ "status": "busy" }));
    }
    let found = tauri::async_runtime::spawn_blocking(crate::update::check)
        .await
        .map_err(|e| e.to_string())?;
    Ok(match found {
        crate::update::Check::Latest => serde_json::json!({ "status": "latest" }),
        crate::update::Check::Failed => serde_json::json!({ "status": "failed" }),
        crate::update::Check::Newer(release) => {
            serde_json::json!({ "status": "newer", "offer": crate::update::show(release) })
        }
    })
}

/// The update view's buttons: "install" (the popover closes; dialogs may follow),
/// "download" or "page" (opens GitHub in the browser).
#[tauri::command]
pub fn popover_update(app: tauri::AppHandle, action: String) -> Result<(), String> {
    if matches!(action.as_str(), "install" | "download" | "page") {
        hide(&app);
    }
    crate::update::act(&app, &action)
}

/// The folder picker is open: the popover stays (losing the focus to the picker
/// doesn't hide it). Hiding it would leave this menu-bar app with no window, so
/// macOS would make it inactive, and a folder picker hides itself then while still
/// waiting for an answer: the next one would be refused.
static PICKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The system folder picker for the no-project folder, over the window that asks. A
/// choice is saved at once; the page shows it when this returns.
#[tauri::command]
pub async fn popover_pick_projectless(app: tauri::AppHandle, window: WebviewWindow) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    use tauri_plugin_dialog::DialogExt;
    if PICKING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let handle = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = handle.dialog().file();
        if let Some(dir) = auto_resume::service::projectless_picker_start() {
            dialog = dialog.set_directory(dir);
        }
        dialog.blocking_pick_folder().and_then(|f| f.into_path().ok())
    })
    .await;
    PICKING.store(false, Ordering::SeqCst);
    let _ = window.set_focus();
    let Some(path) = picked.map_err(|e| format!("folder picker failed: {e}"))? else { return Ok(()) };
    let path = path.to_string_lossy().into_owned();
    tauri::async_runtime::spawn_blocking(move || {
        auto_resume::service::check_projectless_root(&path).map_err(|e| format!("{e:#}"))?;
        Store::open().and_then(|s| s.set_projectless_root(&path)).map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())??;
    saved(&app);
    Ok(())
}

/// reset_position, permission, website, repository, hide, quit (answers "running" instead
/// of quitting while a new session runs inside this app), quit_anyway,
/// (the no-project folder: `popover_pick_projectless`).
#[tauri::command]
pub fn popover_action(app: tauri::AppHandle, action: String) -> Result<&'static str, String> {
    match action.as_str() {
        "hide" => hide(&app),
        "reset_position" => {
            hide(&app);
            reset_position(&app);
        }
        "permission" => {
            hide(&app);
            let _ = platform::gui().request_accessibility();
        }
        "website" | "repository" => {
            use tauri_plugin_opener::OpenerExt;
            hide(&app);
            // The user's browser opens it; the app itself loads nothing.
            let page = if action == "website" { auto_resume::WEBSITE } else { auto_resume::REPOSITORY };
            let _ = app.opener().open_url(page, None::<&str>);
        }
        "quit" => {
            if auto_resume::codex::standalone_sessions_running() > 0 {
                return Ok("running");
            }
            app.exit(0);
        }
        "quit_anyway" => app.exit(0),
        _ => return Err(format!("unknown action {action}")),
    }
    Ok("done")
}

#[cfg(test)]
mod tests {
    use super::spot;

    // A 1440x900 screen at scale 2 with a 25pt menu bar: physical pixels.
    const MAC_AREA: (f64, f64, f64, f64) = (0.0, 50.0, 2880.0, 1750.0);
    const WIN: (f64, f64) = (672.0, 900.0);
    const PAD: f64 = 32.0;
    const GAP: f64 = 8.0;

    #[test]
    fn under_a_menu_bar_icon_and_on_screen() {
        let icon = (2600.0, 0.0, 44.0, 50.0);
        let (x, y) = spot(icon, MAC_AREA, WIN, PAD, GAP);
        assert_eq!(y + PAD, 50.0 + GAP, "card top just under the menu bar");
        assert!(x + WIN.0 - PAD <= 2880.0 - GAP, "card's right edge on screen");
        // Mid-bar icon: centred on it.
        let (x, _) = spot((1400.0, 0.0, 44.0, 50.0), MAC_AREA, WIN, PAD, GAP);
        assert_eq!(x + WIN.0 / 2.0, 1422.0);
    }

    #[test]
    fn over_a_bottom_taskbar_icon() {
        // 1920x1080 at 100%, taskbar 48 px at the bottom.
        let area = (0.0, 0.0, 1920.0, 1032.0);
        let icon = (1700.0, 1040.0, 32.0, 40.0);
        let (x, y) = spot(icon, area, (336.0, 450.0), 16.0, 4.0);
        assert_eq!(y + 450.0 - 16.0, 1032.0 - 4.0, "card bottom just over the taskbar");
        assert!(x + 336.0 - 16.0 <= 1920.0 - 4.0);
    }

    #[test]
    fn beside_a_side_taskbar_icon() {
        // Taskbar on the left: the work area starts at x=60.
        let area = (60.0, 0.0, 1860.0, 1080.0);
        let icon = (14.0, 900.0, 32.0, 32.0);
        let (x, y) = spot(icon, area, (336.0, 450.0), 16.0, 4.0);
        assert_eq!(x + 16.0, 64.0);
        assert!(y + 450.0 - 16.0 <= 1080.0);
    }
}
