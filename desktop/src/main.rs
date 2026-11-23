#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use auto_resume::service::{self, CreatedSchedule, DetectPayload, NewSchedule};
use tauri::{LogicalSize, Manager, PhysicalPosition, WebviewWindow};

const PILL_W: f64 = 178.0;
const PILL_H: f64 = 36.0;
const PANEL_W: f64 = 380.0;
const PANEL_H: f64 = 600.0;
const MARGIN: f64 = 12.0;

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

fn resize_and_place(window: &WebviewWindow, width: f64, height: f64) -> Result<(), String> {
    window
        .set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())?;
    let monitor = window
        .current_monitor()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no current monitor".to_string())?;
    let screen = monitor.size();
    let origin = monitor.position();
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let margin = (MARGIN * scale) as i32;
    let physical_w = (width * scale).round() as i32;
    let x = origin.x + screen.width as i32 - physical_w - margin;
    let y = origin.y + margin;
    let x = x.max(origin.x + margin);
    window
        .set_position(PhysicalPosition::new(x, y))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn toggle_panel(window: WebviewWindow, open: bool) -> Result<(), String> {
    let (w, h) = if open {
        (PANEL_W, PANEL_H)
    } else {
        (PILL_W, PILL_H)
    };
    resize_and_place(&window, w, h)?;
    if open {
        window.set_focus().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn place_pill(window: &WebviewWindow) {
    let _ = resize_and_place(window, PILL_W, PILL_H);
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
            detect_active,
            queue_prompt,
            toggle_panel
        ])
        .setup(|app| {
            if let Some(w) = app.get_webview_window("main") {
                place_pill(&w);
            }
            // The GUI owns a scheduler so a schedule created here actually
            // fires without a separate `auto-resume run` terminal.
            start_scheduler();
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("run auto-resume desktop");
}
