use super::{resolve_codex, KeepAwake, Platform, TitleProbe, UiProbe, UiQuery, UiText, WindowInfo};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use std::path::PathBuf;
use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use std::process::{Child, Command, Stdio};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

pub struct MacPlatform;

impl Platform for MacPlatform {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn can_write(&self, path: &std::path::Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
        // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }

    fn app_running(&self) -> bool {
        Command::new("pgrep")
            .args(["-x", "ChatGPT"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn app_process_names(&self) -> Vec<String> {
        vec!["ChatGPT".into()]
    }

    fn focused_window_title(&self) -> TitleProbe {
        if !ax_trusted(false) {
            return TitleProbe::Unavailable(
                "Accessibility (Device Control & Data Access) permission is required to read the chat title; choose a chat instead"
                    .into(),
            );
        }
        match ax_codex_window() {
            Some((title, _, _, _, _)) if !title.is_empty() => TitleProbe::Available(title),
            Some(_) => TitleProbe::Unavailable("empty window title".into()),
            None => TitleProbe::Unavailable("no Codex window found".into()),
        }
    }

    fn focused_window_ui(&self, query: &UiQuery) -> UiProbe {
        if !ax_trusted(false) {
            return UiProbe::Unavailable(
                "Accessibility (Device Control & Data Access) permission is required to read the chat header"
                    .into(),
            );
        }
        ax_codex_header(query)
    }

    fn active_window(&self) -> Option<WindowInfo> {
        if ax_trusted(false) {
            if let Some((title, x, y, w, h)) = ax_focused_codex_window() {
                return Some(WindowInfo {
                    x,
                    y,
                    width: w,
                    height: h,
                    logical: true,
                    title: (!title.is_empty()).then_some(title),
                });
            }
            // Accessibility can report "trusted" yet fail for this process (seen on
            // the first launch after the app was re-signed). The window list needs
            // no permission and answers the same question (is Codex frontmost?).
            return cg_active_window();
        }
        cg_active_window()
    }

    fn codex_window(&self) -> Option<WindowInfo> {
        if !ax_trusted(false) {
            return cg_active_window();
        }
        match ax_codex_app_window() {
            Some((title, x, y, width, height)) => {
                Some(WindowInfo { x, y, width, height, logical: true, title: (!title.is_empty()).then_some(title) })
            }
            // See active_window: Accessibility may fail despite being trusted.
            None => cg_active_window(),
        }
    }

    fn request_accessibility(&self) -> bool {
        ax_trusted(true)
    }

    fn activate_codex(&self) -> bool {
        // LaunchServices activation; no AppleScript/Automation permission.
        // `open -a` would launch Codex if it had quit meanwhile; never do that.
        // Uncached check: a stale PID here could relaunch a Codex that just quit.
        if lookup_codex_pid() <= 0 {
            return false;
        }
        Command::new("/usr/bin/open")
            .args(["-a", "ChatGPT"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn accessibility_permission_needed(&self) -> bool {
        true
    }

    fn acquire_single_instance(&self) -> bool {
        use std::fs::OpenOptions;
        use std::os::unix::io::AsRawFd;
        let dir = self
            .data_dir()
            .unwrap_or_else(|_| std::env::temp_dir());
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("desktop.lock");
        let Ok(file) = OpenOptions::new().create(true).write(true).open(path) else {
            return true;
        };
        let ok = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        if ok {
            std::mem::forget(file);
        }
        ok
    }

    fn keep_awake(&self) -> Box<dyn KeepAwake> {
        Box::new(Caffeinate::default())
    }

    /// macOS 13+: Apple's SMAppService. The app registers itself as a login item,
    /// listed under System Settings > General > Login Items with its name and icon,
    /// and macOS drops it when the app is deleted. macOS 12, or a bare executable
    /// with no app bundle to register: a per-user LaunchAgent file, as earlier
    /// versions wrote everywhere. On 13+ a leftover file still counts as on, and
    /// the next `set_login_item(true, ..)` (the app does that at start-up)
    /// replaces it with the registration.
    fn login_item_enabled(&self) -> bool {
        legacy_agent_exists() || (use_login_service() && login_service_registered())
    }

    fn set_login_item(&self, on: bool, exe: &std::path::Path) -> Result<()> {
        if on && !use_login_service() {
            return write_legacy_agent(exe);
        }
        if on {
            if !login_service_registered() {
                // SAFETY: plain ServiceManagement calls on the main app's own service
                // (macOS 13+, checked by `use_login_service`).
                let service = unsafe { SMAppService::mainAppService() };
                unsafe { service.registerAndReturnError() }
                    .map_err(|e| anyhow::anyhow!("could not add the login item: {}", e.localizedDescription()))?;
                // Possible when the user has switched it off in System Settings before:
                // only they can switch it back on there.
                if unsafe { service.status() } == SMAppServiceStatus::RequiresApproval {
                    unsafe { SMAppService::openSystemSettingsLoginItems() };
                }
            }
            return remove_legacy_agent();
        }
        if use_login_service() && login_service_registered() {
            // SAFETY: as above.
            let service = unsafe { SMAppService::mainAppService() };
            unsafe { service.unregisterAndReturnError() }
                .map_err(|e| anyhow::anyhow!("could not remove the login item: {}", e.localizedDescription()))?;
        }
        remove_legacy_agent()
    }

    fn data_dir(&self) -> Result<PathBuf> {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        Ok(PathBuf::from(home).join("Library/Application Support/auto-resume"))
    }

    fn codex_executable(&self) -> Result<PathBuf> {
        resolve_codex("codex", true)
    }
}

#[link(name = "HIServices", kind = "framework")]
extern "C" {

    fn AXUIElementCreateSystemWide() -> *mut std::ffi::c_void;
    fn AXUIElementCreateApplication(pid: i32) -> *mut std::ffi::c_void;
    fn AXUIElementCopyAttributeValue(
        element: *mut std::ffi::c_void,
        attribute: core_foundation_sys::string::CFStringRef,
        value: *mut core_foundation_sys::base::CFTypeRef,
    ) -> i32;
    fn AXUIElementGetPid(element: *mut std::ffi::c_void, pid: *mut i32) -> i32;
    fn AXValueGetValue(
        value: *const std::ffi::c_void,
        the_type: u32,
        out: *mut std::ffi::c_void,
    ) -> bool;
    fn AXIsProcessTrustedWithOptions(
        options: core_foundation_sys::dictionary::CFDictionaryRef,
    ) -> bool;
    fn AXIsProcessTrusted() -> bool;
}

const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;

#[repr(C)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
struct CGSize {
    width: f64,
    height: f64,
}

fn ax_trusted(prompt: bool) -> bool {
    if unsafe { AXIsProcessTrusted() } {
        return true;
    }
    if !prompt {
        return false;
    }
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let dict = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
    unsafe { AXIsProcessTrustedWithOptions(dict.as_concrete_TypeRef()) }
}

/// Take ownership of a CF object returned by a `Create` function.
fn owned(ptr: *mut std::ffi::c_void) -> core_foundation::base::CFType {
    use core_foundation::base::TCFType;
    unsafe { core_foundation::base::CFType::wrap_under_create_rule(ptr as core_foundation_sys::base::CFTypeRef) }
}

fn copy_ax(element: *mut std::ffi::c_void, attr: core_foundation_sys::string::CFStringRef) -> Option<core_foundation::base::CFType> {
    use core_foundation::base::TCFType;
    let mut value: core_foundation_sys::base::CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(element, attr, &mut value) };
    if err != 0 || value.is_null() {
        return None;
    }
    Some(unsafe { core_foundation::base::CFType::wrap_under_create_rule(value) })
}

fn ax_title(window: *mut std::ffi::c_void) -> String {
    use core_foundation::base::TCFType;
    use core_foundation::string::CFString;
    let key = CFString::new("AXTitle");
    let Some(value) = copy_ax(window, key.as_concrete_TypeRef()) else {
        return String::new();
    };
    value
        .downcast::<CFString>()
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn ax_point(window: *mut std::ffi::c_void) -> Option<CGPoint> {
    let key = CFString::new("AXPosition");
    let value = copy_ax(window, key.as_concrete_TypeRef())?;
    let mut point = CGPoint { x: 0.0, y: 0.0 };
    let ok = unsafe {
        AXValueGetValue(
            value.as_CFTypeRef() as *const std::ffi::c_void,
            AX_VALUE_CGPOINT,
            &mut point as *mut CGPoint as *mut std::ffi::c_void,
        )
    };
    ok.then_some(point)
}

fn ax_size(window: *mut std::ffi::c_void) -> Option<CGSize> {
    let key = CFString::new("AXSize");
    let value = copy_ax(window, key.as_concrete_TypeRef())?;
    let mut size = CGSize { width: 0.0, height: 0.0 };
    let ok = unsafe {
        AXValueGetValue(
            value.as_CFTypeRef() as *const std::ffi::c_void,
            AX_VALUE_CGSIZE,
            &mut size as *mut CGSize as *mut std::ffi::c_void,
        )
    };
    ok.then_some(size)
}

/// Codex's focused window via its AX application element, even when another app
/// is frontmost. Used by the CLI title probe.
fn ax_codex_window() -> Option<(String, i32, i32, i32, i32)> {
    let pid = codex_pid();
    if pid <= 0 {
        return None;
    }
    let app = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app.is_null() {
        return None;
    }
    // Create rule: released when `_app` drops.
    let _app = owned(app);
    let key = CFString::new("AXFocusedWindow");
    let window_type = copy_ax(app, key.as_concrete_TypeRef())?;
    let window = window_type.as_CFTypeRef() as *mut std::ffi::c_void;
    let title = ax_title(window);
    let point = ax_point(window)?;
    let size = ax_size(window)?;
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    Some((
        title,
        point.x.round() as i32,
        point.y.round() as i32,
        size.width.round() as i32,
        size.height.round() as i32,
    ))
}

fn ax_string(element: *mut std::ffi::c_void, attr: &str) -> Option<String> {
    let key = CFString::new(attr);
    let value = copy_ax(element, key.as_concrete_TypeRef())?;
    let s = value.downcast::<CFString>()?.to_string();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Platform-neutral role and the attribute that carries an element's own text.
fn text_role(ax_role: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match ax_role {
        "AXStaticText" => ("text", &["AXValue"]),
        "AXTextField" | "AXTextArea" => ("textfield", &["AXValue"]),
        "AXHeading" => ("heading", &["AXTitle", "AXDescription"]),
        "AXButton" => ("button", &["AXTitle", "AXDescription"]),
        "AXLink" => ("link", &["AXTitle", "AXDescription"]),
        _ => return None,
    })
}

/// Read-only walk of Codex's focused window. Collects only text in
/// the top band or inside a toolbar; list subtrees (the sidebar) are skipped when
/// asked. Nothing is written to the app.
fn ax_codex_header(query: &UiQuery) -> UiProbe {
    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::CFType;
    let started = std::time::Instant::now();
    let pid = codex_pid();
    if pid <= 0 {
        return UiProbe::Unavailable("Codex is not running".into());
    }
    let app = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app.is_null() {
        return UiProbe::Unavailable("no accessibility element for Codex".into());
    }
    let _app = owned(app);
    let key = CFString::new("AXFocusedWindow");
    let Some(window) = copy_ax(app, key.as_concrete_TypeRef()) else {
        return UiProbe::Unavailable("no Codex window found".into());
    };
    let window_ptr = window.as_CFTypeRef() as *mut std::ffi::c_void;
    let Some(top) = ax_point(window_ptr).map(|p| p.y) else {
        return UiProbe::Unavailable("Codex window has no position".into());
    };
    let window_title = ax_string(window_ptr, "AXTitle");
    let mut page_title = None;
    let mut texts = Vec::new();
    let mut visited = 0usize;
    // (element, depth, inside a toolbar)
    let mut stack: Vec<(CFType, usize, bool)> = vec![(window.clone(), 0, false)];
    let children_key = CFString::new("AXChildren");
    while let Some((el, depth, in_toolbar)) = stack.pop() {
        if visited >= query.max_elements {
            break;
        }
        visited += 1;
        let ptr = el.as_CFTypeRef() as *mut std::ffi::c_void;
        let role = ax_string(ptr, "AXRole").unwrap_or_default();
        if query.skip_lists && (role == "AXList" || role == "AXOutline") {
            continue;
        }
        if role == "AXWebArea" && page_title.is_none() {
            page_title = ax_string(ptr, "AXTitle");
        }
        let in_toolbar = in_toolbar || role == "AXToolbar";
        if let Some((neutral, attrs)) = text_role(&role) {
            if let Some(text) = attrs.iter().find_map(|a| ax_string(ptr, a)) {
                if let Some(y) = ax_point(ptr).map(|p| p.y - top) {
                    if in_toolbar || (y >= 0.0 && y < query.band) {
                        texts.push(UiText {
                            text,
                            role: neutral.into(),
                            y,
                            height: ax_size(ptr).map(|s| s.height).unwrap_or(0.0),
                            in_toolbar,
                            order: visited,
                        });
                    }
                }
            }
        }
        if depth >= query.max_depth {
            continue;
        }
        let Some(kids) = copy_ax(ptr, children_key.as_concrete_TypeRef()) else {
            continue;
        };
        if !kids.instance_of::<CFArray>() {
            continue;
        }
        let kids: CFArray<CFType> =
            unsafe { CFArray::wrap_under_get_rule(kids.as_CFTypeRef() as CFArrayRef) };
        // Reverse so the stack pops children in document order.
        let items: Vec<CFType> = kids.iter().map(|k| k.clone()).collect();
        for k in items.into_iter().rev() {
            stack.push((k, depth + 1, in_toolbar));
        }
    }
    UiProbe::Available {
        window_title,
        page_title,
        texts,
        visited,
        millis: started.elapsed().as_millis() as u64,
    }
}

/// The system-wide focused window, but only when its app is Codex.
fn ax_focused_codex_window() -> Option<(String, i32, i32, i32, i32)> {
    use core_foundation::base::TCFType;
    use core_foundation::string::CFString;
    let system = unsafe { AXUIElementCreateSystemWide() };
    if system.is_null() {
        return None;
    }
    // Create rule: released when `_system` drops.
    let _system = owned(system);
    let app_key = CFString::new("AXFocusedApplication");
    let app_type = copy_ax(system, app_key.as_concrete_TypeRef())?;
    let app = app_type.as_CFTypeRef() as *mut std::ffi::c_void;
    let mut pid = 0i32;
    if unsafe { AXUIElementGetPid(app, &mut pid) } != 0 || pid <= 0 {
        return None;
    }
    if pid as i64 != codex_pid() {
        return None;
    }
    let key = CFString::new("AXFocusedWindow");
    let window_type = copy_ax(app, key.as_concrete_TypeRef())?;
    let window = window_type.as_CFTypeRef() as *mut std::ffi::c_void;
    let title = ax_title(window);
    let point = ax_point(window)?;
    let size = ax_size(window)?;
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    Some((
        title,
        point.x.round() as i32,
        point.y.round() as i32,
        size.width.round() as i32,
        size.height.round() as i32,
    ))
}

/// Codex's own focused (else main) window, asked of the Codex app element, so
/// it answers even while another app is frontmost. Read-only.
fn ax_codex_app_window() -> Option<(String, i32, i32, i32, i32)> {
    use core_foundation::base::TCFType;
    use core_foundation::string::CFString;
    let pid = codex_pid();
    if pid <= 0 {
        return None;
    }
    // SAFETY: plain constructor taking a pid; it returns a new (owned) element or
    // null, checked below, and `owned` releases it.
    let app = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app.is_null() {
        return None;
    }
    // Create rule: released when `_app` drops.
    let _app = owned(app);
    let window_type = ["AXFocusedWindow", "AXMainWindow"]
        .iter()
        .find_map(|k| copy_ax(app, CFString::new(k).as_concrete_TypeRef()))?;
    let window = window_type.as_CFTypeRef() as *mut std::ffi::c_void;
    let title = ax_title(window);
    let point = ax_point(window)?;
    let size = ax_size(window)?;
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    Some((
        title,
        point.x.round() as i32,
        point.y.round() as i32,
        size.width.round() as i32,
        size.height.round() as i32,
    ))
}

/// Frontmost Codex window from CoreGraphics metadata. No Accessibility or
/// Automation permission is needed; our own overlay window is skipped so the
/// frontmost *other* app is considered.
fn cg_active_window() -> Option<WindowInfo> {
    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_graphics::window::{
        copy_window_info, kCGWindowBounds, kCGWindowLayer, kCGWindowListExcludeDesktopElements,
        kCGWindowListOptionOnScreenOnly, kCGWindowOwnerPID,
    };

    let list = copy_window_info(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        0,
    )?;
    let windows: CFArray<CFType> =
        unsafe { CFArray::wrap_under_get_rule(list.as_concrete_TypeRef()) };
    let key_pid = unsafe { CFString::wrap_under_get_rule(kCGWindowOwnerPID) };
    let key_layer = unsafe { CFString::wrap_under_get_rule(kCGWindowLayer) };
    let key_bounds = unsafe { CFString::wrap_under_get_rule(kCGWindowBounds) };
    let me = std::process::id() as i64;

    for item in windows.iter() {
        // The array is untyped; wrap each element after checking its type.
        let dict: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(item.as_CFTypeRef() as CFDictionaryRef) };
        let Some(pid) = dict
            .find(&key_pid)
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i64())
        else {
            continue;
        };
        if pid == me {
            continue;
        }
        let layer = dict
            .find(&key_layer)
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i32())
            .unwrap_or(0);
        if layer != 0 {
            continue;
        }
        // The on-screen list is ordered front to back. The first normal,
        // non-own window belongs to the frontmost app; it must be Codex.
        if pid != codex_pid() {
            return None;
        }
        let bounds_ref = dict.find(&key_bounds)?;
        let bounds: CFDictionary<CFString, CFType> = unsafe {
            CFDictionary::wrap_under_get_rule(bounds_ref.as_CFTypeRef() as CFDictionaryRef)
        };
        let get = |k: &str| -> Option<f64> {
            let key = CFString::new(k);
            let v = bounds.find(&key)?;
            let n = v.downcast::<CFNumber>()?;
            n.to_f64()
        };
        let (x, y, w, h) = (get("X")?, get("Y")?, get("Width")?, get("Height")?);
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        return Some(WindowInfo {
            x: x.round() as i32,
            y: y.round() as i32,
            width: w.round() as i32,
            height: h.round() as i32,
            logical: true,
            title: None,
        });
    }
    None
}

/// Codex's PID, cached for a few seconds: the overlay polls every 1.2 s and
/// should not spawn `pgrep` each time.
fn codex_pid() -> i64 {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, i64)>> = Mutex::new(None);
    const TTL: Duration = Duration::from_secs(5);
    if let Ok(guard) = CACHE.lock() {
        if let Some((at, pid)) = *guard {
            if at.elapsed() < TTL {
                return pid;
            }
        }
    }
    let pid = lookup_codex_pid();
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((Instant::now(), pid));
    }
    pid
}

fn lookup_codex_pid() -> i64 {
    use std::process::{Command, Stdio};
    let out = Command::new("pgrep")
        .args(["-x", "ChatGPT"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok();
    let Some(out) = out else { return -1 };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.trim().parse().ok())
        .unwrap_or(-1)
}

/// No-admin assertion: `caffeinate` prevents idle sleep while the scheduler
/// waits. `-w <parent pid>` makes it exit if the scheduler dies; `-t` bounds it.
#[derive(Default)]
struct Caffeinate {
    child: Option<Child>,
    until: Option<DateTime<Utc>>,
}

impl KeepAwake for Caffeinate {
    fn ensure(&mut self, until: Option<DateTime<Utc>>) -> Result<bool> {
        let Some(until) = until else {
            self.stop();
            return Ok(false);
        };
        if until <= Utc::now() {
            self.stop();
            return Ok(false);
        }
        let alive = match self.child.as_mut() {
            Some(c) => match c.try_wait().with_context(|| "poll caffeinate")? {
                None => true,
                Some(_) => false,
            },
            None => false,
        };
        let covers = self.until.map(|t| t >= until).unwrap_or(false);
        if alive && covers {
            return Ok(true);
        }
        self.stop();
        let secs = (until - Utc::now()).num_seconds().max(1) as u64;
        let pid = std::process::id().to_string();
        let child = Command::new("/usr/bin/caffeinate")
            .args(["-i", "-m", "-s", "-t", &secs.to_string(), "-w", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("spawn caffeinate")?;
        self.child = Some(child);
        self.until = Some(until);
        Ok(true)
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.until = None;
    }
}

impl Drop for Caffeinate {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The LaunchAgent label (the bundle id).
const LOGIN_AGENT_ID: &str = "io.github.rigel-prometheus.auto-resume";

/// `~/Library/LaunchAgents/<id>.plist`: Open at login on macOS 12 and for a bare
/// executable, and what earlier versions wrote everywhere.
fn legacy_agent_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/LaunchAgents").join(format!("{LOGIN_AGENT_ID}.plist")))
}

fn legacy_agent_exists() -> bool {
    legacy_agent_path().is_some_and(|p| p.exists())
}

fn write_legacy_agent(exe: &std::path::Path) -> Result<()> {
    let path = legacy_agent_path().context("HOME is not set")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let text = login_agent_plist(exe);
    if std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))
}

fn login_agent_plist(exe: &std::path::Path) -> String {
    let path = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    // No DOCTYPE line: launchd doesn't need it.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>Label</key><string>{LOGIN_AGENT_ID}</string>
  <key>ProgramArguments</key><array><string>{path}</string></array>
  <key>RunAtLoad</key><true/>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    )
}

fn remove_legacy_agent() -> Result<()> {
    match legacy_agent_path() {
        Some(p) if p.exists() => std::fs::remove_file(&p).with_context(|| format!("remove {}", p.display())),
        _ => Ok(()),
    }
}

/// SMAppService's main-app service describes the running app bundle; a bare
/// executable (the command-line tool, a `cargo run`) has none to register.
fn in_app_bundle() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}

/// SMAppService exists from macOS 13, and its main-app service needs an app bundle.
fn use_login_service() -> bool {
    macos_major() >= 13 && in_app_bundle()
}

/// The running macOS's major version (`kern.osproductversion`, e.g. "15.2"); 0 if unknown.
fn macos_major() -> u32 {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: a NUL-terminated name and a buffer whose size is passed in `len`.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return 0;
    }
    std::str::from_utf8(&buf[..len.min(buf.len())])
        .ok()
        .and_then(|v| v.trim_end_matches('\0').split('.').next()?.parse().ok())
        .unwrap_or(0)
}

/// Registered (on, or waiting for the user's approval in System Settings).
/// Only call when `use_login_service()` holds.
fn login_service_registered() -> bool {
    // SAFETY: plain ServiceManagement calls on the main app's own service.
    let status = unsafe { SMAppService::mainAppService().status() };
    status == SMAppServiceStatus::Enabled || status == SMAppServiceStatus::RequiresApproval
}

#[cfg(test)]
mod login_agent_tests {
    use super::*;

    #[test]
    fn plist_runs_the_given_app_at_login_and_escapes_the_path() {
        let p = login_agent_plist(std::path::Path::new("/Applications/A & B.app/Contents/MacOS/auto-resume"));
        assert!(p.contains("<string>/Applications/A &amp; B.app/Contents/MacOS/auto-resume</string>"));
        assert!(p.contains("<key>RunAtLoad</key><true/>"));
        assert!(p.contains(&format!("<string>{LOGIN_AGENT_ID}</string>")));
    }

    #[test]
    fn reads_the_running_macos_version() {
        assert!(macos_major() >= 12, "{}", macos_major());
    }
}

#[cfg(test)]
mod can_write_tests {
    use super::*;

    #[test]
    fn asks_the_system_without_writing() {
        let dir = std::env::temp_dir().join(format!("ar-can-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(MacPlatform.can_write(&dir));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing was written");
        let _ = std::fs::remove_dir(&dir);
        assert!(!MacPlatform.can_write(std::path::Path::new("/System")));
        assert!(!MacPlatform.can_write(std::path::Path::new("/no/such/folder")));
    }
}
