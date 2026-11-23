use super::{resolve_codex, KeepAwake, Platform, TitleProbe, WindowInfo};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerSetRequest, PowerRequestSystemRequired,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, REASON_CONTEXT, REASON_CONTEXT_0,
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow, GW_OWNER,
};

pub struct WindowsPlatform;

impl Platform for WindowsPlatform {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn app_running(&self) -> bool {
        self.app_process_names().iter().any(|name| {
            super::hide_console(&mut Command::new("tasklist"))
                .args(["/FI", &format!("IMAGENAME eq {name}"), "/NH"])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .to_ascii_lowercase()
                        .contains(&name.to_ascii_lowercase())
                })
                .unwrap_or(false)
        })
    }

    fn app_process_names(&self) -> Vec<String> {
        // [VERIFY] ChatGPT.exe is unconfirmed; the Windows tester reports the
        // real image name. AUTO_RESUME_APP_PROCESS overrides it.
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

    fn active_window(&self) -> Option<WindowInfo> {
        // SAFETY: plain foreground-window query; the handle is not retained.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        // SAFETY: hwnd came from GetForegroundWindow; pid is valid for the call.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == 0 {
            return None;
        }
        let exe = image_name(pid)?;
        if !self
            .app_process_names()
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&exe))
        {
            return None;
        }
        let rect = visible_frame(hwnd)?;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return None;
        }
        Some(WindowInfo {
            x: rect.left,
            y: rect.top,
            width,
            height,
            logical: false,
            title: title_of(hwnd),
        })
    }

    fn activate_codex(&self) -> bool {
        let Some(hwnd) = codex_window(&self.app_process_names()) else {
            return false;
        };
        // SAFETY: hwnd is a visible top-level window owned by Codex.
        unsafe { SetForegroundWindow(hwnd) != 0 }
    }

    fn accessibility_permission_needed(&self) -> bool {
        false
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

    fn keep_awake(&self) -> Box<dyn KeepAwake> {
        Box::new(PowerRequestKeepAwake::default())
    }

    fn data_dir(&self) -> Result<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("auto-resume"))
            .context("LOCALAPPDATA is not set")
    }

    fn codex_executable(&self) -> Result<PathBuf> {
        resolve_codex("codex.exe", false)
    }
}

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
        if handle.is_null() {
            anyhow::bail!("PowerCreateRequest failed");
        }
        // SAFETY: valid handle from PowerCreateRequest.
        if unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) } == 0 {
            // SAFETY: close the handle we just created.
            unsafe { CloseHandle(handle) };
            anyhow::bail!("PowerSetRequest(PowerRequestSystemRequired) failed");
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

fn is_codex_window(hwnd: HWND, names: &[String]) -> bool {
    // SAFETY: plain queries on a window handle from the foreground/EnumWindows.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return false;
        }
        let Some(exe) = image_name(pid) else {
            return false;
        };
        if !names.iter().any(|n| n.eq_ignore_ascii_case(&exe)) {
            return false;
        }
        GetWindowTextLengthW(hwnd) > 0
    }
}

fn codex_window(names: &[String]) -> Option<HWND> {
    // SAFETY: foreground handle is only queried, not retained.
    let foreground = unsafe { GetForegroundWindow() };
    if !foreground.is_null() && is_codex_window(foreground, names) {
        return Some(foreground);
    }
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: collect only pushes into the Vec passed through lparam.
    let ok = unsafe { EnumWindows(Some(collect), &mut windows as *mut Vec<HWND> as LPARAM) };
    if ok == 0 {
        return None;
    }
    windows.into_iter().find(|h| is_codex_window(*h, names))
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Vec<HWND> passed by front_title.
    let list = &mut *(lparam as *mut Vec<HWND>);
    list.push(hwnd);
    1
}

fn image_name(pid: u32) -> Option<String> {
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
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_owned)
    }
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
    let mut exe_cache: HashMap<u32, Option<String>> = HashMap::new();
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
        let exe = exe_cache.entry(pid).or_insert_with(|| image_name(pid)).clone();
        let is_app = exe
            .as_deref()
            .map(|e| names.iter().any(|n| n.eq_ignore_ascii_case(e)))
            .unwrap_or(false);
        if !is_app {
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
