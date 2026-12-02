use super::{resolve_codex, KeepAwake, Platform, TitleProbe, WindowInfo};
#[cfg(feature = "gui")]
use super::GuiPlatform;
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::path::PathBuf;

/// Linux/other: the queue CLI may work, but app detection, title reading and
/// keep-awake are not implemented. Add a dedicated module when the Codex desktop
/// app (or a comparable surface) exists there.
pub struct FallbackPlatform;

impl Platform for FallbackPlatform {
    fn name(&self) -> &'static str {
        "unsupported"
    }

    fn app_running(&self) -> bool {
        false
    }

    fn app_process_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn focused_window_title(&self) -> TitleProbe {
        TitleProbe::Unavailable("window title probe is implemented for macOS and Windows only".into())
    }

    fn active_window(&self) -> Option<WindowInfo> {
        None
    }

    fn keep_awake(&self) -> Box<dyn KeepAwake> {
        Box::new(NoopKeepAwake)
    }

    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from)
    }

    fn data_dir(&self) -> Result<PathBuf> {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))
            })
            .ok_or_else(|| anyhow::anyhow!("cannot determine a data directory"))?;
        Ok(base.join("auto-resume"))
    }

    fn codex_executable(&self) -> Result<PathBuf> {
        resolve_codex("codex", true)
    }
}

struct NoopKeepAwake;
impl KeepAwake for NoopKeepAwake {
    fn ensure(&mut self, _until: Option<DateTime<Utc>>) -> Result<bool> {
        Ok(false)
    }
    fn stop(&mut self) {}
}

#[cfg(feature = "gui")]
impl GuiPlatform for FallbackPlatform {}
