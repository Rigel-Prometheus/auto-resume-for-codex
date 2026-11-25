#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use auto_resume::platform::{self, WindowInfo};
use auto_resume::service::{self, CreatedSchedule, DetectPayload, NewSchedule, ScheduleView, UpdateSchedule};
use auto_resume::store::Store;
use tauri::menu::{CheckMenuItem, MenuBuilder, SubmenuBuilder};
use tauri::tray::TrayIconBuilder;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tauri::{
    Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow,
    WindowEvent,
};

struct OverlayFocus(Arc<AtomicBool>);
/// Current panel content height (logical px), set by the UI to fit its content.
struct PanelHeight(Mutex<f64>);
/// The pill's width (logical px): it grows with its content, e.g. a countdown.
struct PillWidth(Mutex<f64>);
/// The pill's saved drag offset from its home (see OFFSET_KEY).
struct PillHome(Mutex<(f64, f64)>);
/// Tray labels from the UI's locale file (key -> text); English defaults until set.
struct TrayLabels(Mutex<HashMap<String, String>>);


/// The pill's width until the UI reports its content width (`resize_pill`).
const PILL_W: f64 = 178.0;
const PILL_MIN_W: f64 = 72.0;
const PILL_MAX_W: f64 = 360.0;
const PILL_H: f64 = 36.0;
const PANEL_W: f64 = 380.0;
/// Initial panel height; the UI then sets the height that fits its content.
const PANEL_H: f64 = 260.0;
/// Room around the panel card and the pill for their shadows (the window is
/// transparent). Must match --pad / --pill-pad in ui/style.css.
const PAD: f64 = 24.0;
const PILL_PAD: f64 = 8.0;
const LOCALE_KEY: &str = "ui_locale";
const LOCALES: &[(&str, &str)] = &[("en-US", "English (US)"), ("zh-CN", "简体中文")];
/// The UI's translations, embedded so the UI never loads anything itself.
const LOCALE_FILES: &[(&str, &str)] = &[
    ("en-US", include_str!("../ui/locales/en-US.json")),
    ("zh-CN", include_str!("../ui/locales/zh-CN.json")),
];
const MARGIN: f64 = 12.0;
/// The pill's home is the centre of Codex's title bar; dragging stores a fixed
/// offset (logical px, "dx,dy") from there, so the pill follows the window.
const OFFSET_KEY: &str = "overlay_offset";

fn stored_locale() -> String {
    Store::open()
        .ok()
        .and_then(|s| s.setting(LOCALE_KEY).ok().flatten())
        .filter(|l| l == "auto" || LOCALES.iter().any(|(id, _)| id == l))
        .unwrap_or_else(|| "auto".to_string())
}

fn label(app: &tauri::AppHandle, key: &str, fallback: &str) -> String {
    app.try_state::<TrayLabels>()
        .and_then(|l| l.0.lock().ok().and_then(|m| m.get(key).cloned()))
        .unwrap_or_else(|| fallback.to_string())
}

fn stored_offset() -> (f64, f64) {
    Store::open()
        .ok()
        .and_then(|s| s.setting(OFFSET_KEY).ok().flatten())
        .and_then(|v| {
            let (x, y) = v.split_once(',')?;
            Some((x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?))
        })
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .unwrap_or((0.0, 0.0))
}

fn save_offset(offset: (f64, f64)) {
    match Store::open() {
        Ok(store) => {
            if let Err(e) = store.set_setting(OFFSET_KEY, &format!("{:.0},{:.0}", offset.0, offset.1)) {
                eprintln!("[settings] save failed: {e:#}");
            }
        }
        Err(e) => eprintln!("[settings] store open failed: {e:#}"),
    }
}

#[tauri::command]
fn ui_log(msg: String) {
    use std::io::Write;
    // Debug aid only: off unless AUTO_RESUME_UI_LOG names a file.
    let Some(path) = std::env::var_os("AUTO_RESUME_UI_LOG").map(std::path::PathBuf::from) else {
        return;
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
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
async fn reset_info() -> Result<service::ResetInfo, String> {
    tauri::async_runtime::spawn_blocking(service::reset_info)
        .await
        .map_err(|e| format!("reset task failed: {e}"))?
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

/// A monitor's usable area (menu bar / taskbar excluded) in the same units as
/// the Codex bounds, plus that monitor's scale factor.
struct Area {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    scale: f64,
}

/// The monitor that contains the centre of the Codex window (else the nearest
/// one, else the overlay's current monitor).
fn area_for(window: &WebviewWindow, bounds: &WindowInfo) -> Option<Area> {
    let cx = bounds.x as f64 + bounds.width as f64 / 2.0;
    let cy = bounds.y as f64 + bounds.height as f64 / 2.0;
    let mut monitors = window.available_monitors().unwrap_or_default();
    if monitors.is_empty() {
        monitors.extend(window.current_monitor().ok().flatten());
    }
    let areas: Vec<Area> = monitors
        .iter()
        .map(|m| {
            let s = m.scale_factor();
            let wa = m.work_area();
            // macOS reports points (logical); Windows reports physical pixels.
            let k = if bounds.logical { s } else { 1.0 };
            Area {
                x: wa.position.x as f64 / k,
                y: wa.position.y as f64 / k,
                w: wa.size.width as f64 / k,
                h: wa.size.height as f64 / k,
                scale: s,
            }
        })
        .collect();
    let dist = |a: &Area| {
        let dx = (a.x - cx).max(0.0).max(cx - (a.x + a.w));
        let dy = (a.y - cy).max(0.0).max(cy - (a.y + a.h));
        dx * dx + dy * dy
    };
    areas
        .into_iter()
        .min_by(|a, b| dist(a).partial_cmp(&dist(b)).unwrap_or(std::cmp::Ordering::Equal))
}

/// A window rectangle in the Codex bounds' units, plus that unit's size.
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    unit: f64,
}

/// Where the pill and (when open) the panel go, as visible boxes without their
/// shadow margins, plus the drag offset actually in effect after clamping.
struct Boxes {
    pill: Rect,
    panel: Option<Rect>,
    offset: (f64, f64),
}

/// The pill sits at its home (the centre of Codex's title bar) moved by the drag
/// `offset`, kept inside the Codex window and on its monitor. The panel opens from
/// the pill: centred on it, downward in the upper half of the screen, else upward.
fn boxes(
    window: &WebviewWindow,
    bounds: &WindowInfo,
    offset: (f64, f64),
    pill_w: f64,
    panel_h: Option<f64>,
) -> Result<Boxes, String> {
    let area = area_for(window, bounds);
    // Physical bounds (Windows) are converted with the scale of Codex's own
    // monitor, not the overlay's, so mixed-DPI setups place correctly.
    let scale = match &area {
        Some(a) => a.scale,
        None => window.scale_factor().map_err(|e| e.to_string())?,
    };
    let unit = if bounds.logical { 1.0 } else { scale };
    let codex = (bounds.x as f64, bounds.y as f64, bounds.width as f64, bounds.height as f64);
    Ok(layout(area.as_ref(), unit, codex, offset, pill_w, panel_h))
}

/// `boxes` without the window lookups: `codex` is the Codex window (x, y, w, h)
/// and `area` its monitor's usable area, both in the bounds' units.
fn layout(
    area: Option<&Area>,
    unit: f64,
    codex: (f64, f64, f64, f64),
    offset: (f64, f64),
    pill_w: f64,
    panel_h: Option<f64>,
) -> Boxes {
    let margin = MARGIN * unit;
    let (bx, by, bw, bh) = codex;
    // A small screen gets a shorter panel; the panel scrolls inside.
    let fit = |w: f64, h: f64| match area {
        Some(a) => (
            w.min(a.w - 2.0 * margin).max(PILL_MIN_W * unit),
            h.min(a.h - 2.0 * margin).max(PILL_H * unit),
        ),
        None => (w, h),
    };
    // Negative coordinates stay valid: a secondary display can be left of or
    // above the primary one. Only the monitor's own edges clamp.
    let on_screen = |x: f64, y: f64, w: f64, h: f64| match area {
        Some(a) => (
            x.clamp(a.x + margin, (a.x + a.w - w - margin).max(a.x + margin)),
            y.clamp(a.y + margin, (a.y + a.h - h - margin).max(a.y + margin)),
        ),
        None => (x, y),
    };
    let (w, h) = fit(pill_w * unit, PILL_H * unit);
    let (hx, hy) = (bx + (bw - w) / 2.0, by + margin);
    let x = (hx + offset.0 * unit).clamp(bx, (bx + bw - w).max(bx));
    let y = (hy + offset.1 * unit).clamp(by, (by + bh - h).max(by));
    let (x, y) = on_screen(x, y, w, h);
    let panel = panel_h.map(|ph| {
        let (pw, ph) = fit(PANEL_W * unit, ph * unit);
        let mid = match area {
            Some(a) => a.y + a.h / 2.0,
            None => by + bh / 2.0,
        };
        let py = if y + h / 2.0 <= mid { y } else { y + h - ph };
        let (px, py) = on_screen(x + (w - pw) / 2.0, py, pw, ph);
        Rect { x: px, y: py, w: pw, h: ph, unit }
    });
    Boxes {
        pill: Rect { x, y, w, h, unit },
        panel,
        offset: ((x - hx) / unit, (y - hy) / unit),
    }
}

/// The window for a visible box: `pad` (logical) beyond it on every side for its shadow.
fn padded(r: &Rect, pad: f64) -> Rect {
    let p = pad * r.unit;
    Rect { x: r.x - p, y: r.y - p, w: r.w + 2.0 * p, h: r.h + 2.0 * p, unit: r.unit }
}

fn apply(window: &WebviewWindow, r: &Rect, logical: bool) -> Result<(), String> {
    // Position first, then size: resizing first can trip a DPI change on the
    // old monitor (Windows round-2 finding W2-4).
    if logical {
        window.set_position(LogicalPosition::new(r.x, r.y)).map_err(|e| e.to_string())?;
        window.set_size(LogicalSize::new(r.w, r.h)).map_err(|e| e.to_string())
    } else {
        window
            .set_position(PhysicalPosition::new(r.x.round() as i32, r.y.round() as i32))
            .map_err(|e| e.to_string())?;
        window
            .set_size(PhysicalSize::new(r.w.round() as u32, r.h.round() as u32))
            .map_err(|e| e.to_string())
    }
}

/// Size and place the overlay relative to the Codex window.
fn place_at(
    window: &WebviewWindow,
    bounds: &WindowInfo,
    open: bool,
    height: f64,
    pill_w: f64,
    offset: (f64, f64),
) -> Result<(), String> {
    let b = boxes(window, bounds, offset, pill_w, open.then_some(height))?;
    let r = match &b.panel {
        Some(panel) => padded(panel, PAD),
        None => padded(&b.pill, PILL_PAD),
    };
    apply(window, &r, bounds.logical)
}

fn current_height(state: &tauri::State<'_, PanelHeight>) -> f64 {
    state.0.lock().map(|h| *h).unwrap_or(PANEL_H)
}

fn current_pill_w(state: &tauri::State<'_, PillWidth>) -> f64 {
    state.0.lock().map(|w| *w).unwrap_or(PILL_W)
}

fn current_offset(state: &tauri::State<'_, PillHome>) -> (f64, f64) {
    state.0.lock().map(|o| *o).unwrap_or((0.0, 0.0))
}

#[tauri::command]
fn position_overlay(
    window: WebviewWindow,
    height: tauri::State<'_, PanelHeight>,
    pill_w: tauri::State<'_, PillWidth>,
    home: tauri::State<'_, PillHome>,
    bounds: WindowInfo,
    open: bool,
) -> Result<(), String> {
    place_at(&window, &bounds, open, current_height(&height), current_pill_w(&pill_w), current_offset(&home))?;
    window.show().map_err(|e| e.to_string())
}

/// Fit the open panel to its content height (logical px).
#[tauri::command]
fn resize_panel(
    window: WebviewWindow,
    state: tauri::State<'_, PanelHeight>,
    pill_w: tauri::State<'_, PillWidth>,
    home: tauri::State<'_, PillHome>,
    bounds: WindowInfo,
    height: f64,
) -> Result<(), String> {
    let height = height.clamp(120.0, 900.0);
    if let Ok(mut h) = state.0.lock() {
        *h = height;
    }
    place_at(&window, &bounds, true, height, current_pill_w(&pill_w), current_offset(&home))
}

/// Fit the pill's window to the pill's content width (logical px); re-place the
/// closed pill now when its Codex window is known.
#[tauri::command]
fn resize_pill(
    window: WebviewWindow,
    state: tauri::State<'_, PillWidth>,
    home: tauri::State<'_, PillHome>,
    bounds: Option<WindowInfo>,
    width: f64,
) -> Result<(), String> {
    let width = width.clamp(PILL_MIN_W, PILL_MAX_W);
    if let Ok(mut w) = state.0.lock() {
        *w = width;
    }
    match bounds {
        Some(b) => place_at(&window, &b, false, 0.0, width, current_offset(&home)),
        None => Ok(()),
    }
}

/// Move the pill while it is dragged: `dx`/`dy` (logical px) since the drag
/// started. On `done` the resulting offset from its home is kept and saved.
#[tauri::command]
fn drag_pill(
    window: WebviewWindow,
    pill_w: tauri::State<'_, PillWidth>,
    home: tauri::State<'_, PillHome>,
    bounds: WindowInfo,
    dx: f64,
    dy: f64,
    done: bool,
) -> Result<(), String> {
    let base = current_offset(&home);
    let b = boxes(&window, &bounds, (base.0 + dx, base.1 + dy), current_pill_w(&pill_w), None)?;
    apply(&window, &padded(&b.pill, PILL_PAD), bounds.logical)?;
    if done {
        if let Ok(mut o) = home.0.lock() {
            *o = b.offset;
        }
        save_offset(b.offset);
    }
    Ok(())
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

/// Where the pill sits inside the open panel's window (logical px), so the UI can
/// morph one into the other in place.
#[derive(serde::Serialize)]
struct PillOffset {
    x: f64,
    y: f64,
}

#[tauri::command]
fn toggle_panel(
    window: WebviewWindow,
    state: tauri::State<'_, PanelHeight>,
    pill_state: tauri::State<'_, PillWidth>,
    home: tauri::State<'_, PillHome>,
    open: bool,
    bounds: Option<WindowInfo>,
    height: Option<f64>,
) -> Result<Option<PillOffset>, String> {
    if !open {
        // Back to the pill in place (the UI has already morphed the card into it);
        // without a Codex window to anchor to, hide instead.
        match bounds {
            Some(b) => place_at(&window, &b, false, 0.0, current_pill_w(&pill_state), current_offset(&home))?,
            None => window.hide().map_err(|e| e.to_string())?,
        }
        // The overlay is an accessory app: give focus back to Codex rather than
        // leaving no key window (macOS would otherwise activate Finder).
        let _ = platform::current().activate_codex();
        return Ok(None);
    }
    let b = bounds.ok_or_else(|| "No active Codex window to anchor to.".to_string())?;
    let h = height.unwrap_or_else(|| current_height(&state)).clamp(120.0, 900.0);
    if let Ok(mut s) = state.0.lock() {
        *s = h;
    }
    let pill_w = current_pill_w(&pill_state);
    let placed = boxes(&window, &b, current_offset(&home), pill_w, Some(h))?;
    let pill = placed.pill;
    let panel = padded(placed.panel.as_ref().ok_or("no panel box")?, PAD);
    let (pw, ph) = (panel.w / panel.unit, panel.h / panel.unit);
    apply(&window, &panel, b.logical)?;
    window.show().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())?;
    let u = panel.unit;
    Ok(Some(PillOffset {
        x: ((pill.x - panel.x) / u).clamp(0.0, (pw - pill_w).max(0.0)),
        y: ((pill.y - panel.y) / u).clamp(0.0, (ph - PILL_H).max(0.0)),
    }))
}

#[tauri::command]
fn ui_locale() -> String {
    stored_locale()
}

/// One locale file's JSON text (see ui/locales/README.md).
#[tauri::command]
fn locale_strings(tag: String) -> Result<&'static str, String> {
    LOCALE_FILES
        .iter()
        .find(|(t, _)| *t == tag)
        .map(|(_, text)| *text)
        .ok_or_else(|| format!("no locale {tag}"))
}

/// Tray labels from the UI's locale file; rebuilds the tray menu.
#[tauri::command]
fn set_tray_labels(app: tauri::AppHandle, labels: HashMap<String, String>) {
    if let Some(state) = app.try_state::<TrayLabels>() {
        if let Ok(mut m) = state.0.lock() {
            *m = labels;
        }
    }
    refresh_menu(&app);
}

fn refresh_menu(app: &tauri::AppHandle) {
    if let Some(tray) = app.tray_by_id("main") {
        if let Ok(menu) = build_menu(app) {
            let _ = tray.set_menu(Some(menu));
        }
    }
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some("auto-resume"));
    }
}

fn build_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let mut builder = MenuBuilder::new(app).text("open", label(app, "tray.open", "Open auto-resume"));
    if platform::current().accessibility_permission_needed() {
        builder = builder.text("permission", label(app, "tray.permission", "Grant Accessibility…"));
    }
    let locale = stored_locale();
    let mut language = SubmenuBuilder::new(app, label(app, "tray.language", "Language"));
    let auto = CheckMenuItem::with_id(
        app,
        "lang:auto",
        label(app, "tray.language.auto", "System"),
        true,
        locale == "auto",
        None::<&str>,
    )?;
    language = language.item(&auto);
    for (id, name) in LOCALES {
        // Each language is listed in its own language.
        let item = CheckMenuItem::with_id(app, format!("lang:{id}"), *name, true, locale == *id, None::<&str>)?;
        language = language.item(&item);
    }
    builder
        .separator()
        .text("reset_position", label(app, "tray.reset_position", "Reset position"))
        .item(&language.build()?)
        .separator()
        .text("quit", label(app, "tray.quit", "Quit auto-resume"))
        .build()
}

fn setup_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let menu = build_menu(app.handle())?;
    // macOS: a black-on-transparent template glyph that the menu bar recolours
    // for light/dark. Elsewhere template images are ignored and a black glyph
    // would vanish on a dark taskbar, so the coloured app icon is used.
    #[cfg(target_os = "macos")]
    let (icon, template) = (
        tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?,
        true,
    );
    #[cfg(not(target_os = "macos"))]
    let (icon, template) = (
        tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?,
        false,
    );
    let tray = TrayIconBuilder::with_id("main")
        .icon(icon)
        .icon_as_template(template)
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
            if id == "reset_position" {
                // The next poll moves the pill back to its home.
                if let Some(home) = app.try_state::<PillHome>() {
                    if let Ok(mut o) = home.0.lock() {
                        *o = (0.0, 0.0);
                    }
                }
                save_offset((0.0, 0.0));
                return;
            }
            let (key, value) = if let Some(l) = id.strip_prefix("lang:") {
                (LOCALE_KEY, l)
            } else {
                return;
            };
            match Store::open() {
                Ok(store) => {
                    if let Err(e) = store.set_setting(key, value) {
                        eprintln!("[settings] save failed: {e:#}");
                    }
                }
                Err(e) => eprintln!("[settings] store open failed: {e:#}"),
            }
            if key == LOCALE_KEY {
                // The UI reloads its strings and sends new tray labels back.
                let _ = app.emit("locale-changed", value.to_string());
            }
            refresh_menu(app);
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
    if !platform::current().acquire_single_instance() {
        eprintln!("auto-resume desktop is already running.");
        std::process::exit(0);
    }
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            ui_log,
            active_codex_window,
            detect_active,
            reset_info,
            queue_prompt,
            list_schedules,
            update_schedule,
            cancel_schedule,
            position_overlay,
            hide_overlay,
            toggle_panel,
            resize_panel,
            resize_pill,
            drag_pill,
            ui_locale,
            locale_strings,
            set_tray_labels
        ])
        .setup(|app| {
            // Menu-bar accessory: no Dock icon, even for the raw executable
            // (the .app bundle also sets LSUIElement). GUI-only, so it lives
            // here rather than in the shared platform layer the CLI links.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let focused = Arc::new(AtomicBool::new(false));
            app.manage(OverlayFocus(focused.clone()));
            app.manage(PanelHeight(Mutex::new(PANEL_H)));
            app.manage(PillWidth(Mutex::new(PILL_W)));
            app.manage(PillHome(Mutex::new(stored_offset())));
            app.manage(TrayLabels(Mutex::new(HashMap::new())));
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

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area { x: 0.0, y: 25.0, w: 1440.0, h: 875.0, scale: 2.0 };
    const CODEX: (f64, f64, f64, f64) = (100.0, 60.0, 1100.0, 780.0);

    #[test]
    fn home_is_title_bar_centre() {
        let b = layout(Some(&SCREEN), 1.0, CODEX, (0.0, 0.0), 140.0, None);
        assert_eq!((b.pill.x, b.pill.y), (100.0 + (1100.0 - 140.0) / 2.0, 60.0 + MARGIN));
        assert_eq!(b.offset, (0.0, 0.0));
    }

    #[test]
    fn offset_follows_window_and_stays_inside_it() {
        let b = layout(Some(&SCREEN), 1.0, CODEX, (200.0, 300.0), 140.0, None);
        assert_eq!((b.pill.x, b.pill.y), (580.0 + 200.0, 72.0 + 300.0));
        let moved = layout(Some(&SCREEN), 1.0, (300.0, 100.0, 1100.0, 780.0), (200.0, 300.0), 140.0, None);
        assert_eq!((moved.pill.x - b.pill.x, moved.pill.y - b.pill.y), (200.0, 40.0));
        // Dragged far past the right edge: clamped to the window, and the offset
        // in effect says so (that is what gets saved).
        let far = layout(Some(&SCREEN), 1.0, CODEX, (5000.0, 0.0), 140.0, None);
        assert_eq!(far.pill.x, 100.0 + 1100.0 - 140.0);
        assert_eq!(far.offset, (1100.0 - 140.0 - 480.0, 0.0));
    }

    #[test]
    fn panel_opens_down_from_a_high_pill_and_up_from_a_low_one() {
        let high = layout(Some(&SCREEN), 1.0, CODEX, (0.0, 0.0), 140.0, Some(300.0));
        let p = high.panel.unwrap();
        assert_eq!(p.y, high.pill.y);
        assert_eq!(p.x + p.w / 2.0, high.pill.x + high.pill.w / 2.0);
        let low = layout(Some(&SCREEN), 1.0, CODEX, (0.0, 700.0), 140.0, Some(300.0));
        let p = low.panel.unwrap();
        assert_eq!(p.y + p.h, low.pill.y + low.pill.h);
    }

    #[test]
    fn physical_units_scale_the_offset() {
        let screen = Area { x: 0.0, y: 0.0, w: 2880.0, h: 1800.0, scale: 2.0 };
        let codex = (200.0, 120.0, 2200.0, 1560.0);
        let b = layout(Some(&screen), 2.0, codex, (100.0, 50.0), 140.0, None);
        assert_eq!(b.pill.w, 280.0);
        assert_eq!(b.offset, (100.0, 50.0));
    }

    #[test]
    fn panel_stays_on_screen() {
        // Pill pushed against the right screen edge: the wider panel shifts left.
        let codex = (900.0, 60.0, 540.0, 780.0);
        let b = layout(Some(&SCREEN), 1.0, codex, (1000.0, 0.0), 140.0, Some(300.0));
        let p = b.panel.unwrap();
        assert!(p.x + p.w <= SCREEN.x + SCREEN.w - MARGIN);
    }
}
