use super::{resolve_codex, KeepAwake, Platform, PromptBox, TitleProbe, UiProbe, UiQuery, UiText, WindowInfo};
#[cfg(feature = "gui")]
use super::{GuiPlatform, RestartCodexOutcome};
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






    fn app_running(&self) -> bool {
        #[cfg(feature = "gui")]
        {
            with_codex_app(|_| ()).is_some()
        }
        #[cfg(not(feature = "gui"))]
        {
            Command::new("pgrep")
                .args(["-x", "ChatGPT"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
    }

    fn app_process_names(&self) -> Vec<String> {
        vec!["ChatGPT".into()]
    }

    fn focused_window_title(&self) -> TitleProbe {
        if !ax_trusted(false) {
            return TitleProbe::Unavailable(
                "Accessibility permission is required to read the chat title; choose a chat instead"
                    .into(),
            );
        }
        match ax_codex_app_window() {
            Ok(Some((title, _, _, _, _))) if !title.is_empty() => TitleProbe::Available(title),
            Ok(Some(_)) => TitleProbe::Unavailable("empty window title".into()),
            _ => TitleProbe::Unavailable("no Codex window found".into()),
        }
    }

    fn focused_window_ui(&self, query: &UiQuery) -> UiProbe {
        if !ax_trusted(false) {
            return UiProbe::Unavailable(
                "Accessibility permission is required to read the chat header"
                    .into(),
            );
        }
        ax_codex_header(query)
    }

    fn codex_prompt_box(&self) -> PromptBox {
        if !ax_trusted(false) {
            return PromptBox::Unreadable;
        }
        ax_prompt_box().unwrap_or(PromptBox::Unreadable)
    }

    fn reads_prompt_box(&self) -> bool {
        true
    }

    fn active_window(&self) -> Option<WindowInfo> {
        // Never ask the system-wide AX element for the focused application
        // from the background follower: it can synchronously enter our own
        // WebKit accessibility tree and violate AppKit's main-thread isolation.
        // Use CoreGraphics for foreground detection, then query only Codex for
        // its precise geometry and minimized state when permission is available.
        // The window list alone misses an app whose window isn't at the normal level
        // (a game, say): Codex's window then looks frontmost, and showing the pill
        // took the keyboard from that app.
        #[cfg(feature = "gui")]
        if !frontmost_allows(frontmost_pid(), codex_pid(), i64::from(std::process::id())) {
            return None;
        }
        resolve_active_window(cg_active_window(), ax_trusted(false), ax_codex_app_window)
    }

    fn codex_window(&self) -> Option<WindowInfo> {
        if !ax_trusted(false) {
            return cg_active_window();
        }
        match ax_codex_app_window() {
            Ok(frame) => frame.map(window_info),
            // See active_window: Accessibility may fail despite being trusted.
            Err(AxUnanswered) => cg_active_window(),
        }
    }





    fn open_codex_link(&self, link: &str) -> Result<bool> {
        #[cfg(feature = "gui")]
        let target: Option<String> = match with_codex_app(|app| {
            app.bundleURL()
                .and_then(|u| u.path())
                .map(|p| p.to_string())
                .filter(|s| !s.is_empty())
        }) {
            Some(path) => path,
            None => return Ok(false),
        };
        #[cfg(not(feature = "gui"))]
        let target: Option<String> = {
            if !self.app_running() {
                return Ok(false);
            }
            None
        };
        // -g: Codex stays behind the app in front. Prefer the running copy's bundle
        // path (-a) so LaunchServices cannot start another installed copy; fall back
        // to -b so only Codex gets the link.
        let mut cmd = Command::new("/usr/bin/open");
        match target.as_deref() {
            Some(path) => cmd.args(["-g", "-a", path, link]),
            None => cmd.args(["-g", "-b", CODEX_BUNDLE_ID, link]),
        };
        let out = crate::codex::run_with_timeout(cmd, std::time::Duration::from_secs(15))
            .context("run /usr/bin/open")?
            .context("/usr/bin/open did not finish")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            if stderr.is_empty() {
                anyhow::bail!("macOS could not hand the link to Codex");
            }
            anyhow::bail!("macOS could not hand the link to Codex: {stderr}");
        }
        Ok(true)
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

    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from)
    }

    fn data_dir(&self) -> Result<PathBuf> {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        Ok(PathBuf::from(home).join("Library/Application Support/auto-resume"))
    }

    fn codex_executable(&self) -> Result<PathBuf> {
        resolve_codex("codex", true)
    }
}

#[cfg(feature = "gui")]
impl GuiPlatform for MacPlatform {
    /// The window's class becomes a subclass of NSPanel (registered once) that
    /// may become key and ignores Escape; the toolkit's own subclass only adds a focusable switch
    /// (always on for the overlay) and a zoom-button tweak it doesn't use. Then it
    /// is a non-activating panel that stays visible while this app is inactive.
    /// AppKit needs the main thread: elsewhere this does nothing.
    fn make_overlay_panel(&self, ns_window: *mut std::ffi::c_void) -> bool {
        use objc2::runtime::AnyObject;
        use objc2_app_kit::{NSPanel, NSWindowStyleMask};
        if ns_window.is_null() || objc2_foundation::MainThreadMarker::new().is_none() {
            return false;
        }
        let Some(class) = overlay_panel_class() else { return false };
        // SAFETY: the caller passes its own live NSWindow on the main thread. The
        // new class is an NSWindow subclass that adds no instance variables, so
        // the object (allocated as the toolkit's larger subclass) still fits.
        unsafe { objc2::ffi::object_setClass(ns_window as *mut AnyObject, class) };
        let panel = unsafe { &*(ns_window as *const NSPanel) };
        panel.setStyleMask(panel.styleMask() | NSWindowStyleMask::NonactivatingPanel);
        panel.setHidesOnDeactivate(false);
        panel.setFloatingPanel(true);
        true
    }

    /// A full-screen app has a Space of its own; a window joins it only with the
    /// FullScreenAuxiliary behaviour (CanJoinAllSpaces covers the other Spaces).
    /// AppKit needs the main thread: elsewhere this does nothing.
    fn show_on_all_spaces(&self, ns_window: *mut std::ffi::c_void) -> bool {
        use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
        if ns_window.is_null() || objc2_foundation::MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: the caller passes its own live NSWindow, on the main thread
        // (checked above); only its collection behaviour is read and set.
        let window = unsafe { &*(ns_window as *const NSWindow) };
        let behavior = window.collectionBehavior()
            | NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary;
        window.setCollectionBehavior(behavior);
        true
    }
    fn show_without_focus(&self, ns_window: *mut std::ffi::c_void) -> bool {
        use objc2_app_kit::NSWindow;
        if ns_window.is_null() || objc2_foundation::MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: the caller passes its own live NSWindow, on the main thread
        // (checked above).
        let window = unsafe { &*(ns_window as *const NSWindow) };
        window.orderFrontRegardless();
        true
    }
    fn can_write(&self, path: &std::path::Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
        // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }
    /// An NSAlert with the app's icon. AppKit needs the main thread: elsewhere this
    /// returns `None`, and the caller retries it there.
    fn about_dialog(&self, heading: &str, body: &str, ok: &str, cancel: &str) -> Option<bool> {
        use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSApplication, NSWorkspace};
        use objc2_foundation::{MainThreadMarker, NSString};
        let mtm = MainThreadMarker::new()?;
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(heading));
        alert.setInformativeText(&NSString::from_str(body));
        alert.addButtonWithTitle(&NSString::from_str(ok));
        alert.addButtonWithTitle(&NSString::from_str(cancel));
        let bundle = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(|p| p.to_path_buf()));
        if let Some(bundle) = bundle {
            let icon = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&bundle.to_string_lossy()));
            // SAFETY: a valid image, on the main thread.
            unsafe { alert.setIcon(Some(&icon)) };
        }
        // A menu-bar app isn't frontmost: bring the alert to the front. `activate()`
        // needs macOS 14; the app supports 12.
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        Some(alert.runModal() == NSAlertFirstButtonReturn)
    }
    fn self_update(&self, exe: &std::path::Path) -> Option<super::SelfUpdate> {
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?.to_path_buf();
        // A standard (non-admin) user can't write to /Applications, but an app they
        // installed there is usually theirs: its contents can be updated in place.
        let ok = (self.can_write(&app) && self.can_write(&app.join("Contents")))
            || app.parent().is_some_and(|f| self.can_write(f));
        ok.then_some(super::SelfUpdate::AppBundle(app))
    }
    fn self_update_asset_suffix(&self) -> Option<&'static str> {
        // Releases ship an Apple-silicon build only.
        cfg!(target_arch = "aarch64").then_some("-macos-arm64.dmg")
    }
    fn install_self_update(
        &self,
        how: &super::SelfUpdate,
        package: &std::path::Path,
        work: &std::path::Path,
    ) -> Result<()> {
        let super::SelfUpdate::AppBundle(current) = how else {
            anyhow::bail!("not an app bundle");
        };
        update::install_dmg(self, package, current, work).map_err(anyhow::Error::msg)?;
        update::relaunch(current).map_err(anyhow::Error::msg)
    }
    fn request_accessibility(&self) -> bool {
        if ax_trusted(true) {
            return true;
        }
        // The system's own prompt can be suppressed with nothing on screen (seen
        // on macOS 27), so open the settings pane as well.
        let _ = Command::new("/usr/bin/open").arg(ACCESSIBILITY_PANE).status();
        false
    }
    fn activate_codex(&self) -> bool {
        // LaunchServices activation; no AppleScript/Automation permission.
        // Only activate a running Codex app (matched by bundle ID), never launch
        // it if it quit meanwhile or activate another app named "ChatGPT".
        let Some(path) = with_codex_app(|app| {
            app.bundleURL()
                .and_then(|u| u.path())
                .map(|p| p.to_string())
                .filter(|s| !s.is_empty())
        }) else {
            return false;
        };
        open_codex(path.as_deref()).is_ok()
    }
    fn restart_codex(&self) -> Result<RestartCodexOutcome> {
        use std::time::{Duration, Instant};

        // Graceful quit (equivalent to Cmd+Q; no Automation prompt, never SIGKILL).
        let found = with_codex_app(|app| {
            let path = app
                .bundleURL()
                .and_then(|u| u.path())
                .map(|p| p.to_string())
                .filter(|s| !s.is_empty());
            let pid = app.processIdentifier();
            let _ = app.terminate();
            (pid, path)
        });
        let Some((pid, path)) = found else {
            open_codex(None)?;
            return Ok(RestartCodexOutcome::Opened);
        };
        let gone = move || {
            // SAFETY: signal 0 only checks process liveness.
            pid > 0
                && unsafe { libc::kill(pid, 0) } != 0
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if gone() {
                // Brief settle so LaunchServices sees the old instance gone.
                std::thread::sleep(Duration::from_millis(300));
                open_codex(path.as_deref())
                    .context("Codex closed, but could not be reopened automatically")?;
                return Ok(RestartCodexOutcome::Restarted);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Codex may be asking the user to confirm quitting. Keep watching for a while,
        // and reopen it as soon as it has quit, rather than leaving it closed.
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10 * 60);
            while Instant::now() < until {
                if gone() {
                    std::thread::sleep(Duration::from_millis(300));
                    let _ = open_codex(path.as_deref());
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
        Ok(RestartCodexOutcome::TimedOutWaitingToQuit)
    }
    fn can_restart_codex(&self) -> bool {
        true
    }
    fn user_idle_secs(&self) -> Option<f64> {
        // kCGEventSourceStateCombinedSessionState (0), kCGAnyInputEventType (~0).
        // SAFETY: plain query with constant arguments.
        let secs = unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) };
        (secs.is_finite() && secs >= 0.0).then_some(secs)
    }
    fn codex_is_frontmost(&self) -> bool {
        use objc2_app_kit::NSWorkspace;
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|app| app.bundleIdentifier())
            .is_some_and(|id| id.to_string() == CODEX_BUNDLE_ID)
    }
    fn bounce_codex_focus(&self, _own_window: isize, away: std::time::Duration) -> bool {
        use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
        use std::time::Duration;
        let me = std::process::id() as i32;
        let self_is_frontmost = || {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .is_some_and(|app| app.processIdentifier() == me)
        };
        if !self.codex_is_frontmost() {
            return false;
        }
        // Ask to become active; macOS 14+ may decline a background app's request,
        // so fall back to LaunchServices with this app's own bundle (never `-b`,
        // which could start another installed copy).
        #[allow(deprecated)]
        let _ = NSRunningApplication::currentApplication()
            .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        std::thread::sleep(Duration::from_millis(200));
        if !self_is_frontmost() {
            // If the user switched to another app meanwhile, never pull them back.
            if !self.codex_is_frontmost() {
                return false;
            }
            let Some(bundle) = std::env::current_exe()
                .ok()
                .and_then(|exe| {
                    exe.ancestors()
                        .find(|p| p.extension().is_some_and(|e| e == "app"))
                        .map(std::path::Path::to_path_buf)
                })
            else {
                return false;
            };
            let _ = Command::new("/usr/bin/open").arg("-a").arg(&bundle).status();
            std::thread::sleep(Duration::from_millis(200));
            if !self_is_frontmost() {
                return false;
            }
        }
        std::thread::sleep(away);
        // Only hand focus back to Codex if we still hold it (the user didn't
        // switch to another app during the pause).
        if !self_is_frontmost() {
            return false;
        }
        self.activate_codex()
    }
    fn codex_launched_at(&self) -> Option<DateTime<Utc>> {
        let secs = with_codex_app(|app| app.launchDate().map(|d| d.timeIntervalSince1970()))??;
        DateTime::<Utc>::from_timestamp_millis((secs * 1000.0) as i64)
    }
    fn accessibility_permission_needed(&self) -> bool {
        // Missing right now (asked without prompting): the tray popover then
        // offers the grant. Checked each time the popover opens.
        !ax_trusted(false)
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
}

#[cfg(feature = "gui")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

#[link(name = "HIServices", kind = "framework")]
extern "C" {

    fn AXUIElementCreateApplication(pid: i32) -> *mut std::ffi::c_void;
    fn AXUIElementCopyAttributeValue(
        element: *mut std::ffi::c_void,
        attribute: core_foundation_sys::string::CFStringRef,
        value: *mut core_foundation_sys::base::CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: *mut std::ffi::c_void,
        attributes: core_foundation_sys::array::CFArrayRef,
        options: u32,
        values: *mut core_foundation_sys::array::CFArrayRef,
    ) -> i32;
    fn AXValueGetTypeID() -> usize;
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

/// System Settings → Privacy & Security → System & App Protection Override (macOS 27.3),
/// Device Control & Data Access (27.0 to 27.2) or Accessibility (up to 26). The same
/// link opens all three.
#[cfg(feature = "gui")]
const ACCESSIBILITY_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

/// The option that names the apps to be read, from macOS 27.3 on. Looked up while
/// running, because a build that linked to it would not start on an older macOS.
fn ax_target_option() -> Option<CFString> {
    use core_foundation_sys::string::CFStringRef;
    // SAFETY: the name is a valid C string; `dlsym` only looks it up.
    let symbol = unsafe {
        libc::dlsym(libc::RTLD_DEFAULT, c"kAXTrustedCheckOptionTargetBundleIdentifier".as_ptr())
    } as *const CFStringRef;
    if symbol.is_null() {
        return None;
    }
    // SAFETY: Apple's header declares this symbol as a constant CFStringRef.
    let key = unsafe { *symbol };
    (!key.is_null()).then(|| unsafe { CFString::wrap_under_get_rule(key) })
}

/// What macOS is asked: about `target`'s app (Codex) alone where that is possible,
/// else, on macOS before 27.3, about the permission as a whole.
fn ax_options(target: Option<CFString>, prompt: bool) -> Vec<(CFString, core_foundation::base::CFType)> {
    use core_foundation::boolean::CFBoolean;
    let mut options = Vec::new();
    if let Some(key) = target {
        options.push((key, CFString::from_static_string(CODEX_BUNDLE_ID).as_CFType()));
    }
    if prompt {
        options.push((CFString::new("AXTrustedCheckOptionPrompt"), CFBoolean::true_value().as_CFType()));
    }
    options
}

/// Whether Codex's window may be read; with `prompt`, macOS may ask the user. From
/// macOS 27.3 on this is about Codex alone, so nothing asks for the whole Mac, and
/// access given only to some other app doesn't count.
fn ax_trusted(prompt: bool) -> bool {
    use core_foundation::dictionary::CFDictionary;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    // Asking about one app takes some milliseconds, and the window follower asks
    // often. Kept only briefly: access can change at any time.
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let target = ax_target_option();
    if target.is_none() {
        // macOS before 27.3.
        if unsafe { AXIsProcessTrusted() } {
            return true;
        }
        if !prompt {
            return false;
        }
    } else if !prompt {
        let last = LAST.lock().ok().and_then(|last| *last);
        if let Some((_, trusted)) = last.filter(|(at, _)| at.elapsed() < Duration::from_secs(1)) {
            return trusted;
        }
    }
    let options = CFDictionary::from_CFType_pairs(&ax_options(target, prompt));
    let trusted = unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) };
    if let Ok(mut last) = LAST.lock() {
        *last = Some((Instant::now(), trusted));
    }
    trusted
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
    point_of(&copy_ax(window, key.as_concrete_TypeRef())?)
}

fn point_of(value: &core_foundation::base::CFType) -> Option<CGPoint> {
    // SAFETY: a plain getter.
    if value.type_of() != unsafe { AXValueGetTypeID() } {
        return None;
    }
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
    size_of_value(&copy_ax(window, key.as_concrete_TypeRef())?)
}

fn size_of_value(value: &core_foundation::base::CFType) -> Option<CGSize> {
    // SAFETY: a plain getter.
    if value.type_of() != unsafe { AXValueGetTypeID() } {
        return None;
    }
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

/// What a walk through a window needs of every element; never its text.
struct AxNode {
    role: String,
    point: Option<CGPoint>,
    size: Option<CGSize>,
    children: Vec<core_foundation::base::CFType>,
}

/// Asked for in one request: each request waits for Codex to answer, and a long chat has
/// thousands of elements.
struct AxNodeReader(core_foundation::array::CFArray<CFString>);

impl AxNodeReader {
    fn new() -> Self {
        let names = ["AXRole", "AXPosition", "AXSize", "AXChildren"].map(CFString::new);
        Self(core_foundation::array::CFArray::from_CFTypes(&names))
    }

    fn read(&self, element: *mut std::ffi::c_void) -> AxNode {
        self.read_at_once(element).unwrap_or_else(|| AxNode {
            role: ax_string(element, "AXRole").unwrap_or_default(),
            point: ax_point(element),
            size: ax_size(element),
            children: ax_children(element),
        })
    }

    /// None: the request failed, or was answered without a role.
    fn read_at_once(&self, element: *mut std::ffi::c_void) -> Option<AxNode> {
        use core_foundation::array::{CFArray, CFArrayRef};
        use core_foundation::base::CFType;
        let mut values: CFArrayRef = std::ptr::null();
        // SAFETY: a live element, an array of strings, and an out pointer that outlives the call.
        let err =
            unsafe { AXUIElementCopyMultipleAttributeValues(element, self.0.as_concrete_TypeRef(), 0, &mut values) };
        if values.is_null() {
            return None;
        }
        // SAFETY: create rule. The values are in the order asked; one the element doesn't
        // have is an error value, which none of the conversions below accepts.
        let values: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(values) };
        if err != 0 || values.len() != 4 {
            return None;
        }
        let role = values.get(0)?.downcast::<CFString>()?.to_string();
        Some(AxNode {
            role,
            point: point_of(&*values.get(1)?),
            size: size_of_value(&*values.get(2)?),
            children: elements_of(&*values.get(3)?),
        })
    }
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
        // A button that opens a menu is still a button (as in Windows' UI Automation):
        // newer Codex shows the chat title as one.
        "AXButton" | "AXPopUpButton" | "AXMenuButton" => ("button", &["AXTitle", "AXDescription"]),
        "AXLink" => ("link", &["AXTitle", "AXDescription"]),
        _ => return None,
    })
}

/// Kinds that count only in the title's row: elsewhere in the band they are other controls,
/// such as the ChatGPT/Codex switch, whose name could also be a chat's.
fn title_row_only(ax_role: &str) -> bool {
    matches!(ax_role, "AXPopUpButton" | "AXMenuButton") || text_role(ax_role).is_none()
}

/// Direct visible static-text label inside a button/popup control (never called on
/// textareas or message containers).
fn ax_control_child_text(ptr: *mut std::ffi::c_void, depth: usize) -> Option<String> {
    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::CFType;
    if depth > 2 {
        return None;
    }
    let children_key = CFString::new("AXChildren");
    let kids = copy_ax(ptr, children_key.as_concrete_TypeRef())?;
    if !kids.instance_of::<CFArray>() {
        return None;
    }
    let kids: CFArray<CFType> =
        unsafe { CFArray::wrap_under_get_rule(kids.as_CFTypeRef() as CFArrayRef) };
    let mut parts = Vec::new();
    for k in kids.iter() {
        let kp = k.as_CFTypeRef() as *mut std::ffi::c_void;
        let role = ax_string(kp, "AXRole").unwrap_or_default();
        if role == "AXStaticText" {
            if let Some(v) = ax_string(kp, "AXValue") {
                parts.push(v);
            }
        } else if role == "AXGroup" {
            if let Some(nested) = ax_control_child_text(kp, depth + 1) {
                parts.push(nested);
            }
        }
    }
    let joined = parts.join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// The height of the window's top row, which has the chat title (at 9 points) and the window's
/// buttons. Codex's ChatGPT/Codex switch is in the sidebar just below it (at 53).
const TITLE_ROW: f64 = 44.0;

/// How long a window without readable contents counts as still loading.
const CONTENT_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
/// A gap between reads longer than this starts the wait over (the panel was closed).
const CONTENT_WAIT_GAP: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether to report `Loading`: the contents aren't readable, and haven't been for less
/// than `CONTENT_WAIT` of asking. `wait` is when that began and the last time asked.
fn still_loading(
    wait: &mut Option<(std::time::Instant, std::time::Instant)>,
    readable: bool,
    now: std::time::Instant,
) -> bool {
    if readable {
        *wait = None;
        return false;
    }
    let began = match *wait {
        Some((began, last)) if now.duration_since(last) < CONTENT_WAIT_GAP => began,
        _ => now,
    };
    *wait = Some((began, now));
    now.duration_since(began) < CONTENT_WAIT
}

/// `Loading` for a while, then `reason`.
fn unreadable(readable: bool, reason: &str) -> Option<UiProbe> {
    static WAIT: std::sync::Mutex<Option<(std::time::Instant, std::time::Instant)>> = std::sync::Mutex::new(None);
    let mut wait = WAIT.lock().unwrap_or_else(|e| e.into_inner());
    let loading = still_loading(&mut wait, readable, std::time::Instant::now());
    (!readable).then(|| if loading { UiProbe::Loading } else { UiProbe::Unavailable(reason.into()) })
}

/// How far above or below the window an element may be and still be read, in points.
const OUT_OF_VIEW: f64 = 300.0;

/// Whether an element is scrolled well out of a window that spans `top..bottom`: nearly all
/// of a long chat, and nothing in there says which chat it is. One without a size is not
/// (what it holds can be anywhere).
fn out_of_view(point: Option<&CGPoint>, size: Option<&CGSize>, (top, bottom): (f64, f64)) -> bool {
    let (Some(p), Some(s)) = (point, size) else { return false };
    s.width > 0.0 && s.height > 0.0 && (p.y + s.height < top - OUT_OF_VIEW || p.y > bottom + OUT_OF_VIEW)
}

/// A window's top and bottom edge; no limits if its size is unknown.
fn window_span(window: *mut std::ffi::c_void) -> (f64, f64) {
    match (ax_point(window), ax_size(window)) {
        (Some(p), Some(s)) => (p.y, p.y + s.height),
        _ => (f64::NEG_INFINITY, f64::INFINITY),
    }
}

fn ax_codex_header(query: &UiQuery) -> UiProbe {
    let (probe, skipped) = ax_read_window(query, true);
    match probe {
        // No message box, though parts were left out: make sure it wasn't in one of them.
        // Not after a walk that stopped at the limit: a full one would get no further.
        UiProbe::Available { has_composer: false, visited, .. } if skipped > 0 && visited < query.max_elements => {
            ax_read_window(query, false).0
        }
        probe => probe,
    }
}

/// Read-only walk of Codex's focused window. Collects only text in
/// the top band or inside a toolbar, plus composer presence and nearby
/// button/popup labels for New Session detection; list subtrees (the sidebar)
/// are skipped when asked. Nothing is written to the app, and of text inputs only
/// the message box is read, when asked. `in_view`: leave out what is scrolled out of the
/// window; also returns how many elements (with all they hold) that were.
fn ax_read_window(query: &UiQuery, in_view: bool) -> (UiProbe, usize) {
    use core_foundation::base::CFType;
    let started = std::time::Instant::now();
    let pid = codex_pid();
    if pid <= 0 {
        return (UiProbe::Unavailable("Codex is not running".into()), 0);
    }
    let app = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app.is_null() {
        return (UiProbe::Unavailable("no accessibility element for Codex".into()), 0);
    }
    let _app = owned(app);
    // Chromium makes a window's contents readable once something reads the *app's* role
    // (Electron and Chrome: `accessibilityRole`), and can drop them again later. Reading
    // the window alone doesn't bring them back.
    let _ = ax_string(app, "AXRole");
    let Some(window) = ["AXFocusedWindow", "AXMainWindow"]
        .iter()
        .find_map(|k| copy_ax(app, CFString::new(k).as_concrete_TypeRef()))
    else {
        let reason = "no Codex window found";
        return (unreadable(false, reason).unwrap_or_else(|| UiProbe::Unavailable(reason.into())), 0);
    };
    let window_ptr = window.as_CFTypeRef() as *mut std::ffi::c_void;
    let Some((window_left, top)) = ax_point(window_ptr).map(|p| (p.x, p.y)) else {
        return (UiProbe::Unavailable("Codex window has no position".into()), 0);
    };
    let window_width = ax_size(window_ptr).map(|s| s.width);
    let window_title = ax_string(window_ptr, "AXTitle");
    let mut page_title = None;
    let mut in_page = 0usize; // elements inside the web content
    let mut pages = 0usize;
    let mut texts = Vec::new();
    let mut composer_y: Option<f64> = None;
    let mut message_box: Option<(f64, f64)> = None; // the widest: left and right edge
    let mut message_area: Option<CFType> = None; // the same one
    let span = window_span(window_ptr);
    let mut skipped = 0usize;
    let mut controls: Vec<(f64, CFType)> = Vec::new(); // below the band: top edge, element
    let mut visited = 0usize;
    // (element, depth, inside a toolbar, inside the web content)
    let mut stack: Vec<(CFType, usize, bool, bool)> = vec![(window.clone(), 0, false, false)];
    let reader = AxNodeReader::new();
    while let Some((el, depth, in_toolbar, page)) = stack.pop() {
        if visited >= query.max_elements {
            break;
        }
        visited += 1;
        in_page += usize::from(page);
        let ptr = el.as_CFTypeRef() as *mut std::ffi::c_void;
        let AxNode { role, point, size, children } = reader.read(ptr);
        if in_view && out_of_view(point.as_ref(), size.as_ref(), span) {
            skipped += 1;
            continue;
        }
        if query.skip_lists && (role == "AXList" || role == "AXOutline") {
            continue;
        }
        if role == "AXWebArea" && page_title.is_none() {
            page_title = ax_string(ptr, "AXTitle");
        }
        pages += usize::from(role == "AXWebArea");
        let page = page || role == "AXWebArea";
        let in_toolbar = in_toolbar || role == "AXToolbar";
        if !in_toolbar && role == "AXTextArea" {
            if let (Some(p), Some(s)) = (&point, &size) {
                if s.width > 0.0 && s.height > 0.0 {
                    composer_y = Some(p.y - top);
                    let left = p.x - window_left;
                    if message_box.map_or(true, |(l, r)| s.width > r - l) {
                        message_box = Some((left, left + s.width));
                        message_area = Some(el.clone());
                    }
                }
            }
        }
        if !in_toolbar && matches!(role.as_str(), "AXPopUpButton" | "AXButton" | "AXCheckBox") {
            if let (Some(p), Some(s)) = (&point, &size) {
                let y = p.y - top;
                if s.width > 0.0 && s.height > 0.0 && y >= query.band {
                    controls.push((y, el.clone()));
                }
            }
        }
        // Any other kind of element counts too, by its name ("other": see `resolve_header`),
        // except the window and its page, whose names are read above.
        let known = text_role(&role).or_else(|| {
            (!matches!(role.as_str(), "AXWindow" | "AXWebArea"))
                .then_some(("other", &["AXTitle", "AXDescription"][..]))
        });
        if let Some((neutral, attrs)) = known {
            if let Some((x, y)) = point.as_ref().map(|p| (p.x - window_left, p.y - top)) {
                let below = if title_row_only(&role) { TITLE_ROW } else { query.band };
                if in_toolbar || (y >= 0.0 && y < below) {
                    if let Some(text) = attrs.iter().find_map(|a| ax_string(ptr, a)) {
                        texts.push(UiText {
                            text,
                            role: neutral.into(),
                            x,
                            y,
                            height: size.as_ref().map(|s| s.height).unwrap_or(0.0),
                            width: size.as_ref().map(|s| s.width).unwrap_or(0.0),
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
        // Reverse so the stack pops children in document order.
        for k in children.into_iter().rev() {
            stack.push((k, depth + 1, in_toolbar, page));
        }
    }
    if let Some(probe) = unreadable(in_page > 0, "the Codex window's contents can't be read") {
        return (probe, 0);
    }
    let has_composer = composer_y.is_some();
    let composer_controls = match composer_y {
        Some(cy) => {
            let mut seen = std::collections::HashSet::new();
            controls
                .into_iter()
                .filter(|(y, _)| (*y - cy).abs() <= 120.0)
                .flat_map(|(_, el)| {
                    let ptr = el.as_CFTypeRef() as *mut std::ffi::c_void;
                    [ax_string(ptr, "AXTitle"), ax_string(ptr, "AXDescription"), ax_control_child_text(ptr, 0)]
                })
                .flatten()
                .filter(|lbl| seen.insert(lbl.clone()))
                .collect()
        }
        None => Vec::new(),
    };
    let note = format!(
        "{pages} pages with {in_page} elements, {skipped} out of view{}",
        if visited >= query.max_elements { ", stopped at the limit" } else { "" }
    );
    let probe = UiProbe::Available {
        window_title,
        page_title,
        texts,
        has_composer,
        // The pane is as wide on both sides of the box: its left edge from the window's right.
        title_area: message_box
            .zip(window_width)
            .map(|((left, right), width)| super::TitleArea {
                left: left + right - width,
                middle: (left + right) / 2.0,
                bottom: TITLE_ROW,
            }),
        prompt_box: query.message_box.then(|| {
            message_area.map_or(PromptBox::Unreadable, |a| {
                ax_box_text(a.as_CFTypeRef() as *mut std::ffi::c_void)
            })
        }),
        composer_controls,
        composer_names: Vec::new(),
        note,
        visited,
        millis: started.elapsed().as_millis() as u64,
    };
    (probe, skipped)
}

fn ax_children(element: *mut std::ffi::c_void) -> Vec<core_foundation::base::CFType> {
    let key = CFString::new("AXChildren");
    copy_ax(element, key.as_concrete_TypeRef()).map_or_else(Vec::new, |kids| elements_of(&kids))
}

fn elements_of(kids: &core_foundation::base::CFType) -> Vec<core_foundation::base::CFType> {
    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::CFType;
    if !kids.instance_of::<CFArray>() {
        return Vec::new();
    }
    // SAFETY: checked to be a CFArray just above; the get rule retains it.
    let kids: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(kids.as_CFTypeRef() as CFArrayRef) };
    kids.iter().map(|k| k.clone()).collect()
}

/// The text typed in the message box of Codex's focused window (read-only). The box is the
/// widest multi-line field, as in `ax_codex_header`; no other element's text is read. The
/// window is searched from its end, where the box is, and only until one that takes half
/// its width turns up.
/// `None`: no window, or no message box in it.
fn ax_prompt_box() -> Option<PromptBox> {
    use core_foundation::base::CFType;
    const MAX_ELEMENTS: usize = 8000;
    let pid = codex_pid();
    if pid <= 0 {
        return None;
    }
    let app = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app.is_null() {
        return None;
    }
    let _app = owned(app);
    let _ = ax_string(app, "AXRole"); // makes the contents readable, see `ax_codex_header`
    let window = ["AXFocusedWindow", "AXMainWindow"]
        .iter()
        .find_map(|k| copy_ax(app, CFString::new(k).as_concrete_TypeRef()))?;
    let span = window_span(window.as_CFTypeRef() as *mut std::ffi::c_void);
    let half = ax_size(window.as_CFTypeRef() as *mut std::ffi::c_void).map_or(f64::MAX, |s| s.width / 2.0);
    let mut found: Option<(f64, CFType)> = None; // width, element
    let mut stack: Vec<CFType> = vec![window];
    let mut visited = 0usize;
    let reader = AxNodeReader::new();
    while let Some(el) = stack.pop() {
        if visited >= MAX_ELEMENTS {
            break;
        }
        visited += 1;
        let ptr = el.as_CFTypeRef() as *mut std::ffi::c_void;
        let node = reader.read(ptr);
        if out_of_view(node.point.as_ref(), node.size.as_ref(), span) {
            continue;
        }
        match node.role.as_str() {
            "AXTextArea" => {
                if let Some(s) = node.size.filter(|s| s.width > 0.0 && s.height > 0.0) {
                    if found.as_ref().is_none_or(|(w, _)| s.width > *w) {
                        found = Some((s.width, el));
                    }
                    if s.width >= half {
                        break;
                    }
                }
            }
            // The sidebar, toolbars, and text have no message box in them.
            "AXList" | "AXOutline" | "AXToolbar" | "AXStaticText" => {}
            _ => stack.extend(node.children),
        }
    }
    let (_, area) = found?;
    Some(ax_box_text(area.as_CFTypeRef() as *mut std::ffi::c_void))
}

/// The text typed in the message box `ptr`.
fn ax_box_text(ptr: *mut std::ffi::c_void) -> PromptBox {
    let value = ax_string(ptr, "AXValue");
    // One paragraph per child of the box; a paragraph can be several texts. Not for a box
    // that says it is empty: a placeholder inside it isn't text the user typed.
    let has_text = |v: &str| !v.contains('\u{fffc}') || !super::clean_prompt_text(v).is_empty();
    let lines: Vec<String> = if value.as_deref().is_some_and(has_text) {
        Vec::new()
    } else {
        ax_children(ptr)
            .iter()
            .map(|p| {
                let mut line = String::new();
                ax_texts(p.as_CFTypeRef() as *mut std::ffi::c_void, 0, &mut line);
                line
            })
            .collect()
    };
    super::prompt_box(value.as_deref(), &lines)
}

/// The static texts in `element`, in order, as they are (spaces between them included).
fn ax_texts(element: *mut std::ffi::c_void, depth: usize, out: &mut String) {
    if ax_string(element, "AXRole").as_deref() == Some("AXStaticText") {
        let key = CFString::new("AXValue");
        if let Some(s) = copy_ax(element, key.as_concrete_TypeRef()).and_then(|v| v.downcast::<CFString>()) {
            out.push_str(&s.to_string());
        }
    } else if depth < 8 {
        for k in ax_children(element) {
            ax_texts(k.as_CFTypeRef() as *mut std::ffi::c_void, depth + 1, out);
        }
    }
}

/// A window's title and frame (x, y, width, height; logical points).
type AxFrame = (String, i32, i32, i32, i32);

/// Accessibility gave no answer (it failed, or the front app isn't Codex), so
/// the caller falls back to the window list. Distinct from `Ok(None)`: Codex
/// answered and has no window to follow (all minimized, or one minimizing),
/// where the window list could still show a window shrinking into the Dock.
struct AxUnanswered;

fn window_info((title, x, y, width, height): AxFrame) -> WindowInfo {
    WindowInfo { x, y, width, height, logical: true, title: (!title.is_empty()).then_some(title) }
}

/// The process macOS calls frontmost: the one the keyboard goes to.
#[cfg(feature = "gui")]
fn frontmost_pid() -> Option<i64> {
    let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
    Some(i64::from(app.processIdentifier()))
}

/// Whether Codex's window may count as in front: the frontmost app is Codex, or
/// this one (our panel or popover over it), or unknown.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn frontmost_allows(front: Option<i64>, codex: i64, me: i64) -> bool {
    front.is_none_or(|p| p == codex || p == me)
}

/// CoreGraphics decides whether Codex is visible in front. AX is only queried
/// for Codex itself, never for the system-wide focused application. Preserve
/// the distinction between an unanswered AX query and a minimized window.
fn resolve_active_window(
    candidate: Option<WindowInfo>,
    trusted: bool,
    query: impl FnOnce() -> Result<Option<AxFrame>, AxUnanswered>,
) -> Option<WindowInfo> {
    let candidate = candidate?;
    if trusted {
        match query() {
            Ok(frame) => return frame.map(window_info),
            Err(AxUnanswered) => {}
        }
    }
    Some(candidate)
}

/// Codex's main window, asked of the Codex app element, so it answers even
/// while another app is frontmost: the focused window, else the main one, else
/// the others front to back, passing over small extra windows such as About or
/// an update prompt (see `window_pick`). Minimized windows are skipped. Read-only.
/// `Ok(None)` only when Codex's window list was read and none is usable.
fn ax_codex_app_window() -> Result<Option<AxFrame>, AxUnanswered> {
    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::string::CFString;
    let pid = codex_pid();
    if pid <= 0 {
        return Err(AxUnanswered);
    }
    // SAFETY: plain constructor taking a pid; it returns a new (owned) element or
    // null, checked below, and `owned` releases it.
    let app = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app.is_null() {
        return Err(AxUnanswered);
    }
    // Create rule: released when `_app` drops.
    let _app = owned(app);
    let mut windows: Vec<CFType> = ["AXFocusedWindow", "AXMainWindow"]
        .iter()
        .filter_map(|k| copy_ax(app, CFString::new(k).as_concrete_TypeRef()))
        .collect();
    // Without the full list, "no usable window" can't be told from a failure.
    let list = copy_ax(app, CFString::new("AXWindows").as_concrete_TypeRef())
        .filter(|v| v.instance_of::<CFArray>())
        .ok_or(AxUnanswered)?;
    // SAFETY: checked to be a CFArray just above; the get rule retains it.
    let list: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(list.as_CFTypeRef() as CFArrayRef) };
    windows.extend(list.iter().map(|w| w.clone()));
    // The focused and main windows are in the list too; read each window once
    // (this runs many times a second). CFType's == is CFEqual.
    let mut unique: Vec<CFType> = Vec::with_capacity(windows.len());
    for w in windows {
        if !unique.contains(&w) {
            unique.push(w);
        }
    }
    let windows = unique;
    let minimized = CFString::new("AXMinimized");
    let frames: Vec<(usize, CGPoint, CGSize)> = windows
        .iter()
        .enumerate()
        .filter_map(|(i, w)| {
            let window = w.as_CFTypeRef() as *mut std::ffi::c_void;
            let is_minimized = copy_ax(window, minimized.as_concrete_TypeRef())
                .and_then(|v| v.downcast::<CFBoolean>())
                .is_some_and(bool::from);
            if is_minimized {
                return None;
            }
            Some((i, ax_point(window)?, ax_size(window)?))
        })
        .collect();
    let areas: Vec<(usize, f64)> = frames
        .iter()
        .map(|(i, _, s)| (*i, s.width.max(0.0) * s.height.max(0.0)))
        .collect();
    let Some(pick) = super::window_pick::main_window(&areas) else { return Ok(None) };
    let Some((_, point, size)) = frames.iter().find(|(i, _, _)| *i == pick) else { return Ok(None) };
    let window = windows[pick].as_CFTypeRef() as *mut std::ffi::c_void;
    Ok(Some((
        ax_title(window),
        point.x.round() as i32,
        point.y.round() as i32,
        size.width.round() as i32,
        size.height.round() as i32,
    )))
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

    // The on-screen list is ordered front to back. The first normal, non-own
    // window belongs to the frontmost app; it must be Codex. Then the overlay
    // follows Codex's main window, not a small one in front of it (About, an
    // update prompt; see `window_pick`).
    let codex = codex_pid();
    let mut frames: Vec<(usize, (f64, f64, f64, f64))> = Vec::new();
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
        let Some(bounds_ref) = dict.find(&key_bounds) else { continue };
        let bounds: CFDictionary<CFString, CFType> = unsafe {
            CFDictionary::wrap_under_get_rule(bounds_ref.as_CFTypeRef() as CFDictionaryRef)
        };
        let get = |k: &str| -> Option<f64> {
            let key = CFString::new(k);
            let v = bounds.find(&key)?;
            let n = v.downcast::<CFNumber>()?;
            n.to_f64()
        };
        let frame = match (get("X"), get("Y"), get("Width"), get("Height")) {
            (Some(x), Some(y), Some(w), Some(h)) => Some((x, y, w, h)),
            _ => None,
        };
        if pid != codex {
            // Window furniture at the normal level, such as the divider macOS puts
            // between two tiled windows, is not another app in front.
            if frames.is_empty() && !frame.is_some_and(is_furniture) {
                return None;
            }
            continue;
        }
        if let Some(f) = frame {
            frames.push((frames.len(), f));
        }
    }
    let areas: Vec<(usize, f64)> =
        frames.iter().map(|&(i, (_, _, w, h))| (i, w.max(0.0) * h.max(0.0))).collect();
    let pick = super::window_pick::main_window(&areas)?;
    let (x, y, w, h) = frames[pick].1;
    Some(WindowInfo {
        x: x.round() as i32,
        y: y.round() as i32,
        width: w.round() as i32,
        height: h.round() as i32,
        logical: true,
        title: None,
    })
}

/// A window too thin to be an app's own (the tiling divider is 12 points wide).
fn is_furniture((_, _, w, h): (f64, f64, f64, f64)) -> bool {
    w.min(h) < 24.0
}

/// The overlay's panel class: an NSPanel that may become key and ignores
/// Escape. Registered once; `None` if the name is taken.
#[cfg(feature = "gui")]
fn overlay_panel_class() -> Option<&'static objc2::runtime::AnyClass> {
    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
    use objc2::{sel, ClassType};
    extern "C-unwind" fn yes(_: &AnyObject, _: Sel) -> Bool {
        Bool::YES
    }
    // A panel closes on an Escape nobody else took; the overlay never should
    // (the page handles Escape itself where it means something).
    extern "C-unwind" fn ignore(_: &AnyObject, _: Sel, _: *mut AnyObject) {}
    static CLASS: std::sync::OnceLock<Option<&'static AnyClass>> = std::sync::OnceLock::new();
    *CLASS.get_or_init(|| {
        let mut builder = ClassBuilder::new(c"AutoResumeOverlayPanel", objc2_app_kit::NSPanel::class())?;
        // SAFETY: the signature matches -[NSWindow canBecomeKeyWindow].
        unsafe { builder.add_method(sel!(canBecomeKeyWindow), yes as extern "C-unwind" fn(_, _) -> _) };
        // SAFETY: the signature matches -[NSResponder cancelOperation:].
        unsafe { builder.add_method(sel!(cancelOperation:), ignore as extern "C-unwind" fn(_, _, _)) };
        Some(builder.register())
    })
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

/// The Codex desktop app's bundle identifier (the app shows as "ChatGPT").
const CODEX_BUNDLE_ID: &str = "com.openai.codex";

/// The running Codex app, found by bundle identifier only, so another app that
/// happens to be called "ChatGPT" is never quit or reopened by mistake.
#[cfg(feature = "gui")]
fn with_codex_app<R>(f: impl FnOnce(&objc2_app_kit::NSRunningApplication) -> R) -> Option<R> {
    use objc2_app_kit::NSWorkspace;
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    for app in apps.iter() {
        if !app.isTerminated()
            && app.bundleIdentifier().is_some_and(|id| id.to_string() == CODEX_BUNDLE_ID)
        {
            return Some(f(&app));
        }
    }
    None
}

/// Open Codex: the copy that was running (by its path) or, failing that, by bundle ID.
#[cfg(feature = "gui")]
fn open_codex(path: Option<&str>) -> Result<()> {
    let ok = match path {
        Some(p) => Command::new("/usr/bin/open").args(["-a", p]).status(),
        None => Command::new("/usr/bin/open").args(["-b", CODEX_BUNDLE_ID]).status(),
    }
    .context("open Codex via /usr/bin/open")?
    .success();
    if !ok {
        anyhow::bail!("could not open Codex");
    }
    Ok(())
}

/// The app matches the bundle identifier: the classic ChatGPT app's process is
/// also called "ChatGPT".
#[cfg(feature = "gui")]
fn lookup_codex_pid() -> i64 {
    with_codex_app(|app| i64::from(app.processIdentifier())).unwrap_or(-1)
}

/// The command-line tools don't link AppKit: by process name.
#[cfg(not(feature = "gui"))]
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
        // Not `>=`: after the latest schedule is canceled or moved earlier,
        // the old assertion would keep the Mac awake until the old time.
        let covers = self.until == Some(until);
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

/// Updating the app bundle from a downloaded .dmg (see `GuiPlatform::install_self_update`).
#[cfg(feature = "gui")]
mod update {
    use super::MacPlatform;
    use crate::platform::GuiPlatform;
    use std::path::Path;
    use std::process::Command;

    fn run(cmd: &mut Command) -> Result<String, String> {
        let out = cmd.output().map_err(|e| e.to_string())?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if out.status.success() {
            Ok(text)
        } else {
            Err(text.trim().to_string())
        }
    }

    /// Replace the running app bundle with the one in the .dmg, after checking it is
    /// signed like this one.
    pub(super) fn install_dmg(p: &MacPlatform, dmg: &Path, current: &Path, work: &Path) -> Result<(), String> {
        // The running app's designated requirement: the new app must meet it (same
        // bundle id, same signing certificate), which also keeps the Accessibility
        // permission.
        let dr = run(Command::new("/usr/bin/codesign").arg("-d").arg("-r-").arg(current))?;
        let requirement = dr
            .lines()
            .find_map(|l| l.strip_prefix("designated => "))
            .ok_or("this app has no designated requirement")?
            .to_string();
        if requirement.contains("cdhash") {
            return Err("this copy is signed ad hoc, so an update can't be checked against it".into());
        }
        let mount = work.join("mnt");
        std::fs::create_dir_all(&mount).map_err(|e| e.to_string())?;
        run(Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"])
            .arg(&mount)
            .arg(dmg))?;
        let result = (|| -> Result<(), String> {
            let new_app = std::fs::read_dir(&mount)
                .map_err(|e| e.to_string())?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "app"))
                .ok_or("no app in the disk image")?;
            run(Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(format!("-R={requirement}"))
                .arg(&new_app))
            .map_err(|e| format!("the new app isn't signed like this one: {e}"))?;
            let folder = current.parent().ok_or("bad app path")?;
            if p.can_write(current) && p.can_write(&current.join("Contents")) {
                in_place(&new_app, current, work)
            } else if p.can_write(folder) {
                let staged = folder.join(".auto-resume-update.app");
                let old = folder.join(".auto-resume-previous.app");
                let _ = std::fs::remove_dir_all(&staged);
                let _ = std::fs::remove_dir_all(&old);
                run(Command::new("/usr/bin/ditto").arg(&new_app).arg(&staged))?;
                std::fs::rename(current, &old).map_err(|e| e.to_string())?;
                if let Err(e) = std::fs::rename(&staged, current) {
                    let _ = std::fs::rename(&old, current);
                    return Err(e.to_string());
                }
                let _ = std::fs::remove_dir_all(&old);
                Ok(())
            } else {
                Err("the app bundle is not writable; download the new version instead".into())
            }
        })();
        let _ = Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount).arg("-quiet").output();
        result
    }

    /// Update a user-owned app in place. The app bundle is writable even when
    /// /Applications is not, so this needs no administrator prompt. A complete backup
    /// is restored if copying or signature verification fails.
    fn in_place(new_app: &Path, current: &Path, work: &Path) -> Result<(), String> {
        let backup = work.join("backup.app");
        let current_contents = current.join("Contents");
        let backup_contents = backup.join("Contents");
        let new_contents = new_app.join("Contents");
        let _ = std::fs::remove_dir_all(&backup);
        run(Command::new("/usr/bin/ditto").arg(current).arg(&backup))
            .map_err(|e| format!("could not stage a backup: {e}"))?;
        let copy = std::fs::remove_dir_all(&current_contents)
            .map_err(|e| e.to_string())
            .and_then(|_| run(Command::new("/usr/bin/ditto").arg(&new_contents).arg(&current_contents)));
        let verify = copy.and_then(|_| {
            run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(current))
        });
        if let Err(e) = verify {
            // The failed copy may not have created Contents at all.
            let restore = match std::fs::remove_dir_all(&current_contents) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.to_string()),
                _ => run(Command::new("/usr/bin/ditto").arg(&backup_contents).arg(&current_contents)),
            };
            return match restore {
                Ok(_) => {
                    let _ = std::fs::remove_dir_all(&backup);
                    Err(format!("update failed and was rolled back: {e}"))
                }
                Err(restore) => {
                    // The caller deletes `work`: keep the only good copy outside it.
                    let kept = std::env::temp_dir().join("auto-resume-backup.app");
                    let _ = std::fs::remove_dir_all(&kept);
                    let kept = if std::fs::rename(&backup, &kept).is_ok() { kept } else { backup };
                    Err(format!(
                        "update failed ({e}); rollback also failed ({restore}); a copy of the app is in {}",
                        kept.display()
                    ))
                }
            };
        }
        let _ = std::fs::remove_dir_all(&backup);
        Ok(())
    }

    /// Start the updated app; it waits for this copy to let go of the
    /// single-instance lock, and this copy quits right after.
    pub(super) fn relaunch(current: &Path) -> Result<(), String> {
        Command::new("/usr/bin/open")
            .arg("-n")
            .arg(current)
            .args(["--args", "--after-update"])
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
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

#[cfg(all(test, feature = "gui"))]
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

#[cfg(all(test, feature = "gui"))]
mod overlay_panel_tests {
    /// Registering the class in a debug build makes objc2 check both added
    /// methods against AppKit's own signatures (it panics on a mismatch).
    #[test]
    fn the_panel_class_registers_with_matching_signatures() {
        let class = super::overlay_panel_class().expect("class registered");
        assert_eq!(class.superclass().map(|c| c.name().to_str().unwrap()), Some("NSPanel"));
        assert!(class.responds_to(objc2::sel!(cancelOperation:)));
    }
}

#[cfg(test)]
mod active_window_tests {
    use super::*;

    #[test]
    fn a_button_with_a_menu_is_read_as_a_button() {
        for role in ["AXButton", "AXPopUpButton", "AXMenuButton"] {
            assert_eq!(text_role(role).map(|r| r.0), Some("button"), "{role}");
        }
        assert!(text_role("AXCheckBox").is_none());
        assert!(["AXPopUpButton", "AXCheckBox"].iter().all(|r| title_row_only(r)));
        assert!(!["AXButton", "AXStaticText", "AXHeading"].iter().any(|r| title_row_only(r)));
    }

    #[test]
    fn unreadable_contents_count_as_loading_for_a_while() {
        let secs = std::time::Duration::from_secs;
        let start = std::time::Instant::now();
        let mut wait = None;
        for s in (0..20).step_by(3) {
            assert!(still_loading(&mut wait, false, start + secs(s)), "{s}");
        }
        assert!(!still_loading(&mut wait, false, start + secs(21)), "gives up");
        assert!(!still_loading(&mut wait, false, start + secs(24)), "and stays so while asked");
        // The panel opened again later, or the contents came back meanwhile: a new wait.
        assert!(still_loading(&mut wait, false, start + secs(60)));
        assert!(!still_loading(&mut wait, true, start + secs(61)));
        assert!(still_loading(&mut wait, false, start + secs(62)));
    }

    fn candidate() -> WindowInfo {
        window_info((String::new(), 10, 20, 800, 600))
    }

    #[test]
    fn no_foreground_candidate_never_queries_accessibility() {
        assert!(resolve_active_window(None, true, || panic!("unexpected AX query")).is_none());
    }

    #[test]
    fn without_permission_uses_core_graphics_without_querying_ax() {
        let w = resolve_active_window(Some(candidate()), false, || panic!("unexpected AX query")).unwrap();
        assert_eq!((w.x, w.y, w.width, w.height), (10, 20, 800, 600));
    }

    #[test]
    fn targeted_ax_geometry_takes_precedence() {
        let w = resolve_active_window(Some(candidate()), true, || Ok(Some(("Codex".into(), 11, 22, 900, 700)))).unwrap();
        assert_eq!((w.x, w.y, w.width, w.height), (11, 22, 900, 700));
        assert_eq!(w.title.as_deref(), Some("Codex"));
    }

    #[test]
    fn minimized_ax_window_does_not_fall_back_to_animation_geometry() {
        assert!(resolve_active_window(Some(candidate()), true, || Ok(None)).is_none());
    }

    #[test]
    fn failed_ax_query_falls_back_to_core_graphics() {
        let w = resolve_active_window(Some(candidate()), true, || Err(AxUnanswered)).unwrap();
        assert_eq!((w.x, w.y, w.width, w.height), (10, 20, 800, 600));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn access_is_asked_for_codex_alone_or_the_old_way_before_macos_27_3() {
        use core_foundation::string::CFString;
        let asked = |target: Option<CFString>, prompt| -> Vec<(String, Option<String>)> {
            super::ax_options(target, prompt)
                .iter()
                .map(|(k, v)| (k.to_string(), v.downcast::<CFString>().map(|v| v.to_string())))
                .collect()
        };
        let prompt = ("AXTrustedCheckOptionPrompt".to_string(), None);
        let codex = ("Target".to_string(), Some("com.openai.codex".to_string()));
        let target = || Some(CFString::new("Target"));
        assert_eq!(asked(target(), true), [codex.clone(), prompt.clone()]);
        assert_eq!(asked(target(), false), [codex]);
        assert_eq!(asked(None, true), [prompt]);
        assert!(asked(None, false).is_empty());
    }

    #[test]
    fn codex_is_not_in_front_while_another_app_is() {
        use super::frontmost_allows;
        let (codex, me, game) = (10, 20, 30);
        assert!(frontmost_allows(Some(codex), codex, me));
        // Our own panel or popover has the focus, over Codex.
        assert!(frontmost_allows(Some(me), codex, me));
        // Its window may not be in the list CoreGraphics gives at the normal level.
        assert!(!frontmost_allows(Some(game), codex, me));
        assert!(frontmost_allows(None, codex, me), "unknown: go by the window list");
    }

    #[test]
    fn only_what_is_scrolled_well_away_is_left_out() {
        use super::{out_of_view, CGPoint, CGSize};
        let window = (100.0, 1000.0);
        let out = |y: f64, height: f64| {
            out_of_view(Some(&CGPoint { x: 0.0, y }), Some(&CGSize { width: 500.0, height }), window)
        };
        assert!(out(-5000.0, 400.0), "an old turn");
        assert!(out(2000.0, 400.0), "a later turn, scrolled up");
        assert!(!out(-5000.0, 6000.0), "the whole conversation, which reaches into view");
        assert!(!out(900.0, 60.0), "the message box");
        assert!(!out(-150.0, 100.0), "just above the window");
        assert!(!out(1200.0, 100.0), "just below the window");
        assert!(!out(-5000.0, 0.0), "a wrapper without a height");
        assert!(!out_of_view(None, None, window));
    }

    #[test]
    fn the_tiling_divider_is_furniture_but_an_app_window_is_not() {
        assert!(super::is_furniture((594.0, 409.0, 12.0, 52.0)));
        assert!(!super::is_furniture((0.0, 29.0, 600.0, 813.0)));
    }
}
