#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use auto_resume::platform::{self, WindowInfo};
use auto_resume::service::{self, CreatedSchedule, DetectPayload, NewSchedule, ScheduleView, UpdateSchedule};
use auto_resume::store::Store;
use tauri::menu::{CheckMenuItem, MenuBuilder};
use tauri::tray::TrayIconBuilder;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tauri::{
    Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, WebviewWindow, WindowEvent,
};

struct OverlayFocus(Arc<AtomicBool>);


const PILL_W: f64 = 178.0;
const PILL_H: f64 = 36.0;
const PANEL_W: f64 = 380.0;
const PANEL_H: f64 = 700.0;
const MARGIN: f64 = 12.0;
const ANCHOR_KEY: &str = "overlay_anchor";
const DEFAULT_ANCHOR: &str = "top-center";
const ANCHORS: &[(&str, &str)] = &[
    ("top-center", "Top center"),
    ("top-right", "Top right"),
    ("top-left", "Top left"),
    ("bottom-right", "Bottom right"),
    ("bottom-left", "Bottom left"),
    ("above", "Above window"),
];

fn stored_anchor() -> String {
    Store::open()
        .ok()
        .and_then(|s| s.setting(ANCHOR_KEY).ok().flatten())
        .filter(|a| ANCHORS.iter().any(|(id, _)| id == a))
        .unwrap_or_else(|| DEFAULT_ANCHOR.to_string())
}

#[tauri::command]
async fn request_accessibility() -> bool {
    tauri::async_runtime::spawn_blocking(|| platform::current().request_accessibility())
        .await
        .unwrap_or(false)
}

#[tauri::command]
fn ui_log(msg: String) {
    use std::io::Write;
    let path = std::env::var("AUTO_RESUME_UI_LOG")
        .unwrap_or_else(|_| "/tmp/auto-resume-ui.log".to_string());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

#[tauri::command]
fn overlay_anchor() -> String {
    stored_anchor()
}

#[tauri::command]
async fn active_codex_window() -> Option<WindowInfo> {
    tauri::async_runtime::spawn_blocking(|| platform::current().active_window())
        .await
        .ok()
        .flatten()
}

#[tauri::command]
async fn detect_active() -> Result<DetectPayload, String> {
    tauri::async_runtime::spawn_blocking(service::detect_active)
        .await
        .map_err(|e| format!("detect task failed: {e}"))?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn list_schedules() -> Result<Vec<ScheduleView>, String> {
    tauri::async_runtime::spawn_blocking(service::list_schedules)
        .await
        .map_err(|e| format!("list task failed: {e}"))?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn update_schedule(req: UpdateSchedule) -> Result<ScheduleView, String> {
    tauri::async_runtime::spawn_blocking(move || service::update_schedule(&req))
        .await
        .map_err(|e| format!("update task failed: {e}"))?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn cancel_schedule(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || service::cancel_schedule(&id))
        .await
        .map_err(|e| format!("cancel task failed: {e}"))?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn queue_prompt(req: NewSchedule) -> Result<CreatedSchedule, String> {
    tauri::async_runtime::spawn_blocking(move || service::create_schedule(&req))
        .await
        .map_err(|e| format!("queue task failed: {e}"))?
        .map_err(|e| format!("{e:#}"))
}

/// Anchor logical/physical bounds to the right edge of the monitor or Codex.
fn place_at(window: &WebviewWindow, bounds: &WindowInfo, anchor: &str, open: bool) -> Result<(), String> {
    let (w, h) = if open {
        (PANEL_W, PANEL_H)
    } else {
        (PILL_W, PILL_H)
    };
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let (bw, bh) = if bounds.logical {
        (bounds.width as f64, bounds.height as f64)
    } else {
        (bounds.width as f64, bounds.height as f64)
    };
    let logical = bounds.logical;
    let margin = if logical { MARGIN } else { MARGIN * scale };
    let gap = if logical { 8.0 } else { 8.0 * scale };
    let ww = if logical { w } else { w * scale };
    let hh = if logical { h } else { h * scale };
    let bx = bounds.x as f64;
    let by = bounds.y as f64;

    let x = match anchor {
        "top-left" | "bottom-left" => bx + margin,
        "top-center" | "above" => bx + (bw - ww) / 2.0,
        _ => bx + bw - ww - margin,
    };
    let y = match anchor {
        "bottom-right" | "bottom-left" => by + bh - hh - margin,
        "above" => by - hh - gap,
        _ => by + margin,
    };

    if logical {
        // Keep negative coordinates: a secondary display can be left of or
        // above the primary display.
        window
            .set_position(LogicalPosition::new(x, y))
            .map_err(|e| e.to_string())
    } else {
        window
            .set_position(PhysicalPosition::new(x as i32, y as i32))
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn position_overlay(window: WebviewWindow, bounds: WindowInfo, open: bool) -> Result<(), String> {
    place_at(&window, &bounds, &stored_anchor(), open)?;
    window.show().map_err(|e| e.to_string())
}

#[tauri::command]
fn hide_overlay(
    window: WebviewWindow,
    focus: tauri::State<'_, OverlayFocus>,
) -> Result<(), String> {
    // A poll must never hide the window that currently has focus: that is the
    // window receiving the user's click. The JS pointer flag cannot help if the
    // webview never receives pointerdown because the window vanished first.
    if window.is_focused().unwrap_or(false) || focus.0.load(Ordering::Relaxed) {
        ui_log("hide skipped: overlay focused".into());
        return Ok(());
    }
    ui_log("hide executed".into());
    window.hide().map_err(|e| e.to_string())
}

#[tauri::command]
fn toggle_panel(window: WebviewWindow, open: bool, bounds: Option<WindowInfo>) -> Result<(), String> {
    let (w, h) = if open {
        (PANEL_W, PANEL_H)
    } else {
        (PILL_W, PILL_H)
    };
    window
        .set_size(LogicalSize::new(w, h))
        .map_err(|e| e.to_string())?;
    if open {
        let b = bounds.ok_or_else(|| "No active Codex window to anchor to.".to_string())?;
        place_at(&window, &b, &stored_anchor(), true)?;
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
    } else {
        window.hide().map_err(|e| e.to_string())?;
        // The overlay is an accessory app; hiding its last window leaves no
        // key window. Return focus to Codex rather than to Finder/DSH.
        let _ = platform::current().activate_codex();
    }
    Ok(())
}

fn build_menu(
    app: &tauri::AppHandle,
    current: &str,
) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let mut builder = MenuBuilder::new(app)
        .text("open", "Open auto-resume")
        .text("permission", "Grant Accessibility…")
        .separator();
    for (id, label) in ANCHORS {
        let item = CheckMenuItem::with_id(
            app,
            format!("anchor:{id}"),
            *label,
            true,
            *id == current,
            None::<&str>,
        )?;
        builder = builder.item(&item);
    }
    builder
        .separator()
        .text("quit", "Quit auto-resume")
        .build()
}

fn setup_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let anchor = stored_anchor();
    let menu = build_menu(app.handle(), &anchor)?;
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    let tray = TrayIconBuilder::with_id("main")
        .icon(icon)
        .icon_as_template(true)
        .tooltip("auto-resume")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref().to_string();
            if id == "quit" {
                app.exit(0);
                return;
            }
            if id == "open" {
                let _ = app.emit("open-panel", ());
                return;
            }
            if id == "permission" {
                let _ = platform::current().request_accessibility();
                return;
            }
            let Some(anchor) = id.strip_prefix("anchor:") else {
                return;
            };
            match Store::open() {
                Ok(store) => {
                    if let Err(e) = store.set_setting(ANCHOR_KEY, anchor) {
                        eprintln!("[anchor] save failed: {e:#}");
                    }
                }
                Err(e) => eprintln!("[anchor] store open failed: {e:#}"),
            }
            if let Some(tray) = app.tray_by_id("main") {
                if let Ok(menu) = build_menu(app, anchor) {
                    let _ = tray.set_menu(Some(menu));
                }
            }
            let _ = app.emit("overlay-anchor-changed", anchor.to_string());
        })
        .build(app)?;
    // The tray is reference-counted; drop would remove it. Keep it for the app.
    app.manage(tray);
    Ok(())
}

fn start_scheduler() {
    std::thread::Builder::new()
        .name("auto-resume-scheduler".into())
        .spawn(|| {
            if let Err(e) = auto_resume::scheduler::run_loop(30, false) {
                eprintln!("[scheduler] stopped: {e:#}");
            }
        })
        .expect("spawn scheduler thread");
}


#[cfg(target_os = "macos")]
fn acquire_single_instance() -> bool {
    use std::fs::OpenOptions;
    use std::os::unix::io::AsRawFd;
    let dir = auto_resume::platform::current()
        .data_dir()
        .unwrap_or_else(|_| std::env::temp_dir());
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("desktop.lock");
    let Ok(file) = OpenOptions::new().create(true).write(true).open(path) else {
        return true;
    };
    let ok = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    if ok {
        // Keep the descriptor (and therefore the lock) alive for the process.
        std::mem::forget(file);
    }
    ok
}

#[cfg(windows)]
fn acquire_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = "Local\\auto-resume-desktop\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        return true;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return false;
    }
    std::mem::forget(handle);
    true
}

#[cfg(not(any(target_os = "macos", windows)))]
fn acquire_single_instance() -> bool {
    true
}

fn main() {
    if !acquire_single_instance() {
        eprintln!("auto-resume desktop is already running.");
        std::process::exit(0);
    }
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            ui_log,
            overlay_anchor,
            request_accessibility,
            active_codex_window,
            detect_active,
            queue_prompt,
            list_schedules,
            update_schedule,
            cancel_schedule,
            position_overlay,
            hide_overlay,
            toggle_panel
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let focused = Arc::new(AtomicBool::new(false));
            app.manage(OverlayFocus(focused.clone()));
            if let Some(w) = app.get_webview_window("main") {
                let focused = focused.clone();
                w.on_window_event(move |event| {
                    if let WindowEvent::Focused(value) = event {
                        focused.store(*value, Ordering::Relaxed);
                    }
                });
            }
            setup_tray(app)?;
            start_scheduler();
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("run auto-resume desktop");
}
