use super::{resolve_codex, KeepAwake, Platform, TitleProbe, WindowInfo};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

pub struct MacPlatform;

impl Platform for MacPlatform {
    fn name(&self) -> &'static str {
        "macos"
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
        // System Events reads the app's frontmost window (not necessarily focused),
        // which is what we want when launched from a terminal.
        let script =
            r#"tell application "System Events" to tell process "ChatGPT" to get name of front window"#;
        match Command::new("osascript").args(["-e", script]).output() {
            Ok(out) if out.status.success() => {
                let title = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if title.is_empty() {
                    TitleProbe::Unavailable("empty window title".into())
                } else {
                    TitleProbe::Available(title)
                }
            }
            Ok(out) => TitleProbe::Unavailable(format!(
                "osascript failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(e) => TitleProbe::Unavailable(format!("osascript unavailable: {e}")),
        }
    }

    fn active_window(&self) -> Option<WindowInfo> {
        cg_active_window()
    }

    fn keep_awake(&self) -> Box<dyn KeepAwake> {
        Box::new(Caffeinate::default())
    }

    fn data_dir(&self) -> Result<PathBuf> {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        Ok(PathBuf::from(home).join("Library/Application Support/auto-resume"))
    }

    fn codex_executable(&self) -> Result<PathBuf> {
        resolve_codex("codex", true)
    }
}

/// Frontmost Codex window from CoreGraphics metadata. No Accessibility or
/// Automation permission is needed; our own overlay window is skipped so the
/// frontmost *other* app is considered.
fn cg_active_window() -> Option<WindowInfo> {
    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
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
        });
    }
    None
}

fn codex_pid() -> i64 {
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
