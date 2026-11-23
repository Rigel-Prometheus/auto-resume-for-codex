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
        let script = r#"tell application "System Events"
  set p to first application process whose frontmost is true
  if name of p is not "ChatGPT" then return "NO"
  if (count of windows of p) is 0 then return "NO"
  set w to front window of p
  set pos to position of w
  set sz to size of w
  return ((item 1 of pos) as text) & "," & ((item 2 of pos) as text) & "," & ((item 1 of sz) as text) & "," & ((item 2 of sz) as text)
end tell"#;
        let out = Command::new("osascript").args(["-e", script]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if text == "NO" || text.is_empty() {
            return None;
        }
        let mut parts = text.split(',');
        let x = parts.next()?.trim().parse().ok()?;
        let y = parts.next()?.trim().parse().ok()?;
        let width = parts.next()?.trim().parse().ok()?;
        let height = parts.next()?.trim().parse().ok()?;
        if width <= 0 || height <= 0 {
            return None;
        }
        Some(WindowInfo { x, y, width, height, logical: true })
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
