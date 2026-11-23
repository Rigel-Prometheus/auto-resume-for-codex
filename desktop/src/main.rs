#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use auto_resume::platform::{self, WindowInfo};
use auto_resume::service::{self, CreatedSchedule, DetectPayload, NewSchedule};
use auto_resume::store::Store;
use tauri::menu::{CheckMenuItem, MenuBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, WebviewWindow};

const PILL_W: f64 = 178.0;
const PILL_H: f64 = 36.0;
const PANEL_W: f64 = 380.0;
const PANEL_H: f64 = 600.0;
const MARGIN: f64 = 12.0;
const ANCHOR_KEY: &str = "overlay_anchor";
const DEFAULT_ANCHOR: &str = "top-right";
const ANCHORS: &[(&str, &str)] = &[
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
        "above" => bx + (bw - ww) / 2.0,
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
fn position_overlay(
    window: WebviewWindow,
    bounds: WindowInfo,
    anchor: String,
    open: bool,
) -> Result<(), String> {
    place_at(&window, &bounds, &anchor, open)?;
    window.show().map_err(|e| e.to_string())
}

#[tauri::command]
fn hide_overlay(window: WebviewWindow) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

#[tauri::command]
fn toggle_panel(
    window: WebviewWindow,
    open: bool,
    bounds: Option<WindowInfo>,
    anchor: String,
) -> Result<(), String> {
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
        place_at(&window, &b, &anchor, true)?;
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
    } else {
        window.hide().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn build_menu(
    app: &tauri::AppHandle,
    current: &str,
) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let mut builder = MenuBuilder::new(app)
        .text("open", "Open auto-resume")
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
            let Some(anchor) = id.strip_prefix("anchor:") else {
                return;
            };
            if let Ok(store) = Store::open() {
                let _ = store.set_setting(ANCHOR_KEY, anchor);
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

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            overlay_anchor,
            active_codex_window,
            detect_active,
            queue_prompt,
            position_overlay,
            hide_overlay,
            toggle_panel
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            setup_tray(app)?;
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.hide();
            }
            start_scheduler();
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("run auto-resume desktop");
}
