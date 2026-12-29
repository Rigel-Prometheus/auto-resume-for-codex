//! Which Codex owns a chat: the CLI installed on this OS, or one inside a WSL distro.
//!
//! Each has its own chats, so a schedule remembers its [`CodexBackend`] and is delivered
//! through the CLI that listed the chat. The `wsl.exe` calls are in `platform::wsl`.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use crate::platform::wsl as os;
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
    /// The CLI installed inside this WSL distro (Windows host only).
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

    /// A saved backend. One this build can't read stays an unusable WSL backend, so its
    /// prompt fails instead of going to another Codex.
    pub fn from_stored(id: &str) -> Self {
        Self::parse(id).unwrap_or_else(|| Self::Wsl(id.to_owned()))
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

/// The backend of the open chat, set by `service::detect_active`: what the panel's
/// folder, skill and limit lookups use when nothing names one.
static ACTIVE: Mutex<Option<CodexBackend>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn active() -> CodexBackend {
    if let Some(backend) = lock(&ACTIVE).clone() {
        return backend;
    }
    match configured() {
        Some(backend) => backend,
        None if crate::codex::native_codex_available() => CodexBackend::Native,
        None => available_backends().into_iter().next().unwrap_or(CodexBackend::Native),
    }
}

pub fn set_active(backend: CodexBackend) {
    *lock(&ACTIVE) = Some(backend);
}

/// Forget the choice and what was found in the distros (after a settings change).
pub fn clear_active() {
    *lock(&ACTIVE) = None;
    lock(found()).clear();
    LOOK.invalidate();
}

/// What a distro had when last asked: its codex, or None (none, or it didn't work).
type Found = HashMap<String, (Instant, Option<String>)>;

fn found() -> &'static Mutex<Found> {
    static FOUND: OnceLock<Mutex<Found>> = OnceLock::new();
    FOUND.get_or_init(Mutex::default)
}

/// How long auto-detection leaves a distro without a working codex alone.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// `retry`: ask again if the distro had none last time.
fn wsl_codex(distro: &str, retry: bool) -> Option<String> {
    if let Some((_, path)) = lock(found()).get(distro) {
        if path.is_some() || !retry {
            return path.clone();
        }
    }
    let path = os::codex_path(distro);
    lock(found()).insert(distro.to_owned(), (Instant::now(), path.clone()));
    path
}

/// Whether `distro` had no codex, or failed to answer, when last asked.
fn had_none(found: &Found, distro: &str) -> bool {
    matches!(found.get(distro), Some((_, None)))
}

/// Whether to ask `distro` again: it had no codex, a while ago. True once per
/// [`RETRY_AFTER`].
fn due_again(found: &mut Found, distro: &str) -> bool {
    match found.get_mut(distro) {
        Some((at, None)) if at.elapsed() >= RETRY_AFTER => {
            *at = Instant::now();
            true
        }
        _ => false,
    }
}

/// A backend that failed to answer: auto-detection skips its distro for a while.
pub fn note_failure(backend: &CodexBackend) {
    if let CodexBackend::Wsl(distro) = backend {
        lock(found()).insert(distro.clone(), (Instant::now(), None));
    }
}

/// Look for `backend`'s codex again after it failed to start. True if it has moved (e.g. a
/// new Node version), so starting it once more is worth it.
pub fn codex_moved(backend: &CodexBackend) -> bool {
    let CodexBackend::Wsl(distro) = backend else { return false };
    let Some((_, Some(old))) = lock(found()).remove(distro) else { return false };
    wsl_codex(distro, true).is_some_and(|new| new != old)
}

/// Wait until `backend` answers, for up to about two minutes: a stopped distro can take a
/// while to start (e.g. right after the computer did). Always true for this computer's own.
pub fn wait_ready(backend: &CodexBackend) -> bool {
    backend.distro().is_none_or(os::wait_ready)
}

/// Explicit backend from `AUTO_RESUME_WSL_DISTRO` or the `wsl_distro` setting.
/// `None` means auto-detect.
pub fn configured() -> Option<CodexBackend> {
    let raw = std::env::var(DISTRO_ENV).ok().filter(|v| !v.trim().is_empty()).or_else(|| {
        crate::store::Store::open().ok().and_then(|s| s.wsl_distro()).filter(|v| !v.trim().is_empty())
    })?;
    CodexBackend::parse(&raw)
}

/// Check a `wsl_distro` setting and spell it as it is saved: "" (auto), "native", or
/// "wsl:<distro>" with the installed distro's own spelling.
pub fn checked_setting(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        return Ok(String::new());
    }
    match CodexBackend::parse(value) {
        Some(CodexBackend::Native) => Ok(CodexBackend::Native.as_id()),
        Some(CodexBackend::Wsl(name)) => os::distros()
            .into_iter()
            .find(|d| d.eq_ignore_ascii_case(&name))
            .map(|d| CodexBackend::Wsl(d).as_id())
            .with_context(|| format!("no WSL distro named `{name}` on this computer")),
        None => bail!("choose auto, native, or a WSL distro name"),
    }
}

/// The running distros with a codex of their own; None if `wsl.exe` didn't answer. One
/// that had none is asked again on the side, for the next look-up: a distro used without
/// Codex shouldn't cost a wait every minute.
fn look_up() -> Option<Vec<String>> {
    let mut running = os::running_distros()?;
    for distro in &running {
        if due_again(&mut lock(found()), distro) {
            let distro = distro.clone();
            std::thread::spawn(move || wsl_codex(&distro, true));
        }
    }
    running.retain(|d| wsl_codex(d, false).is_some());
    Some(running)
}

/// How long the desktop app waits for a look-up before it goes on without it. Reached
/// only while WSL is slow or still starting; "WSL chats" in the settings turns it all off.
const LOOK_WAIT: Duration = Duration::from_secs(5);
/// How long a completed desktop look-up is reused without waiting on `wsl.exe` again.
const LOOK_FRESH: Duration = Duration::from_secs(10);

/// Set by the desktop app, which must not keep the user waiting. The command line waits
/// for the answer: it runs once and has no earlier one.
static IN_BACKGROUND: AtomicBool = AtomicBool::new(false);

/// From now on look-ups don't hold up the caller; the first one starts here.
pub fn look_in_background() {
    IN_BACKGROUND.store(true, Ordering::Relaxed);
    if configured().is_none() && os::any_installed() {
        LOOK.start(look_up);
    }
}

/// Whether this computer has a WSL distro, running or not. Instant; starts nothing.
pub fn installed() -> bool {
    os::any_installed()
}

static LOOK: Look = Look::new(LOOK_WAIT, LOOK_FRESH);

/// The look-up for running distros: one at a time, on its own thread.
struct Look {
    wait: Duration,
    fresh: Duration,
    state: Mutex<LookState>,
    done: Condvar,
}

struct LookState {
    running: bool,
    /// The last look-up was slow, so nobody waits for the next.
    slow: bool,
    /// When the last look-up completed (None: never completed or invalidated).
    updated: Option<Instant>,
    /// The last answer.
    distros: Vec<String>,
}

impl Look {
    const fn new(wait: Duration, fresh: Duration) -> Self {
        Self {
            wait,
            fresh,
            state: Mutex::new(LookState { running: false, slow: false, updated: None, distros: Vec::new() }),
            done: Condvar::new(),
        }
    }

    fn invalidate(&self) {
        lock(&self.state).updated = None;
    }

    /// Forget an answer older than `age`.
    fn expire(&self, age: Duration) {
        let mut state = lock(&self.state);
        if state.updated.is_some_and(|at| at.elapsed() > age) {
            state.updated = None;
        }
    }

    fn start(&'static self, look_up: fn() -> Option<Vec<String>>) {
        if std::mem::replace(&mut lock(&self.state).running, true) {
            return;
        }
        std::thread::spawn(move || {
            let began = Instant::now();
            let answer = std::panic::catch_unwind(look_up).ok().flatten();
            let mut state = lock(&self.state);
            state.running = false;
            state.slow = began.elapsed() > self.wait;
            if let Some(distros) = answer {
                state.distros = distros;
                state.updated = Some(Instant::now());
            }
            self.done.notify_all();
        });
    }

    /// Look again and give the answer; in desktop mode, a fresh result returns immediately
    /// without waiting on `wsl.exe`, and a slow look-up falls back to the last answer.
    fn distros(&'static self, look_up: fn() -> Option<Vec<String>>) -> Vec<String> {
        self.distros_in(IN_BACKGROUND.load(Ordering::Relaxed), look_up)
    }

    fn distros_in(&'static self, background: bool, look_up: fn() -> Option<Vec<String>>) -> Vec<String> {
        if background && !self.fresh.is_zero() {
            let state = lock(&self.state);
            if state.updated.is_some_and(|at| at.elapsed() < self.fresh) {
                return state.distros.clone();
            }
        }
        self.start(look_up);
        let state = lock(&self.state);
        let state = if !background {
            self.done.wait_while(state, |s| s.running).unwrap_or_else(|e| e.into_inner())
        } else if state.slow {
            state
        } else {
            let (mut state, _) = self
                .done
                .wait_timeout_while(state, self.wait, |s| s.running)
                .unwrap_or_else(|e| e.into_inner());
            state.slow |= state.running;
            state
        };
        state.distros.clone()
    }
}

/// The Codex CLIs usable now: this OS's, and those in *running* WSL distros. A stopped
/// distro is never started just to look (the app's own WSL connection keeps its running).
pub fn available_backends() -> Vec<CodexBackend> {
    let mut out = Vec::new();
    if crate::codex::native_codex_available() {
        out.push(CodexBackend::Native);
    }
    if os::any_installed() {
        // The answer may be an old one, from before a distro stopped responding.
        let distros = LOOK.distros(look_up);
        let found = lock(found());
        out.extend(distros.into_iter().filter(|d| !had_none(&found, d)).map(CodexBackend::Wsl));
    }
    if out.is_empty() {
        out.push(CodexBackend::Native);
    }
    out
}

/// The backends whose chats are shown: the configured one, else all available.
pub fn backends_in_use() -> Vec<CodexBackend> {
    configured().map_or_else(available_backends, |b| vec![b])
}

/// Whether `backend` is (still) one of them, by an answer no older than a second.
pub fn still_in_use(backend: &CodexBackend) -> bool {
    LOOK.expire(Duration::from_secs(1));
    backends_in_use().contains(backend)
}

/// Path of the `codex` that `backend` runs, for `doctor`.
pub fn codex_path_for(backend: &CodexBackend) -> Result<String> {
    match backend {
        CodexBackend::Native => Ok(crate::codex::resolve_codex()?.display().to_string()),
        CodexBackend::Wsl(distro) => required_wsl_codex(distro),
    }
}

fn required_wsl_codex(distro: &str) -> Result<String> {
    wsl_codex(distro, true).with_context(|| {
        format!("no Linux Codex CLI found in the WSL distro `{distro}` (install it there and run `codex login`)")
    })
}

/// Start `codex` for `backend`. Callers append subcommands and arguments as usual.
pub fn command_for(backend: &CodexBackend) -> Result<Command> {
    command_in(backend, None)
}

/// Start `codex` for `backend` in `cwd`.
pub fn command_in(backend: &CodexBackend, cwd: Option<&str>) -> Result<Command> {
    let cwd = cwd.filter(|d| !d.trim().is_empty());
    match backend {
        CodexBackend::Native => {
            let mut cmd = crate::codex::native_command()?;
            if let Some(dir) = cwd.filter(|d| std::path::Path::new(d).is_dir()) {
                cmd.current_dir(dir);
            }
            Ok(cmd)
        }
        CodexBackend::Wsl(distro) => {
            let codex = required_wsl_codex(distro)?;
            let cwd = cwd.map(|d| map_cwd_for_backend(d, backend));
            Ok(os::codex_command(distro, &codex, cwd.as_deref()))
        }
    }
}

/// `/mnt/c/foo` as `C:\foo`: a Windows drive as WSL mounts it by default.
pub fn drive_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/mnt/")?;
    let drive = rest.chars().next().filter(char::is_ascii_alphabetic)?;
    let tail = &rest[1..];
    (tail.is_empty() || tail.starts_with('/'))
        .then(|| format!("{}:\\{}", drive.to_ascii_uppercase(), tail.trim_start_matches('/').replace('/', "\\")))
}

/// The path a file has inside `distro`: `C:\foo` is `/mnt/c/foo`, `\\wsl$\<distro>\x` is
/// `/x`, and a Linux path stays. None if the distro can't reach it (another distro, a
/// network share).
pub fn win_to_wsl(path: &str, distro: &str) -> Option<String> {
    if path.starts_with('/') {
        return Some(path.to_owned());
    }
    // `std::fs::canonicalize` on Windows produces `\\?\C:\...` or `\\?\UNC\wsl$\...`.
    let raw = path.replace('\\', "/");
    let slash = match raw.strip_prefix("//?/UNC/") {
        Some(rest) => format!("//{rest}"),
        None => raw.strip_prefix("//?/").unwrap_or(&raw).to_owned(),
    };
    for host in ["wsl$", "wsl.localhost"] {
        let prefix = format!("//{host}/{distro}/");
        if slash.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(&prefix)) {
            return Some(format!("/{}", &slash[prefix.len()..]));
        }
    }
    let b = slash.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/')
        .then(|| format!("/mnt/{}{}", b[0].to_ascii_lowercase() as char, &slash[2..]))
}

/// The Windows spelling of a path inside `distro`.
pub fn wsl_to_win(path: &str, distro: &str) -> String {
    if !path.starts_with('/') {
        return path.to_owned();
    }
    drive_path(path)
        .unwrap_or_else(|| format!(r"\\wsl$\{distro}\{}", path.trim_start_matches('/').replace('/', "\\")))
}

/// `cwd` as `backend` spells it; one it can't reach stays as it is (and is then refused).
pub fn map_cwd_for_backend(cwd: &str, backend: &CodexBackend) -> String {
    prompt_path(cwd, backend).unwrap_or_else(|| cwd.to_owned())
}

/// The path to name in a prompt for a file chosen on this computer.
pub fn prompt_path(path: &str, backend: &CodexBackend) -> Option<String> {
    match backend {
        CodexBackend::Native => Some(path.to_owned()),
        CodexBackend::Wsl(distro) => win_to_wsl(path, distro),
    }
}

/// `path`, reported by `backend`, as this computer spells it.
pub fn display_path(path: &str, backend: &CodexBackend) -> String {
    match backend {
        CodexBackend::Native => path.to_owned(),
        CodexBackend::Wsl(distro) => wsl_to_win(path, distro),
    }
}

/// Whether `path` is a directory on `backend`'s filesystem.
pub fn path_is_dir(backend: &CodexBackend, path: &str) -> bool {
    match backend {
        CodexBackend::Native => std::path::Path::new(path).is_dir(),
        CodexBackend::Wsl(distro) => win_to_wsl(path, distro).is_some_and(|p| os::is_dir(distro, &p)),
    }
}

/// Whether `path` is a regular file on `backend`'s filesystem.
pub fn path_is_file(backend: &CodexBackend, path: &str) -> bool {
    match backend {
        CodexBackend::Native => std::path::Path::new(path).is_file(),
        CodexBackend::Wsl(distro) => win_to_wsl(path, distro).is_some_and(|p| os::is_file(distro, &p)),
    }
}

/// Create `path` (and ancestors) on `backend`'s filesystem.
pub fn create_dir_all(backend: &CodexBackend, path: &str) -> bool {
    match backend {
        CodexBackend::Native => std::fs::create_dir_all(path).is_ok(),
        CodexBackend::Wsl(distro) => win_to_wsl(path, distro).is_some_and(|p| os::create_dir_all(distro, &p)),
    }
}

/// Create `path` only if it does not exist yet.
pub fn create_dir_exclusive(backend: &CodexBackend, path: &str) -> bool {
    match backend {
        CodexBackend::Native => std::fs::create_dir(path).is_ok(),
        CodexBackend::Wsl(distro) => win_to_wsl(path, distro).is_some_and(|p| os::create_dir(distro, &p)),
    }
}

/// Home folder of `backend` as that backend spells it.
pub fn home_dir(backend: &CodexBackend) -> Option<String> {
    static HOMES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    let CodexBackend::Wsl(distro) = backend else {
        return crate::platform::current().home_dir().map(|p| p.to_string_lossy().into_owned());
    };
    if let Some((_, home)) = lock(&HOMES).iter().find(|(d, _)| d == distro) {
        return Some(home.clone());
    }
    let home = os::home_dir(distro)?;
    lock(&HOMES).push((distro.clone(), home.clone()));
    Some(home)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_distro_without_codex_is_asked_again_once_a_while() {
        let Some(long_ago) = Instant::now().checked_sub(RETRY_AFTER * 2) else { return };
        let mut found = Found::from([
            ("none".into(), (long_ago, None)),
            ("recent".into(), (Instant::now(), None)),
            ("has".into(), (long_ago, Some("/usr/bin/codex".into()))),
        ]);
        assert!(due_again(&mut found, "none"));
        assert!(had_none(&found, "none") && !had_none(&found, "has") && !had_none(&found, "new"));
        for distro in ["none", "recent", "has", "new"] {
            assert!(!due_again(&mut found, distro), "{distro}");
        }
    }

    #[test]
    fn a_slow_look_up_holds_nobody_up_twice() {
        const WAIT: Duration = Duration::from_millis(500);
        fn slow() -> Option<Vec<String>> {
            std::thread::sleep(WAIT * 3);
            Some(vec!["Ubuntu".into()])
        }
        static LOOK: Look = Look::new(WAIT, Duration::ZERO);
        // The command line waits for the answer.
        assert_eq!(LOOK.distros(|| Some(vec!["Debian".into()])), ["Debian"]);
        IN_BACKGROUND.store(true, Ordering::Relaxed);
        let began = Instant::now();
        assert_eq!(LOOK.distros(slow), ["Debian"]);
        assert!(began.elapsed() < WAIT * 2);
        let began = Instant::now();
        assert_eq!(LOOK.distros(slow), ["Debian"]);
        assert!(began.elapsed() < WAIT / 2);
        // Its answer is used once it is there, and stays if the next gets none.
        drop(LOOK.done.wait_while(lock(&LOOK.state), |s| s.running).unwrap());
        assert_eq!(LOOK.distros(|| None), ["Ubuntu"]);
        IN_BACKGROUND.store(false, Ordering::Relaxed);
    }

    #[test]
    fn desktop_look_up_reuses_a_fresh_answer_until_invalidated() {
        use std::sync::atomic::AtomicUsize;
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static LOOK: Look = Look::new(Duration::from_secs(1), Duration::from_secs(60));
        fn count() -> Option<Vec<String>> {
            let n = CALLS.fetch_add(1, Ordering::SeqCst) + 1;
            Some(vec![format!("Distro-{n}")])
        }
        assert_eq!(LOOK.distros_in(true, count), ["Distro-1"]);
        // Reused immediately without running `count` again.
        assert_eq!(LOOK.distros_in(true, count), ["Distro-1"]);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        // A recent answer isn't forgotten; an older one is.
        LOOK.expire(Duration::from_secs(60));
        assert_eq!(LOOK.distros_in(true, count), ["Distro-1"]);
        std::thread::sleep(Duration::from_millis(5));
        LOOK.expire(Duration::from_millis(1));
        assert_eq!(LOOK.distros_in(true, count), ["Distro-2"]);
        // Invalidation forces a fresh look-up.
        LOOK.invalidate();
        assert_eq!(LOOK.distros_in(true, count), ["Distro-3"]);
        assert_eq!(CALLS.load(Ordering::SeqCst), 3);
    }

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

    fn to_wsl(path: &str, distro: &str) -> String {
        win_to_wsl(path, distro).unwrap()
    }

    #[test]
    fn an_unreadable_saved_backend_never_becomes_native() {
        assert_eq!(CodexBackend::from_stored("native"), CodexBackend::Native);
        assert_eq!(CodexBackend::from_stored("wsl:Ubuntu"), CodexBackend::Wsl("Ubuntu".into()));
        for odd in ["ssh:host", "wsl:", "auto"] {
            assert!(CodexBackend::from_stored(odd).is_wsl(), "{odd}");
        }
    }

    #[test]
    fn checks_the_setting() {
        assert_eq!(checked_setting(" Auto ").unwrap(), "");
        assert_eq!(checked_setting("Native").unwrap(), "native");
        assert!(checked_setting("ssh:host").is_err());
        assert!(checked_setting("wsl:no-such-distro").is_err());
    }

    #[test]
    fn paths_a_distro_cannot_reach_are_refused() {
        // Refused before anything runs in the distro.
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        assert!(!create_dir_all(&wsl, r"\\server\share\x"));
        assert_eq!(win_to_wsl(r"\\wsl$\Debian\home\a", "Ubuntu"), None);
        assert_eq!(win_to_wsl(r"\\server\share\a.txt", "Ubuntu"), None);
        assert_eq!(wsl_to_win("/mnt/c/work/a.txt", "Ubuntu"), r"C:\work\a.txt");
        assert_eq!(wsl_to_win("/mnt/data/a.txt", "Ubuntu"), r"\\wsl$\Ubuntu\mnt\data\a.txt");
    }

    #[test]
    fn translates_windows_and_wsl_paths() {
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        assert_eq!(to_wsl(r"C:\Users\felip\project", "Ubuntu"), "/mnt/c/Users/felip/project");
        assert_eq!(to_wsl(r"\\wsl$\Ubuntu\home\estevanatto\projects\app", "Ubuntu"), "/home/estevanatto/projects/app");
        assert_eq!(to_wsl(r"\\wsl.localhost\Ubuntu\home\estevanatto\app", "Ubuntu"), "/home/estevanatto/app");
        assert_eq!(to_wsl(r"\\?\UNC\wsl$\Ubuntu\home\estevanatto\app", "Ubuntu"), "/home/estevanatto/app");
        assert_eq!(to_wsl(r"\\?\C:\work\app", "Ubuntu"), "/mnt/c/work/app");
        assert_eq!(to_wsl("/home/estevanatto/app", "Ubuntu"), "/home/estevanatto/app");
        assert_eq!(wsl_to_win("/home/estevanatto/projects/app", "Ubuntu"), r"\\wsl$\Ubuntu\home\estevanatto\projects\app");
        assert_eq!(map_cwd_for_backend(r"C:\work", &wsl), "/mnt/c/work");
        assert_eq!(display_path("/home/estevanatto/app", &wsl), r"\\wsl$\Ubuntu\home\estevanatto\app");
        assert_eq!(map_cwd_for_backend(r"C:\work", &CodexBackend::Native), r"C:\work");
        assert_eq!(display_path("/home/estevanatto/app", &CodexBackend::Native), "/home/estevanatto/app");
    }
}
