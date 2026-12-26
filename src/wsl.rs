//! Codex backend selection: the CLI installed on this OS, or a CLI running inside
//! a WSL2 distro on Windows.
//!
//! A Windows process cannot read the thread store of a Codex CLI installed inside
//! WSL2 (`~/.codex` in the distro is a different filesystem). Conversely, the
//! Linux `codex` cannot see Windows threads. Each chat therefore belongs to one
//! backend, identified by [`CodexBackend`], and schedules remember that backend so
//! they are delivered through the same CLI that listed the chat.
//!
//! All `codex` processes are started through [`command_for`]:
//!   - [`CodexBackend::Native`] runs the OS-native `codex` directly.
//!   - `CodexBackend::Wsl(distro)` runs `wsl.exe -d <distro> [--cd <dir>] --
//!     <linux-codex>`, so `codex app-server` speaks JSON-RPC over `wsl.exe`'s
//!     stdin/stdout pipes and `codex queue` receives its argv unchanged.

use std::collections::HashMap;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use anyhow::{bail, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `AUTO_RESUME_WSL_DISTRO` forces a backend: `native`, `auto`, `wsl:<distro>` or
/// just `<distro>` (treated as `wsl:<distro>`).
pub const DISTRO_ENV: &str = "AUTO_RESUME_WSL_DISTRO";
/// The same value can be saved with `auto-resume config set wsl-distro`.
pub const DISTRO_SETTING: &str = "wsl_distro";

/// Which Codex CLI owns a chat and must run its scheduled prompts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CodexBackend {
    /// The CLI installed for the OS running auto-resume.
    Native,
    /// The CLI installed inside this WSL2 distro (Windows host only).
    Wsl(String),
}

impl CodexBackend {
    /// Stable wire/database id: `"native"` or `"wsl:<distro>"`.
    pub fn as_id(&self) -> String {
        match self {
            Self::Native => "native".to_owned(),
            Self::Wsl(distro) => format!("wsl:{distro}"),
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("native") {
            return Some(Self::Native);
        }
        if value.eq_ignore_ascii_case("auto") {
            return None;
        }
        match value.split_once(':') {
            Some((kind, distro)) if kind.eq_ignore_ascii_case("wsl") => {
                (!distro.trim().is_empty()).then(|| Self::Wsl(distro.trim().to_owned()))
            }
            Some(_) => None,
            None => Some(Self::Wsl(value.to_owned())),
        }
    }

    pub fn distro(&self) -> Option<&str> {
        match self {
            Self::Native => None,
            Self::Wsl(distro) => Some(distro.as_str()),
        }
    }

    pub fn is_wsl(&self) -> bool {
        self.distro().is_some()
    }

    /// Human label for the settings panel, `doctor` and diagnostics.
    pub fn label(&self) -> String {
        match self {
            Self::Native => {
                if cfg!(windows) {
                    "Windows".to_owned()
                } else if cfg!(target_os = "macos") {
                    "macOS".to_owned()
                } else {
                    "Linux".to_owned()
                }
            }
            Self::Wsl(distro) => format!("WSL: {distro}"),
        }
    }
}

impl Serialize for CodexBackend {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.as_id())
    }
}

impl<'de> Deserialize<'de> for CodexBackend {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        Self::parse(&id).ok_or_else(|| serde::de::Error::custom(format!("unknown codex backend `{id}`")))
    }
}

impl std::fmt::Display for CodexBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.as_id())
    }
}

/// The backend chosen for the current detection / settings view. Set by
/// `service::detect_active` once it knows which CLI listed the open chat, and by
/// the scheduler before delivering a schedule.
static ACTIVE: OnceLock<Mutex<Option<CodexBackend>>> = OnceLock::new();

fn active_slot() -> &'static Mutex<Option<CodexBackend>> {
    ACTIVE.get_or_init(|| Mutex::new(None))
}

fn default_slot() -> &'static Mutex<Option<CodexBackend>> {
    static DEFAULT: OnceLock<Mutex<Option<CodexBackend>>> = OnceLock::new();
    DEFAULT.get_or_init(|| Mutex::new(None))
}

fn available_slot() -> &'static Mutex<Option<Vec<CodexBackend>>> {
    static AVAILABLE: OnceLock<Mutex<Option<Vec<CodexBackend>>>> = OnceLock::new();
    AVAILABLE.get_or_init(|| Mutex::new(None))
}

pub fn active() -> CodexBackend {
    if let Some(backend) = active_slot().lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return backend;
    }
    let mut def = default_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(backend) = def.clone() {
        return backend;
    }
    let backend = configured().unwrap_or_else(|| available_backends().into_iter().next().unwrap_or(CodexBackend::Native));
    *def = Some(backend.clone());
    backend
}

pub fn set_active(backend: CodexBackend) {
    *active_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(backend);
}

/// Clear the in-memory choice and discovery cache (tests and `config set`).
pub fn clear_active() {
    *active_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *default_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *available_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Explicit backend from `AUTO_RESUME_WSL_DISTRO` or the `wsl_distro` setting.
/// `None` means auto-detect.
pub fn configured() -> Option<CodexBackend> {
    let raw = std::env::var(DISTRO_ENV).ok().filter(|v| !v.trim().is_empty()).or_else(|| {
        crate::store::Store::open()
            .ok()
            .and_then(|s| s.setting(DISTRO_SETTING).ok().flatten())
            .filter(|v| !v.trim().is_empty())
    })?;
    CodexBackend::parse(&raw)
}

/// Backends in preference order that are usable on this machine. On Windows this
/// is the native CLI plus every WSL distro that has a `codex` on its login PATH.
pub fn available_backends() -> Vec<CodexBackend> {
    if let Some(cached) = available_slot().lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return cached;
    }
    let mut out = Vec::new();
    if crate::codex::native_codex_available() {
        out.push(CodexBackend::Native);
    }
    #[cfg(windows)]
    for distro in wsl_distros() {
        if wsl_codex_path(&distro).is_some() {
            out.push(CodexBackend::Wsl(distro));
        }
    }
    if out.is_empty() {
        out.push(CodexBackend::Native);
    }
    *available_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(out.clone());
    out
}

/// Path to the `codex` executable used by `backend`, for `doctor`.
pub fn codex_path_for(backend: &CodexBackend) -> Option<String> {
    match backend {
        CodexBackend::Native => crate::codex::native_command()
            .ok()
            .and_then(|c| c.get_program().to_str().map(str::to_owned)),
        #[cfg(windows)]
        CodexBackend::Wsl(distro) => wsl_codex_path(distro),
        #[cfg(not(windows))]
        CodexBackend::Wsl(_) => None,
    }
}

/// Start `codex` for `backend`. Callers append subcommands and arguments as usual.
pub fn command_for(backend: &CodexBackend) -> Result<Command> {
    match backend {
        CodexBackend::Native => crate::codex::native_command(),
        #[cfg(windows)]
        CodexBackend::Wsl(distro) => match wsl_command(distro, None) {
            Some(cmd) => Ok(cmd),
            None => bail!("no `codex` found in WSL distro `{distro}` (run `codex login` there and add it to PATH)"),
        },
        #[cfg(not(windows))]
        CodexBackend::Wsl(_) => bail!("WSL backends are only available on Windows"),
    }
}

/// Start `codex` for `backend` in `cwd`, used by `codex app-server`. On Windows
/// with a WSL backend the directory is passed to `wsl.exe --cd` as a Linux path,
/// so the child's `Command::current_dir` stays on the Windows host.
pub fn command_in(backend: &CodexBackend, cwd: Option<&str>) -> Result<Command> {
    match backend {
        CodexBackend::Native => {
            let mut cmd = crate::codex::native_command()?;
            if let Some(dir) = cwd.filter(|d| !d.trim().is_empty()) {
                if std::path::Path::new(dir).is_dir() {
                    cmd.current_dir(dir);
                }
            }
            Ok(cmd)
        }
        #[cfg(windows)]
        CodexBackend::Wsl(distro) => {
            let linux_cwd = cwd
                .filter(|d| !d.trim().is_empty())
                .map(|d| map_cwd_for_backend(d, backend));
            match wsl_command(distro, linux_cwd.as_deref()) {
                Some(cmd) => Ok(cmd),
                None => bail!("no `codex` found in WSL distro `{distro}` (run `codex login` there and add it to PATH)"),
            }
        }
        #[cfg(not(windows))]
        CodexBackend::Wsl(_) => bail!("WSL backends are only available on Windows"),
    }
}

/// Translate a Windows path into the path the same file has inside `distro`.
/// Linux paths are returned unchanged. UNC `\\wsl$\<distro>\...` becomes
/// `/...`; a drive path `C:\foo` becomes `/mnt/c/foo`.
pub fn win_to_wsl(path: &str, distro: &str) -> String {
    if path.starts_with('/') {
        return path.to_owned();
    }
    // `std::fs::canonicalize` on Windows produces `\\?\C:\...` or `\\?\UNC\wsl$\...`.
    let raw = path.replace('\\', "/");
    let slash = if let Some(rest) = raw.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else {
        raw.strip_prefix("//?/").unwrap_or(&raw).to_owned()
    };
    let lower = slash.to_ascii_lowercase();
    for prefix in [format!("//wsl$/{distro}/"), format!("//wsl.localhost/{distro}/")] {
        if lower.starts_with(&prefix.to_ascii_lowercase()) {
            return format!("/{}", &slash[prefix.len()..]);
        }
    }
    let bytes = slash.as_bytes();
    if bytes.len() >= 3 && bytes[1] == b':' && bytes[2] == b'/' && bytes[0].is_ascii_alphabetic() {
        return format!("/mnt/{}{}", bytes[0].to_ascii_lowercase() as char, &slash[2..]);
    }
    slash
}

/// Translate a path inside `distro` into a Windows UNC path so `std::fs`
/// checks on the Windows host can see it. Other paths are unchanged.
pub fn wsl_to_win(path: &str, distro: &str) -> String {
    if !path.starts_with('/') {
        return path.to_owned();
    }
    let distro = distro.replace('\\', "").replace('/', "");
    format!(r"\\wsl$\{distro}\{}", path.trim_start_matches('/')).replace('/', "\\")
}

/// Path to hand to `wsl.exe --cd` for `cwd` under `backend`.
pub fn map_cwd_for_backend(cwd: &str, backend: &CodexBackend) -> String {
    match backend {
        CodexBackend::Native => cwd.to_owned(),
        CodexBackend::Wsl(distro) => win_to_wsl(cwd, distro),
    }
}

/// Path to show / check on the OS running auto-resume for a path reported by
/// `backend` (Windows sees a WSL path through `\\wsl$\<distro>\`).
pub fn display_path(path: &str, backend: &CodexBackend) -> String {
    match backend {
        CodexBackend::Native => path.to_owned(),
        CodexBackend::Wsl(distro) => wsl_to_win(path, distro),
    }
}

/// Whether `path` is a directory on `backend`'s filesystem.
pub fn path_is_dir(backend: &CodexBackend, path: &str) -> bool {
    #[cfg(windows)]
    if let CodexBackend::Wsl(distro) = backend {
        return wsl_path_check(distro, path, true);
    }
    std::path::Path::new(&display_path(path, backend)).is_dir()
}

/// Whether `path` is a regular file on `backend`'s filesystem.
pub fn path_is_file(backend: &CodexBackend, path: &str) -> bool {
    #[cfg(windows)]
    if let CodexBackend::Wsl(distro) = backend {
        return wsl_path_check(distro, path, false);
    }
    std::path::Path::new(&display_path(path, backend)).is_file()
}

/// Create `path` (and ancestors) on `backend`'s filesystem.
pub fn create_dir_all(backend: &CodexBackend, path: &str) -> bool {
    #[cfg(windows)]
    if let CodexBackend::Wsl(distro) = backend {
        return wsl_mkdir(distro, path);
    }
    std::fs::create_dir_all(display_path(path, backend)).is_ok()
}

/// Create `path` only if it does not yet exist (used to allocate unique
/// projectless session folders without clobbering an existing one).
pub fn create_dir_exclusive(backend: &CodexBackend, path: &str) -> bool {
    #[cfg(windows)]
    if let CodexBackend::Wsl(distro) = backend {
        return wsl_mkdir_exclusive(distro, path);
    }
    std::fs::create_dir(display_path(path, backend)).is_ok()
}

/// Home folder of `backend` as that backend sees it (Linux `/home/...` for WSL).
pub fn home_dir(backend: &CodexBackend) -> Option<String> {
    #[cfg(windows)]
    if let CodexBackend::Wsl(distro) = backend {
        return wsl_home(distro);
    }
    let _ = backend;
    crate::platform::current().home_dir().map(|p| p.to_string_lossy().into_owned())
}

/// Relative path shown in prompts: a native Windows path stays as chosen,
/// a WSL path becomes its Linux spelling.
pub fn prompt_path(path: &str, backend: &CodexBackend) -> String {
    map_cwd_for_backend(path, backend)
}

// ---------- Windows: `wsl.exe` plumbing ----------

#[cfg(windows)]
fn wsl_exe() -> Command {
    let mut cmd = Command::new("wsl.exe");
    crate::platform::hide_console(&mut cmd);
    cmd
}

/// Decode `wsl.exe --list --quiet`, which emits UTF-16LE with NUL separators on
/// many Windows builds and plain UTF-8 on others.
#[cfg(windows)]
fn decode_wsl_output(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes.iter().take(32).any(|&b| b == 0) {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(windows)]
fn wsl_output(args: &[&str]) -> Option<String> {
    let out = wsl_exe().args(args).output().ok()?;
    Some(decode_wsl_output(&out.stdout))
}

/// Installed WSL2 distro names, excluding infrastructure distros like
/// `docker-desktop` that have no shell.
#[cfg(windows)]
pub fn wsl_distros() -> Vec<String> {
    let text = wsl_output(&["--list", "--quiet"]).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .map(|s| s.trim_end_matches('\u{0}'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|s| !s.to_ascii_lowercase().contains("docker-desktop"))
        .map(str::to_owned)
        .collect()
}

/// Path to the Linux `codex` executable inside `distro`, cached per process.
/// Uses a login shell so `~/.local/bin` (the standalone installer's location)
/// is on PATH, as well as npm/pnpm/bun installs.
#[cfg(windows)]
pub fn wsl_codex_path(distro: &str) -> Option<String> {
    if let Some(hit) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(distro) {
        return hit.clone();
    }
    let script = r#"command -v codex 2>/dev/null || { p="$HOME/.local/bin/codex"; [ -x "$p" ] && printf '%s\n' "$p"; }"#;
    let found = wsl_output(&["-d", distro, "--", "bash", "-lc", script])
        .and_then(|out| out.lines().map(str::trim).find(|l| l.starts_with('/')).map(str::to_owned));
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(distro.to_owned(), found.clone());
    found
}

#[cfg(windows)]
fn wsl_home(distro: &str) -> Option<String> {
    wsl_output(&["-d", distro, "--", "bash", "-lc", "printf '%s' \"$HOME\""])
        .map(|s| s.trim().to_owned())
        .filter(|s| s.starts_with('/'))
}

/// Build a `Command` that runs the Linux `codex` inside `distro`, optionally
/// changing directory to `linux_cwd` first via `wsl.exe --cd`.
#[cfg(windows)]
pub fn wsl_command(distro: &str, linux_cwd: Option<&str>) -> Option<Command> {
    let codex = wsl_codex_path(distro)?;
    let mut cmd = wsl_exe();
    cmd.args(["-d", distro]);
    if let Some(dir) = linux_cwd.filter(|d| !d.is_empty()) {
        cmd.arg("--cd").arg(dir);
    }
    cmd.arg("--").arg(codex);
    for key in ["OPENAI_API_KEY", "CODEX_API_KEY"] {
        cmd.env_remove(key);
    }
    Some(cmd)
}

#[cfg(windows)]
fn wsl_path_check(distro: &str, path: &str, is_dir: bool) -> bool {
    let flag = if is_dir { "-d" } else { "-f" };
    let test = format!("test {} \"$1\"", flag);
    wsl_exe()
        .args(["-d", distro, "--", "bash", "-lc", &test, "_", &map_cwd_for_backend(path, &CodexBackend::Wsl(distro.to_owned()))])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(windows)]
fn wsl_mkdir(distro: &str, path: &str) -> bool {
    wsl_exe()
        .args([
            "-d", distro, "--", "bash", "-lc", "mkdir -p \"$1\"", "_",
            &map_cwd_for_backend(path, &CodexBackend::Wsl(distro.to_owned())),
        ])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(windows)]
fn wsl_mkdir_exclusive(distro: &str, path: &str) -> bool {
    wsl_exe()
        .args([
            "-d", distro, "--", "bash", "-lc", "mkdir \"$1\" 2>/dev/null", "_",
            &map_cwd_for_backend(path, &CodexBackend::Wsl(distro.to_owned())),
        ])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints_backend_ids() {
        assert_eq!(CodexBackend::parse("native"), Some(CodexBackend::Native));
        assert_eq!(CodexBackend::parse(""), Some(CodexBackend::Native));
        assert_eq!(CodexBackend::parse("auto"), None);
        assert_eq!(CodexBackend::parse("wsl:Ubuntu"), Some(CodexBackend::Wsl("Ubuntu".into())));
        assert_eq!(CodexBackend::parse("Ubuntu"), Some(CodexBackend::Wsl("Ubuntu".into())));
        assert_eq!(CodexBackend::parse("wsl:"), None);
        let b = CodexBackend::Wsl("Ubuntu-24.04".into());
        assert_eq!(b.as_id(), "wsl:Ubuntu-24.04");
        assert_eq!(serde_json::to_string(&b).unwrap(), "\"wsl:Ubuntu-24.04\"");
        assert_eq!(serde_json::from_str::<CodexBackend>("\"native\"").unwrap(), CodexBackend::Native);
        assert!(serde_json::from_str::<CodexBackend>("\"bogus:x\"").is_err());
    }

    #[test]
    fn translates_windows_and_wsl_paths() {
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        assert_eq!(win_to_wsl(r"C:\Users\felip\project", "Ubuntu"), "/mnt/c/Users/felip/project");
        assert_eq!(win_to_wsl(r"\\wsl$\Ubuntu\home\estevanatto\projects\app", "Ubuntu"), "/home/estevanatto/projects/app");
        assert_eq!(win_to_wsl(r"\\wsl.localhost\Ubuntu\home\estevanatto\app", "Ubuntu"), "/home/estevanatto/app");
        assert_eq!(win_to_wsl(r"\\?\UNC\wsl$\Ubuntu\home\estevanatto\app", "Ubuntu"), "/home/estevanatto/app");
        assert_eq!(win_to_wsl(r"\\?\C:\work\app", "Ubuntu"), "/mnt/c/work/app");
        assert_eq!(win_to_wsl("/home/estevanatto/app", "Ubuntu"), "/home/estevanatto/app");
        assert_eq!(wsl_to_win("/home/estevanatto/projects/app", "Ubuntu"), r"\\wsl$\Ubuntu\home\estevanatto\projects\app");
        assert_eq!(map_cwd_for_backend(r"C:\work", &wsl), "/mnt/c/work");
        assert_eq!(display_path("/home/estevanatto/app", &wsl), r"\\wsl$\Ubuntu\home\estevanatto\app");
        assert_eq!(map_cwd_for_backend(r"C:\work", &CodexBackend::Native), r"C:\work");
        assert_eq!(display_path("/home/estevanatto/app", &CodexBackend::Native), "/home/estevanatto/app");
    }

    #[cfg(windows)]
    #[test]
    fn decodes_utf16_wsl_listing() {
        let wide: Vec<u16> = "Ubuntu\r\nUbuntu-24.04\r\n".encode_utf16().collect();
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_wsl_output(&bytes), "Ubuntu\r\nUbuntu-24.04\r\n");
        assert_eq!(decode_wsl_output(b"Ubuntu\n"), "Ubuntu\n");
    }
}
