use crate::platform;
use anyhow::{Context, Result};
use std::path::PathBuf;

/// Data directory for schedules and run logs. The platform layer owns the
/// macOS/Windows/Linux path roots; this function only creates it.
pub fn data_dir() -> Result<PathBuf> {
    if let Ok(v) = std::env::var("AUTO_RESUME_HOME") {
        let p = PathBuf::from(v);
        std::fs::create_dir_all(&p).with_context(|| format!("create {}", p.display()))?;
        return Ok(p);
    }
    let p = platform::current().data_dir()?;
    std::fs::create_dir_all(&p).with_context(|| format!("create {}", p.display()))?;
    Ok(p)
}

pub fn db_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("auto-resume.sqlite"))
}
