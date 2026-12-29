use super::codex_id::{classify, AppIdentity};
use super::{resolve_codex, KeepAwake, Platform, PromptBox, TitleProbe, UiProbe, UiQuery, WindowInfo};
#[cfg(feature = "gui")]
use super::GuiPlatform;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::path::PathBuf;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND, INVALID_HANDLE_VALUE, LPARAM,
    RECT,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteKeyValueW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, REG_SZ, RRF_RT_REG_SZ,
};

/// "Open at login": the per-user Run key and our value name in it.
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "auto-resume";

/// This user's WSL distros: one subkey each, with its name in `DistributionName`
/// (learn.microsoft.com/windows/wsl/disk-space).
const WSL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";

/// Names of the WSL distros registered for this user; empty without WSL. Read only.
pub fn registered_distros() -> Vec<String> {
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: a valid NUL-terminated string and an out pointer that outlives the call.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(WSL_KEY).as_ptr(), 0, KEY_READ, &mut key) };
    if rc != ERROR_SUCCESS {
        return Vec::new();
    }
    let value = wide("DistributionName");
    let mut names = Vec::new();
    for index in 0.. {
        // The longest a key name can be, with its NUL.
        let mut sub = [0u16; 256];
        let mut len = sub.len() as u32;
        // SAFETY: `key` is open; `len` is the buffer's size in characters.
        let rc = unsafe {
            RegEnumKeyExW(
                key,
                index,
                sub.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        let mut name = [0u16; 256];
        let mut bytes = std::mem::size_of_val(&name) as u32;
        // SAFETY: `sub` is NUL-terminated by the call above; `bytes` is the buffer's size.
        let rc = unsafe {
            RegGetValueW(
                key,
                sub.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                name.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if rc == ERROR_SUCCESS {
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            names.push(String::from_utf16_lossy(&name[..end]));
        }
    }
    // SAFETY: opened above, closed once.
    unsafe { RegCloseKey(key) };
    names
}

/// A NUL-terminated UTF-16 copy of `s`, for wide-string Win32 calls.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerSetRequest, PowerRequestSystemRequired,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, REASON_CONTEXT, REASON_CONTEXT_0,
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, GW_OWNER,
    WS_EX_TOOLWINDOW,
};
// Only the desktop app moves, shows and hides windows.
#[cfg(feature = "gui")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
};

/// The Codex window that was last in front (a raw HWND), so following it while
/// this overlay is in front stays on that window. EnumWindows' order is not
/// documented, so "first Codex window it returns" is only the last resort.
static LAST_CODEX: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub struct WindowsPlatform;

impl Platform for WindowsPlatform {



    fn name(&self) -> &'static str {
        "windows"
    }

    fn app_running(&self) -> bool {
        any_process_running(&self.app_process_names())
    }

    fn app_process_names(&self) -> Vec<String> {
        // The desktop app (Codex inside ChatGPT) runs as ChatGPT.exe, as checked on
        // Windows 11; which of those processes is Codex is decided by AppFilter.
        // AUTO_RESUME_APP_PROCESS overrides the name.
        match std::env::var("AUTO_RESUME_APP_PROCESS") {
            Ok(v) if !v.trim().is_empty() => v
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            _ => vec!["ChatGPT.exe".into()],
        }
    }

    fn focused_window_title(&self) -> TitleProbe {
        front_title(&self.app_process_names())
    }

    fn focused_window_ui(&self, query: &UiQuery) -> UiProbe {
        match codex_window(&self.app_process_names()) {
            Some(hwnd) => super::uia::read(hwnd as isize, query),
            None => UiProbe::Unavailable(format!(
                "no visible window of {}",
                self.app_process_names().join(" / ")
            )),
        }
    }

    fn codex_prompt_box(&self) -> PromptBox {
        codex_window(&self.app_process_names())
            .and_then(|hwnd| super::uia::prompt_box(hwnd as isize))
            .unwrap_or(PromptBox::Unreadable)
    }

    fn reads_prompt_box(&self) -> bool {
        true
    }

    fn active_window(&self) -> Option<WindowInfo> {
        // SAFETY: plain foreground-window query; the handle is not retained.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return None;
        }
        // A minimized (iconic) window reports off-screen coordinates (-32000,-32000),
        // and a tool window (e.g. Codex's tray menu while its main window sits behind
        // another app) must never be treated as an active target for the pill.
        if unsafe {
            IsIconic(hwnd) != 0
                || IsWindowVisible(hwnd) == 0
                || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
        } {
            return None;
        }
        let pid = window_pid(hwnd);
        let names = self.app_process_names();
        let filter = AppFilter::now(&names);
        if pid == 0 || !filter.accepts(pid) {
            return None;
        }
        // Codex is in front; follow its main window, not a small one in front of
        // it (About, an update prompt). With none (e.g. only its tray menu shows,
        // the main window hidden or minimized), there is nothing to sit on.
        // Only that process's own windows are looked at: this runs many times a
        // second, and a pid comparison is cheap where checking each process isn't.
        // SAFETY: plain query on a handle main_codex_window checked with IsWindow.
        let hwnd = main_codex_window(&filter, &[hwnd], |h| window_pid(h) == pid && unsafe { IsIconic(h) == 0 })?;
        let rect = visible_frame(hwnd)?;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return None;
        }
        LAST_CODEX.store(hwnd as isize, std::sync::atomic::Ordering::Relaxed);
        Some(WindowInfo {
            x: rect.left,
            y: rect.top,
            width,
            height,
            logical: false,
            title: title_of(hwnd),
        })
    }

    fn codex_window(&self) -> Option<WindowInfo> {
        // Codex's main window even when it isn't in front: the foreground one if
        // it is Codex's, else the one last in front, else any, passing over small
        // ones such as About. Minimized windows are skipped (their rectangle is
        // off-screen, not where the window was).
        let names = self.app_process_names();
        let filter = AppFilter::now(&names);
        // SAFETY: plain foreground-window query.
        let foreground = unsafe { GetForegroundWindow() };
        let last = LAST_CODEX.load(std::sync::atomic::Ordering::Relaxed) as HWND;
        // SAFETY: plain query on a handle main_codex_window checked with IsWindow.
        let hwnd = main_codex_window(&filter, &[foreground, last], |h| unsafe { IsIconic(h) == 0 })?;
        if hwnd == foreground {
            LAST_CODEX.store(foreground as isize, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(feature = "gui")]
        if let Ok(mut last) = LAST_NOTE.lock() {
            *last = Some(filter.note(window_pid(hwnd)));
        }
        let rect = visible_frame(hwnd)?;
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if width <= 0 || height <= 0 {
            return None;
        }
        Some(WindowInfo { x: rect.left, y: rect.top, width, height, logical: false, title: title_of(hwnd) })
    }










    fn open_codex_link(&self, link: &str) -> Result<bool> {
        if !self.app_running() {
            return Ok(false);
        }
        open_link_in_background(link)?;
        Ok(true)
    }

    fn keep_awake(&self) -> Box<dyn KeepAwake> {
        Box::new(PowerRequestKeepAwake::default())
    }

    /// A value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
    fn login_item_enabled(&self) -> bool {
        let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
        let mut size = 0u32;
        // SAFETY: valid NUL-terminated strings; only the size is queried.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        rc == ERROR_SUCCESS
    }

    fn set_login_item(&self, on: bool, exe: &std::path::Path) -> Result<()> {
        let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
        if !on {
            // SAFETY: valid NUL-terminated strings.
            let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
            // Not found: already off.
            if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
                anyhow::bail!("could not remove the Run value (error {rc})");
            }
            return Ok(());
        }
        let data = wide(&format!("\"{}\"", exe.display()));
        // SAFETY: valid NUL-terminated strings; `data` outlives the call and its
        // byte length includes the terminating NUL, as REG_SZ requires.
        let rc = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        if rc != ERROR_SUCCESS {
            anyhow::bail!("could not set the Run value (error {rc})");
        }
        Ok(())
    }

    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }

    fn data_dir(&self) -> Result<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("auto-resume"))
            .context("LOCALAPPDATA is not set")
    }

    fn codex_executable(&self) -> Result<PathBuf> {
        // User setting, PATH and common install locations only. Never a copy inside the
        // Codex app's own package (only documented, public install locations).
        resolve_codex("codex.exe", false)
    }

    /// From the Codex README. Starts PowerShell itself, so it works from cmd too.
    fn codex_install_command(&self) -> Option<&'static str> {
        Some("powershell -ExecutionPolicy ByPass -c \"irm https://chatgpt.com/codex/install.ps1 | iex\"")
    }
}

#[cfg(feature = "gui")]
impl GuiPlatform for WindowsPlatform {
    fn self_update(&self, exe: &std::path::Path) -> Option<super::SelfUpdate> {
        // Installed by the setup program: its uninstaller sits next to us.
        exe.parent()?.join("unins000.exe").is_file().then_some(super::SelfUpdate::Installer)
    }
    fn self_update_asset_suffix(&self) -> Option<&'static str> {
        Some("-windows-x64-setup.exe")
    }
    /// Start the setup program silently. Inno Setup closes anything left of this
    /// app, upgrades in place, and (for /autoresumeupdate=1) starts it again.
    fn install_self_update(
        &self,
        how: &super::SelfUpdate,
        package: &std::path::Path,
        _work: &std::path::Path,
    ) -> Result<()> {
        if *how != super::SelfUpdate::Installer {
            anyhow::bail!("not an installed copy");
        }
        std::process::Command::new(package)
            .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/autoresumeupdate=1"])
            .spawn()
            .context("could not start the setup program")?;
        Ok(())
    }
    /// Asks Codex to close through the Restart Manager (as installers do: Codex
    /// may refuse, and without `RmForceShutdown` nothing is ever killed), waits
    /// for its main process to exit, then opens it again by its package ID.
    fn restart_codex(&self) -> Result<super::RestartCodexOutcome> {
        use super::RestartCodexOutcome;
        use std::time::Duration;
        let Some(pid) = restart::main_process(&self.app_process_names()) else {
            return match restart::remembered() {
                Some(target) => {
                    target.open()?;
                    Ok(RestartCodexOutcome::Opened)
                }
                None => Ok(RestartCodexOutcome::Unsupported),
            };
        };
        let process = restart::Process::open(pid).context("Codex's process could not be read")?;
        // Only Codex's own process is ever asked to quit (another app can share
        // the image name, e.g. ChatGPT Classic).
        let Some(target) = process.launch_target().filter(|_| is_codex_process(pid)) else {
            return Ok(RestartCodexOutcome::Unsupported);
        };
        restart::remember(&target);
        let rc = restart::close(pid, process.created);
        if rc != ERROR_SUCCESS {
            anyhow::bail!("Codex didn't close (Restart Manager error {rc}); nothing was forced");
        }
        if process.wait_exit(Duration::from_secs(15)) {
            std::thread::sleep(Duration::from_millis(300));
            target.open().context("Codex closed, but could not be reopened automatically")?;
            return Ok(RestartCodexOutcome::Restarted);
        }
        // Still running (its window may already be gone): try opening it now, which
        // the running copy may answer, and again once it has exited, rather than
        // leaving it closed.
        let _ = target.open();
        // Only shortly: a Codex that quits much later was likely closed on purpose,
        // and one that is running again (the open above) needs nothing.
        let names = self.app_process_names();
        std::thread::spawn(move || {
            if process.wait_exit(Duration::from_secs(60)) {
                std::thread::sleep(Duration::from_millis(300));
                if restart::main_process(&names).is_none() {
                    let _ = target.open();
                }
            }
        });
        Ok(RestartCodexOutcome::TimedOutWaitingToQuit)
    }
    fn can_restart_codex(&self) -> bool {
        true
    }
    fn codex_launched_at(&self) -> Option<DateTime<Utc>> {
        let pid = restart::main_process(&self.app_process_names())?;
        let process = restart::Process::open(pid)?;
        // main_process only returns Codex; checked again so another app's start
        // time is never taken for Codex's.
        if !is_codex_process(pid) {
            return None;
        }
        restart::remember(&process.launch_target()?);
        restart::filetime_utc(process.created)
    }
    fn codex_match_note(&self) -> Option<String> {
        LAST_NOTE.lock().ok()?.clone()
    }
    fn activate_codex(&self) -> bool {
        let Some(hwnd) = codex_window(&self.app_process_names()) else {
            return false;
        };
        // SAFETY: hwnd is a visible top-level window owned by Codex.
        unsafe { SetForegroundWindow(hwnd) != 0 }
    }
    fn user_idle_secs(&self) -> Option<f64> {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        // SAFETY: info is a valid, sized out struct.
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return None;
        }
        // Both are milliseconds since boot, wrapping every ~49.7 days.
        let ms = unsafe { GetTickCount() }.wrapping_sub(info.dwTime);
        Some(f64::from(ms) / 1000.0)
    }
    fn codex_is_frontmost(&self) -> bool {
        // SAFETY: plain foreground-window query.
        // Codex's own window, not its tray menu (taking focus would close that).
        let hwnd = unsafe { GetForegroundWindow() };
        !hwnd.is_null() && is_codex_window(hwnd, &AppFilter::now(&self.app_process_names()))
    }
    fn bounce_codex_focus(&self, own_window: isize, away: std::time::Duration) -> bool {
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        if own_window == 0 || !self.codex_is_frontmost() {
            return false;
        }
        // Windows lets only the foreground process move the foreground. Sharing the
        // foreground thread's input state for this one call is the documented way
        // for another thread to do it; it is undone straight away.
        // SAFETY: plain window/thread queries; own_window is this app's window.
        let names = self.app_process_names();
        let filter = AppFilter::now(&names);
        let taken = unsafe {
            let foreground = GetForegroundWindow();
            // Codex must still be the one in front: the user may have switched apps
            // (or opened Codex's tray menu / a dialog) since the check above, and
            // that window must not lose the focus.
            if foreground.is_null() || !is_codex_window(foreground, &filter) {
                return false;
            }
            let fg_thread = GetWindowThreadProcessId(foreground, std::ptr::null_mut());
            let me = GetCurrentThreadId();
            let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, 1) != 0;
            let ok = SetForegroundWindow(own_window as HWND) != 0;
            if attached {
                AttachThreadInput(me, fg_thread, 0);
            }
            ok
        };
        if !taken || !self.is_own_window_foreground(own_window) {
            return false;
        }
        std::thread::sleep(away);
        // Only hand focus back to Codex if our window is still in front (the user
        // didn't switch to another app while we waited).
        if !self.is_own_window_foreground(own_window) {
            return false;
        }
        // This app is in front now, so it may hand the foreground back.
        self.activate_codex()
    }
    fn place_overlay_noactivate(
        &self,
        raw_hwnd: isize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> bool {
        if raw_hwnd == 0 || w <= 0 || h <= 0 {
            return false;
        }
        let hwnd = raw_hwnd as HWND;
        let flags = SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        // SAFETY: hwnd is the live overlay window handle owned by Tauri.
        if unsafe { SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, flags) } == 0 {
            return false;
        }
        // Re-lock physical size once if crossing a DPI boundary triggered WM_DPICHANGED.
        let mut actual = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if unsafe { GetWindowRect(hwnd, &mut actual) } != 0 {
            let aw = actual.right - actual.left;
            let ah = actual.bottom - actual.top;
            if (aw - w).abs() > 1 || (ah - h).abs() > 1 {
                unsafe {
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        0,
                        0,
                        w,
                        h,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    );
                }
            }
        }
        true
    }
    fn set_window_bounds(&self, raw_hwnd: isize, x: i32, y: i32, w: i32, h: i32) -> bool {
        if raw_hwnd == 0 || w <= 0 || h <= 0 {
            return false;
        }
        let hwnd = raw_hwnd as HWND;
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        // SAFETY: hwnd is a live window handle of this app, owned by Tauri.
        if unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, flags) } == 0 {
            return false;
        }
        // Landing on a screen with another scale rescales the window (WM_DPICHANGED):
        // size it again there, keeping the corner just set.
        let mut actual = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: actual is a valid out pointer.
        if unsafe { GetWindowRect(hwnd, &mut actual) } != 0
            && ((actual.right - actual.left - w).abs() > 1 || (actual.bottom - actual.top - h).abs() > 1)
        {
            // SAFETY: as above.
            unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, flags) };
        }
        true
    }
    fn hide_overlay_native(&self, raw_hwnd: isize) -> bool {
        if raw_hwnd == 0 {
            return false;
        }
        // SAFETY: hwnd is the live overlay window handle owned by Tauri.
        unsafe {
            ShowWindow(raw_hwnd as HWND, SW_HIDE);
        }
        true
    }
    fn show_overlay_native(&self, raw_hwnd: isize) -> bool {
        if raw_hwnd == 0 {
            return false;
        }
        // SAFETY: hwnd is the live overlay window handle owned by Tauri.
        unsafe {
            ShowWindow(raw_hwnd as HWND, SW_SHOWNOACTIVATE);
        }
        true
    }
    fn is_own_window_foreground(&self, raw_hwnd: isize) -> bool {
        if raw_hwnd == 0 {
            return false;
        }
        // SAFETY: plain foreground query.
        unsafe { GetForegroundWindow() == raw_hwnd as HWND }
    }
    fn accessibility_permission_needed(&self) -> bool {
        false
    }
    fn about_dialog(&self, heading: &str, body: &str, ok: &str, cancel: &str) -> Option<bool> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::Controls::{
            TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TASKDIALOGCONFIG_1, TASKDIALOG_BUTTON,
            TDF_ALLOW_DIALOG_CANCELLATION, TDF_SIZE_TO_CONTENT,
        };
        const ID_OK: i32 = 100;
        const ID_CANCEL: i32 = 101;
        // The app icon tauri-build embeds in the executable (WINDOWS_APP_ICON_RESOURCE_ID).
        const APP_ICON_ID: usize = 32512;
        // TaskDialogIndirect is only exported by Common Controls v6 (WinSxS), which
        // requires an embedded manifest. Loading it dynamically prevents static comctl32
        // linkage from crashing manifest-less test or helper binaries with 0xC0000139.
        let lib = Comctl32TaskDialog::load()?;
        let (title, heading, body, ok, cancel) = (wide("auto-resume"), wide(heading), wide(body), wide(ok), wide(cancel));
        let buttons = [
            TASKDIALOG_BUTTON { nButtonID: ID_OK, pszButtonText: ok.as_ptr() },
            TASKDIALOG_BUTTON { nButtonID: ID_CANCEL, pszButtonText: cancel.as_ptr() },
        ];
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            hwndParent: std::ptr::null_mut(),
            // SAFETY: the module handle of this process's own executable.
            hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT,
            dwCommonButtons: 0,
            pszWindowTitle: title.as_ptr(),
            // MAKEINTRESOURCE: an icon resource of `hInstance`, by number.
            Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: APP_ICON_ID as *const u16 },
            pszMainInstruction: heading.as_ptr(),
            pszContent: body.as_ptr(),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: ID_CANCEL,
            cRadioButtons: 0,
            pRadioButtons: std::ptr::null(),
            nDefaultRadioButton: 0,
            pszVerificationText: std::ptr::null(),
            pszExpandedInformation: std::ptr::null(),
            pszExpandedControlText: std::ptr::null(),
            pszCollapsedControlText: std::ptr::null(),
            Anonymous2: TASKDIALOGCONFIG_1 { pszFooterIcon: std::ptr::null() },
            pszFooter: std::ptr::null(),
            pfCallback: None,
            lpCallbackData: 0,
            cxWidth: 0,
        };
        let mut pressed = 0i32;
        // SAFETY: every string and the button array outlive the (modal) call;
        // the optional radio/verification outputs are null, and `lib` keeps
        // comctl32.dll loaded for the duration of the call.
        let hr = unsafe { (lib.func)(&config, &mut pressed, std::ptr::null_mut(), std::ptr::null_mut()) };
        if hr != 0 {
            return None;
        }
        Some(pressed == ID_OK)
    }
    fn tell_already_running(&self, text: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
        };
        let (text, title) = (wide(text), wide("auto-resume"));
        // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
            );
        }
    }
    fn acquire_single_instance(&self) -> bool {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name: Vec<u16> = "Local\\auto-resume-desktop\0".encode_utf16().collect();
        // SAFETY: the name is a NUL-terminated UTF-16 string; the handle is kept
        // for the process lifetime.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
        if handle.is_null() {
            return true;
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return false;
        }
        // Raw HANDLE: keeping it in scope is enough; it is not RAII-managed.
        let _ = handle;
        true
    }
}

/// Open `link` with the app registered for it, asking for no activation and showing
/// no error dialog. Runs on a short-lived thread so COM STA is always clean and a
/// stalled protocol handler cannot hold up the scheduler beyond 15 s.
fn open_link_in_background(link: &str) -> Result<()> {
    let link = link.to_owned();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(shell_execute_noactivate(&link));
    });
    rx.recv_timeout(std::time::Duration::from_secs(15))
        .map_err(|_| anyhow::anyhow!("Windows did not finish handing the link to Codex"))?
}

fn shell_execute_noactivate(link: &str) -> Result<()> {
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
    let (verb, file) = (wide("open"), wide(link));
    // SAFETY: COM STA for this dedicated thread, as ShellExecuteEx's documentation asks.
    let ours = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
    // SAFETY: a zeroed struct of plain integers and pointers is valid.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    // NOASYNC: this thread has no message loop, so finish before returning.
    info.fMask = SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = SW_SHOWNOACTIVATE;
    // SAFETY: info is fully set and its NUL-terminated strings outlive the call.
    let ok = unsafe { ShellExecuteExW(&mut info) } != 0;
    let error = std::io::Error::last_os_error();
    if ours {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    if !ok {
        return Err(error).context("Windows could not hand the link to Codex");
    }
    Ok(())
}

fn any_process_running(names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    for_each_process(|_pid, exe_name| {
        names.iter().any(|want| want.eq_ignore_ascii_case(exe_name))
    })
}

fn for_each_process(mut pred: impl FnMut(u32, &str) -> bool) -> bool {
    // SAFETY: standard ToolHelp snapshot; closed before returning.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut matched = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if pred(entry.th32ProcessID, &exe) {
                    matched = true;
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        matched
    }
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: handle checked/closed; buffer size in/out.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..size as usize])))
    }
}

// ---------- Which ChatGPT.exe is Codex ----------
//
// The desktop app's processes are named ChatGPT.exe. Since OpenAI merged Codex into
// the ChatGPT desktop app (July 2026), its Store package is still named Codex,
// while the previous chat app ("ChatGPT Classic") may stay installed beside it,
// likely with the same image name (see codex_id). So windows are matched
// to Codex's own processes whenever one runs; with none recognised, by image name
// alone, as before, so a repackaged app keeps working. Restarting stays strict.

/// Identities by process ID, with the process's start time so a reused ID is
/// never mistaken for the process it replaced. The pill asks many times a second.
static IDENTITIES: std::sync::Mutex<Option<HashMap<u32, (u64, AppIdentity)>>> = std::sync::Mutex::new(None);

/// What the process `pid` is; `None` if it can't be opened (gone, or protected).
fn identity(pid: u32) -> Option<AppIdentity> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME};
    use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    // SAFETY: the handle is checked, only queried, and closed before returning.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut created, mut a, mut b, mut c) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        if GetProcessTimes(h, &mut created, &mut a, &mut b, &mut c) == 0 {
            CloseHandle(h);
            return None;
        }
        let started = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
        let mut cache = IDENTITIES.lock().unwrap_or_else(|e| e.into_inner());
        let cache = cache.get_or_insert_with(HashMap::new);
        if let Some((t, id)) = cache.get(&pid) {
            if *t == started {
                CloseHandle(h);
                return Some(id.clone());
            }
        }
        let mut len = 0u32;
        let mut aumid = None;
        if GetApplicationUserModelId(h, &mut len, std::ptr::null_mut()) == ERROR_INSUFFICIENT_BUFFER && len > 0 {
            let mut buf = vec![0u16; len as usize];
            if GetApplicationUserModelId(h, &mut len, buf.as_mut_ptr()) == ERROR_SUCCESS {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                aumid = Some(String::from_utf16_lossy(&buf[..end]));
            }
        }
        let mut path = None;
        if aumid.is_none() {
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size) != 0 {
                path = Some(String::from_utf16_lossy(&buf[..size as usize]));
            }
        }
        CloseHandle(h);
        let id = classify(aumid.as_deref(), path.as_deref());
        if cache.len() > 256 {
            cache.clear();
        }
        cache.insert(pid, (started, id.clone()));
        Some(id)
    }
}

/// Whether `pid` is recognisably Codex (restarting acts only on these).
#[cfg(feature = "gui")]
fn is_codex_process(pid: u32) -> bool {
    identity(pid).is_some_and(|i| i.is_codex())
}

/// Which processes count as the Codex app right now: those with the app's image
/// name, and of them only Codex's own if any of them is running.
struct AppFilter<'a> {
    names: &'a [String],
    strict: bool,
}

impl<'a> AppFilter<'a> {
    fn now(names: &'a [String]) -> Self {
        // The pill follows Codex up to 30 times a second; whether Codex's own
        // process runs is looked up again at most every 2 s.
        static STRICT: std::sync::Mutex<Option<(std::time::Instant, Vec<String>, bool)>> =
            std::sync::Mutex::new(None);
        let mut cached = STRICT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, for_names, strict)) = cached.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(2) && for_names.as_slice() == names {
                return AppFilter { names, strict: *strict };
            }
        }
        let strict = for_each_process(|pid, exe| {
            names.iter().any(|n| n.eq_ignore_ascii_case(exe)) && identity(pid).is_some_and(|i| i.is_codex())
        });
        *cached = Some((std::time::Instant::now(), names.to_vec(), strict));
        AppFilter { names, strict }
    }

    fn accepts(&self, pid: u32) -> bool {
        let Some(exe) = image_name(pid) else { return false };
        self.names.iter().any(|n| n.eq_ignore_ascii_case(&exe))
            && (!self.strict || identity(pid).is_some_and(|i| i.is_codex()))
    }

    /// For desktop.log: how the window of `pid` was recognised.
    #[cfg(feature = "gui")]
    fn note(&self, pid: u32) -> String {
        let id = identity(pid).map(|i| i.note()).unwrap_or_else(|| "unreadable process".into());
        if self.strict {
            id
        } else {
            format!("{id}; no process recognised as Codex, so any {} counts", self.names.join(" / "))
        }
    }
}

/// How the Codex window was last recognised (desktop.log notes it when it changes).
#[cfg(feature = "gui")]
static LAST_NOTE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Per-process power request: the modern Win32 keep-awake mechanism.
/// PowerRequestSystemRequired keeps the system running instead of entering
/// sleep after the idle timeout. PowerClearRequest releases it; user-initiated
/// sleep still wins, which is the intended user-respecting behavior.
#[derive(Default)]
struct PowerRequestKeepAwake {
    handle: isize,
    reason: Vec<u16>,
    active: bool,
}

impl PowerRequestKeepAwake {
    fn create(&mut self) -> anyhow::Result<()> {
        let text = "auto-resume is waiting to queue a scheduled Codex prompt";
        let mut reason: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let ctx = REASON_CONTEXT {
            Version: 0,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: ctx and the reason string outlive the call; the returned handle
        // is owned by this struct and closed in stop().
        let handle = unsafe { PowerCreateRequest(&ctx) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            let err = unsafe { GetLastError() };
            anyhow::bail!("PowerCreateRequest failed (Win32 error {err})");
        }
        // SAFETY: valid handle from PowerCreateRequest.
        if unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) } == 0 {
            let err = unsafe { GetLastError() };
            // SAFETY: close the handle we just created.
            unsafe { CloseHandle(handle) };
            anyhow::bail!("PowerSetRequest(PowerRequestSystemRequired) failed (Win32 error {err})");
        }
        self.handle = handle as isize;
        self.reason = reason;
        self.active = true;
        Ok(())
    }
}

impl KeepAwake for PowerRequestKeepAwake {
    fn ensure(&mut self, until: Option<DateTime<Utc>>) -> anyhow::Result<bool> {
        if until.map(|t| t > Utc::now()).unwrap_or(false) {
            if !self.active {
                self.create()?;
            }
            Ok(true)
        } else {
            self.stop();
            Ok(false)
        }
    }

    fn stop(&mut self) {
        if self.active {
            // SAFETY: handle is the one created in create(); clear then close.
            unsafe {
                PowerClearRequest(self.handle as *mut _, PowerRequestSystemRequired);
                CloseHandle(self.handle as *mut _);
            }
            self.active = false;
            self.handle = 0;
            self.reason.clear();
        }
    }
}

impl Drop for PowerRequestKeepAwake {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The window's visible frame. On Windows 10/11 `GetWindowRect` includes the
/// invisible resize borders (about 7 px); DWM's extended frame bounds do not.
fn visible_frame(hwnd: HWND) -> Option<RECT> {
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: rect is a valid out buffer of the size passed.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut rect as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr == 0 {
        return Some(rect);
    }
    // SAFETY: hwnd is a live window; rect is a valid out pointer.
    (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some(rect)
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: plain query on a window handle; pid is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid
}

fn is_codex_window(hwnd: HWND, filter: &AppFilter) -> bool {
    // SAFETY: plain queries on a window handle from the foreground/EnumWindows.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return false;
        }
        // Popup menus (the tray menu) and other tool windows are never a main window.
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
            return false;
        }
        let pid = window_pid(hwnd);
        if pid == 0 || !filter.accepts(pid) {
            return false;
        }
        GetWindowTextLengthW(hwnd) > 0
    }
}

fn codex_window(names: &[String]) -> Option<HWND> {
    // SAFETY: foreground handle is only queried, not retained.
    let foreground = unsafe { GetForegroundWindow() };
    main_codex_window(&AppFilter::now(names), &[foreground], |_| true)
}

/// Codex's main window: the first of `prefer` (then all top-level windows in
/// EnumWindows' order) that passes `keep` (checked first, so keep it cheap) and
/// is Codex's, passing over small
/// extra windows such as About or an update prompt (see `window_pick`).
fn main_codex_window(filter: &AppFilter, prefer: &[HWND], keep: impl Fn(HWND) -> bool) -> Option<HWND> {
    let mut windows: Vec<HWND> = prefer.iter().copied().filter(|h| !h.is_null()).collect();
    // SAFETY: collect only pushes into the Vec passed through lparam.
    unsafe { EnumWindows(Some(collect), &mut windows as *mut Vec<HWND> as LPARAM) };
    let areas: Vec<(HWND, f64)> = windows
        .into_iter()
        // SAFETY: plain queries; a stale handle is checked with IsWindow first.
        .filter(|&h| unsafe { IsWindow(h) != 0 } && keep(h) && is_codex_window(h, filter))
        .filter_map(|h| {
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            // SAFETY: r is a valid out pointer.
            (unsafe { GetWindowRect(h, &mut r) } != 0)
                .then(|| (h, f64::from(r.right - r.left).max(0.0) * f64::from(r.bottom - r.top).max(0.0)))
        })
        .collect();
    super::window_pick::main_window(&areas)
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Vec<HWND> passed by front_title.
    let list = &mut *(lparam as *mut Vec<HWND>);
    list.push(hwnd);
    1
}

fn image_name(pid: u32) -> Option<String> {
    process_image_path(pid)?
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

fn title_of(hwnd: HWND) -> Option<String> {
    // SAFETY: buffer sized from GetWindowTextLengthW + terminator.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return None;
        }
        let t = String::from_utf16_lossy(&buf[..n as usize]).trim().to_string();
        (!t.is_empty()).then_some(t)
    }
}

fn front_title(names: &[String]) -> TitleProbe {
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: collect only pushes into the Vec passed through lparam.
    let ok = unsafe { EnumWindows(Some(collect), &mut windows as *mut Vec<HWND> as LPARAM) };
    if ok == 0 {
        return TitleProbe::Unavailable("EnumWindows failed".into());
    }
    let filter = AppFilter::now(names);
    let mut accepted: HashMap<u32, bool> = HashMap::new();
    for hwnd in windows {
        // SAFETY: plain queries on a window handle from EnumWindows.
        let (visible, owned, pid) = unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            (
                IsWindowVisible(hwnd) != 0,
                !GetWindow(hwnd, GW_OWNER).is_null(),
                pid,
            )
        };
        if !visible || owned || pid == 0 {
            continue;
        }
        if !*accepted.entry(pid).or_insert_with(|| filter.accepts(pid)) {
            continue;
        }
        if let Some(t) = title_of(hwnd) {
            return TitleProbe::Available(t);
        }
    }
    TitleProbe::Unavailable(format!(
        "no visible window of {} found. Is the Codex app open? If its process has another name \
         (Task Manager > Details), set AUTO_RESUME_APP_PROCESS",
        names.join(", ")
    ))
}

#[cfg(feature = "gui")]
type TaskDialogIndirectFn = unsafe extern "system" fn(
    *const windows_sys::Win32::UI::Controls::TASKDIALOGCONFIG,
    *mut i32,
    *mut i32,
    *mut BOOL,
) -> windows_sys::core::HRESULT;

/// Dynamically loaded `comctl32.dll!TaskDialogIndirect` handle.
/// Releases the module reference on drop.
#[cfg(feature = "gui")]
struct Comctl32TaskDialog {
    module: windows_sys::Win32::Foundation::HMODULE,
    func: TaskDialogIndirectFn,
}

#[cfg(feature = "gui")]
impl Comctl32TaskDialog {
    fn load() -> Option<Self> {
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::{
            GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        let dll = wide("comctl32.dll");
        // SAFETY: NUL-terminated UTF-16 DLL name; WinSxS redirection still resolves
        // Common Controls v6 when the executable embeds the v6 manifest, while
        // LOAD_LIBRARY_SEARCH_SYSTEM32 avoids loading an untrusted DLL from CWD.
        let module = unsafe { LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            return None;
        }
        // SAFETY: `module` is a live HMODULE and the symbol name is NUL-terminated ASCII.
        let Some(proc) = (unsafe { GetProcAddress(module, b"TaskDialogIndirect\0".as_ptr()) }) else {
            // SAFETY: balance LoadLibraryExW on lookup failure (e.g. comctl32 v5.82).
            unsafe { FreeLibrary(module) };
            return None;
        };
        // SAFETY: `TaskDialogIndirect` in comctl32.dll v6 matches `TaskDialogIndirectFn`.
        let func: TaskDialogIndirectFn = unsafe { std::mem::transmute(proc) };
        Some(Self { module, func })
    }
}

#[cfg(feature = "gui")]
impl Drop for Comctl32TaskDialog {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::FreeLibrary;
        // SAFETY: balances the successful LoadLibraryExW in `load()`.
        unsafe { FreeLibrary(self.module) };
    }
}

/// Whether `comctl32.dll!TaskDialogIndirect` (Common Controls v6) is available
/// in the current process. Used by desktop tests to verify the v6 manifest works.
#[cfg(feature = "gui")]
#[doc(hidden)]
pub fn task_dialog_available() -> bool {
    Comctl32TaskDialog::load().is_some()
}

/// Restarting Codex: finding its main process, closing it politely through the
/// Restart Manager, and opening it again.
#[cfg(feature = "gui")]
mod restart {
    use super::{collect, image_name, process_image_path, CloseHandle, HWND, LPARAM, ERROR_SUCCESS};
    use anyhow::{Context, Result};
    use chrono::{DateTime, Utc};
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::RestartManager::{
        RmEndSession, RmRegisterResources, RmShutdown, RmStartSession, CCH_RM_SESSION_KEY,
        RM_UNIQUE_PROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };

    /// How to open Codex again: by its package's AppUserModelID (Store/MSIX
    /// install, through Windows' activation API, as the Start menu does) or by
    /// its executable.
    #[derive(Clone)]
    pub enum Launch {
        Package(String),
        Exe(PathBuf),
    }

    impl Launch {
        /// Only the Codex app is ever closed: ChatGPT's own app may share the image name.
        pub fn open(&self) -> Result<()> {
            match self {
                Launch::Package(id) => activate(id),
                Launch::Exe(path) => std::process::Command::new(path)
                    .spawn()
                    .map(|_| ())
                    .context("could not open Codex"),
            }
        }
    }

    /// `IApplicationActivationManager::ActivateApplication`: Windows starts the
    /// packaged app itself (no other program is run). For a copy that is already
    /// running, Windows only flags it in the taskbar.
    fn activate(id: &str) -> Result<()> {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER,
            COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, AO_NONE};
        // SAFETY: COM for this thread; a thread already in another apartment
        // (RPC_E_CHANGED_MODE) can still create the out-of-process manager.
        let ours = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let result = (|| {
            // SAFETY: documented CLSID/interface pair; the manager is released
            // when it goes out of scope, before COM is uninitialised.
            let manager: IApplicationActivationManager =
                unsafe { CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER) }?;
            // SAFETY: valid NUL-terminated ID; no arguments.
            unsafe { manager.ActivateApplication(&HSTRING::from(id), PCWSTR::null(), AO_NONE) }
        })();
        if ours {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        result.map(|_| ()).map_err(|e| anyhow::anyhow!("Windows could not open Codex: {e}"))
    }

    /// The last Codex seen running, so Codex can be opened when it isn't.
    static LAST: Mutex<Option<Launch>> = Mutex::new(None);

    pub fn remember(target: &Launch) {
        if let Ok(mut last) = LAST.lock() {
            *last = Some(target.clone());
        }
    }

    pub fn remembered() -> Option<Launch> {
        LAST.lock().ok()?.clone()
    }

    /// A process handle that can wait for the exit of exactly this process.
    pub struct Process {
        handle: HANDLE,
        pub created: FILETIME,
    }

    // SAFETY: a process handle may be used and closed from any thread.
    unsafe impl Send for Process {}

    impl Process {
        pub fn open(pid: u32) -> Option<Self> {
            // SAFETY: the handle is checked and owned by the returned value.
            let handle = unsafe {
                OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
            };
            if handle.is_null() {
                return None;
            }
            // Owned from here, so the handle is closed on every path.
            let mut process = Process { handle, created: FILETIME::default() };
            let (mut a, mut b, mut c) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            // SAFETY: live handle; all four out-pointers are valid.
            if unsafe { GetProcessTimes(handle, &mut process.created, &mut a, &mut b, &mut c) } == 0 {
                return None;
            }
            Some(process)
        }

        pub fn launch_target(&self) -> Option<Launch> {
            let mut len = 0u32;
            // SAFETY: size query with a null buffer, then a buffer of that size.
            let rc = unsafe { GetApplicationUserModelId(self.handle, &mut len, std::ptr::null_mut()) };
            if rc == ERROR_INSUFFICIENT_BUFFER && len > 0 {
                let mut buf = vec![0u16; len as usize];
                if unsafe { GetApplicationUserModelId(self.handle, &mut len, buf.as_mut_ptr()) } == ERROR_SUCCESS {
                    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    return Some(Launch::Package(String::from_utf16_lossy(&buf[..end])));
                }
            }
            // Not packaged: the executable itself.
            process_image_path(self.pid()).map(Launch::Exe)
        }

        fn pid(&self) -> u32 {
            // SAFETY: live handle.
            unsafe { windows_sys::Win32::System::Threading::GetProcessId(self.handle) }
        }

        /// Whether the process exited within `timeout`.
        pub fn wait_exit(&self, timeout: Duration) -> bool {
            let ms = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
            // SAFETY: live handle opened with SYNCHRONIZE.
            unsafe { WaitForSingleObject(self.handle, ms) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: owned handle, closed once.
            unsafe { CloseHandle(self.handle) };
        }
    }

    /// Ask the process to close: Restart Manager, without `RmForceShutdown`, so an
    /// app that refuses or doesn't answer is left running. Returns the Win32 result.
    pub fn close(pid: u32, created: FILETIME) -> u32 {
        // SAFETY: session handle and key buffer are ours; the process array lives
        // for the duration of the calls; the session is always ended.
        unsafe {
            let mut session = 0u32;
            let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
            let rc = RmStartSession(&mut session, 0, key.as_mut_ptr());
            if rc != ERROR_SUCCESS {
                return rc;
            }
            let apps = [RM_UNIQUE_PROCESS { dwProcessId: pid, ProcessStartTime: created }];
            let mut rc = RmRegisterResources(session, 0, std::ptr::null(), 1, apps.as_ptr(), 0, std::ptr::null());
            if rc == ERROR_SUCCESS {
                rc = RmShutdown(session, 0, None);
            }
            RmEndSession(session);
            rc
        }
    }

    /// The Codex app's main process: one with the app's image name whose parent
    /// isn't one too (its helpers and Codex's own codex.exe are its children),
    /// preferring the one with a visible window. Helpers left over from an earlier
    /// instance have no window and are never chosen. Only Codex's own package or
    /// path counts: the ChatGPT app uses the same image name (ChatGPT.exe).
    pub fn main_process(names: &[String]) -> Option<u32> {
        let procs = processes();
        let is_app = |n: &str| names.iter().any(|w| w.eq_ignore_ascii_case(n));
        let app: HashSet<u32> = procs.iter().filter(|p| is_app(&p.2)).map(|p| p.0).collect();
        let roots: Vec<u32> = procs
            .iter()
            .filter(|p| is_app(&p.2) && !app.contains(&p.1))
            .map(|p| p.0)
            .filter(|&pid| super::is_codex_process(pid))
            .collect();
        let mut windows: Vec<HWND> = Vec::new();
        // SAFETY: `collect` only pushes into the Vec passed through lparam.
        unsafe { EnumWindows(Some(collect), &mut windows as *mut Vec<HWND> as LPARAM) };
        let mut visible = HashSet::new();
        for hwnd in windows {
            let mut pid = 0u32;
            // SAFETY: plain queries on handles EnumWindows just returned.
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
                if IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
                    visible.insert(pid);
                }
            }
        }
        let with_window: Vec<u32> = roots.iter().copied().filter(|p| visible.contains(p)).collect();
        match with_window.as_slice() {
            [one] => Some(*one),
            // None visible (e.g. in the notification area): only an unambiguous root
            // that is still the app.
            [] => match roots.as_slice() {
                [one] if image_name(*one).is_some_and(|n| is_app(&n)) => Some(*one),
                _ => None,
            },
            _ => None,
        }
    }

    /// (pid, parent pid, image name) for every process.
    fn processes() -> Vec<(u32, u32, String)> {
        let mut out = Vec::new();
        // SAFETY: standard ToolHelp snapshot; closed before returning.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                    out.push((
                        entry.th32ProcessID,
                        entry.th32ParentProcessID,
                        String::from_utf16_lossy(&entry.szExeFile[..len]),
                    ));
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        out
    }

    /// A FILETIME (100 ns since 1601) as UTC.
    pub fn filetime_utc(t: FILETIME) -> Option<DateTime<Utc>> {
        let ticks = ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
        let ms = (ticks / 10_000) as i64 - 11_644_473_600_000;
        DateTime::<Utc>::from_timestamp_millis(ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[cfg(feature = "gui")]
    #[test]
    fn filetime_converts_to_utc() {
        use windows_sys::Win32::Foundation::FILETIME;
        let at = |ticks: u64| restart::filetime_utc(FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        });
        // 1601 to 1970 is 11 644 473 600 s; a FILETIME counts 100 ns.
        assert_eq!(at(116_444_736_000_000_000).unwrap().timestamp(), 0);
        assert_eq!(at(116_444_736_000_000_000 + 15_000_000).unwrap().timestamp_millis(), 1_500);
    }

    #[test]
    fn platform_vtable_loads_without_comctl32_v6_manifest() {
        assert_eq!(crate::platform::current().name(), "windows");
        #[cfg(feature = "gui")]
        {
            let _ = task_dialog_available();
        }
    }

    #[test]
    fn process_snapshot_finds_current_exe_and_rejects_missing() {
        let current = std::env::current_exe()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(any_process_running(&[current]));
        assert!(!any_process_running(&[
            "definitely_not_a_real_process_9f8e7d6c.exe".into()
        ]));
    }

    #[test]
    fn power_request_keep_awake_lifecycle() {
        let mut ka = PowerRequestKeepAwake::default();
        assert!(!ka.ensure(None).unwrap());
        assert!(!ka.active);

        let future = Utc::now() + Duration::minutes(5);
        assert!(ka.ensure(Some(future)).unwrap());
        assert!(ka.active);
        assert!(ka.handle != 0);

        assert!(ka.ensure(Some(future + Duration::minutes(5))).unwrap());
        assert!(ka.active);

        assert!(!ka.ensure(None).unwrap());
        assert!(!ka.active);
        assert_eq!(ka.handle, 0);
    }
}
