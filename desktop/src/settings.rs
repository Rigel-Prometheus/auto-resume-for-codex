//! The settings window (ui/settings.html): every setting, one page per topic, and About
//! with the update check. An ordinary window, opened from the tray popover ("More
//! settings…", About). Closing it only hides it, so text typed last is still saved and it
//! reopens where it was. It reads and saves through the popover's commands, so both always
//! show the same values.

use tauri::{Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub const LABEL: &str = "settings";
/// Fits every page in every language. On macOS the title bar takes some of the height.
const SIZE: (f64, f64) = (632.0, 445.0);

/// The page to show, until the window's own page asks for it.
static PAGE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// True once the page has drawn and called `settings_ready`.
static READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn next_page() -> std::sync::MutexGuard<'static, Option<String>> {
    PAGE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Let the app become active without this window coming forward: it goes behind other
/// apps' windows, still open, until the user turns to it again.
#[cfg(target_os = "macos")]
pub fn keep_behind(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.set_always_on_bottom(true);
        // Answered on the main thread after the change, so it is in place by then.
        let _ = w.is_visible();
    }
}

/// The user turned to the window: an ordinary one again (see `keep_behind`).
#[cfg(target_os = "macos")]
fn bring_back(w: &WebviewWindow) {
    let bouncing = &w.state::<crate::Follow>().bouncing;
    if !bouncing.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = w.set_always_on_bottom(false);
    }
}

/// Open the window on `page` ("general", "about", …), or bring it forward. Async: on
/// Windows, creating a window inside a synchronous command locks up.
#[tauri::command]
pub async fn settings_open(app: tauri::AppHandle, page: Option<String>) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    crate::popover::hide(&app);
    *next_page() = page;
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.emit("settings-page", ());
        if READY.load(Ordering::SeqCst) {
            let _ = w.unminimize();
            let _ = w.show();
            return w.set_focus().map_err(|e| e.to_string());
        }
        return Ok(());
    }
    READY.store(false, Ordering::SeqCst);
    // Shown by the page once it is drawn (`settings_ready`), so it never flashes empty.
    let window = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::App("settings.html".into()))
        .title("auto-resume")
        .inner_size(SIZE.0, SIZE.1)
        .resizable(false)
        .maximizable(false)
        .center()
        .visible(false)
        .theme(crate::theme())
        .build()
        .map_err(|e| e.to_string())?;
    let handle = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let _ = handle.hide();
        }
        #[cfg(target_os = "macos")]
        WindowEvent::Focused(true) => bring_back(&handle),
        WindowEvent::Destroyed => READY.store(false, Ordering::SeqCst),
        _ => {}
    });
    Ok(())
}

/// The page to show; none: stay on the current one.
#[tauri::command]
pub fn settings_page() -> Option<String> {
    next_page().take()
}

/// The page is drawn, in its language: title the window and show it.
#[tauri::command]
pub fn settings_ready(window: WebviewWindow, title: String, show: bool) -> Result<(), String> {
    READY.store(true, std::sync::atomic::Ordering::SeqCst);
    window.set_title(&title).map_err(|e| e.to_string())?;
    if show {
        window.show().and_then(|()| window.set_focus()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Put it away. Everything in it is already saved.
#[cfg(target_os = "macos")]
pub fn close(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.hide();
    }
}

/// The app's key equivalents on macOS (a menu-bar app shows no menu bar): the default
/// menu without Quit and Hide. Cmd+Q in a window would stop the scheduler, and a running
/// new session, without asking; Quit is in the popover.
#[cfg(target_os = "macos")]
pub fn menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, PredefinedMenuItem as Item, Submenu};
    let window = Submenu::with_items(app, "auto-resume", true, &[&Item::close_window(app, None)?])?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &Item::undo(app, None)?,
            &Item::redo(app, None)?,
            &Item::cut(app, None)?,
            &Item::copy(app, None)?,
            &Item::paste(app, None)?,
            &Item::select_all(app, None)?,
        ],
    )?;
    Menu::with_items(app, &[&window, &edit])
}
