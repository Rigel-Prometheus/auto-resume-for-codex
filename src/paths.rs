use anyhow::{Context, Result};
use std::path::PathBuf;

/// Data directory for schedules and run logs. Deliberately outside `$CODEX_HOME`.
pub fn data_dir() -> Result<PathBuf> {
    if let Ok(v) = std::env::var("AUTO_RESUME_HOME") {
        let p = PathBuf::from(v);
        std::fs::create_dir_all(&p).with_context(|| format!("create {}", p.display()))?;
        return Ok(p);
    }
    let base = if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|p| p.join("Library/Application Support"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }
    .context("cannot determine a data directory (set AUTO_RESUME_HOME)")?;
    let p = base.join("auto-resume");
    std::fs::create_dir_all(&p).with_context(|| format!("create {}", p.display()))?;
    Ok(p)
}

pub fn db_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("auto-resume.sqlite"))
}
