//! UI-facing service layer: active-session detection and schedule creation.
//! The Tauri quick-action button calls these functions; the CLI keeps its own
//! argument parsing for now.

use crate::codex::{self, AppServer};
use crate::header::{self, Route};
use crate::model::{FireKind, NewSession, RecentSessionRun, Schedule, ScheduleState};
use crate::platform;
use crate::store::Store;
use crate::wsl::CodexBackend;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use uuid::Uuid;

/// Which warm app-server a read uses. Chat detection and the reset-time read run at
/// the same moment (both on panel open) and the reset read is a slower network
/// call, so each has its own server rather than queueing behind one lock.
#[derive(Clone, Copy)]
enum Warm {
    Threads,
    Limits,
}

/// One server per backend, each behind its own lock: two are read side by side.
type Servers = Mutex<HashMap<CodexBackend, Arc<Mutex<Option<AppServer>>>>>;

fn warm_servers(slot: Warm) -> &'static Servers {
    static THREADS: OnceLock<Servers> = OnceLock::new();
    static LIMITS: OnceLock<Servers> = OnceLock::new();
    match slot {
        Warm::Threads => &THREADS,
        Warm::Limits => &LIMITS,
    }
    .get_or_init(Mutex::default)
}

/// Drop every warm read-only app-server (e.g. after switching the Codex executable).
pub fn clear_warm_servers() {
    for slot in [Warm::Threads, Warm::Limits] {
        warm_servers(slot).lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn drop_warm_server(slot: Warm, backend: &CodexBackend) {
    warm_servers(slot).lock().unwrap_or_else(|e| e.into_inner()).remove(backend);
}

/// The WSL backends with a live connection for reading chats. Their distros are running,
/// so reading them now starts none.
fn connected_wsl() -> Vec<CodexBackend> {
    let servers = warm_servers(Warm::Threads).lock().unwrap_or_else(|e| e.into_inner()).clone();
    servers
        .into_iter()
        .filter(|(b, server)| {
            // One in use is left out: it is read once the look-up has named it.
            b.is_wsl() && server.try_lock().is_ok_and(|mut s| s.as_mut().is_some_and(AppServer::is_alive))
        })
        .map(|(b, _)| b)
        .collect()
}

/// Reuse a warm read-only `codex app-server` across GUI panel opens so we don't
/// pay a 1.5–2.5 s process spawn + handshake penalty every time the panel opens.
/// The server exits when this app does (its stdin closes).
fn with_read_app_server_for<T>(
    slot: Warm,
    backend: &CodexBackend,
    mut f: impl FnMut(&mut AppServer) -> Result<T>,
) -> Result<T> {
    let servers = warm_servers(slot);
    let server = servers.lock().unwrap_or_else(|e| e.into_inner()).entry(backend.clone()).or_default().clone();
    let mut guard = server.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(app) = guard.as_mut() {
        if let Ok(v) = f(app) {
            return Ok(v);
        }
        // Broken pipe or crashed server: reconnect cleanly once.
        *guard = None;
    }
    let mut fresh = AppServer::start_for(backend.clone()).context("start read-only app-server")?;
    let out = f(&mut fresh)?;
    *guard = Some(fresh);
    Ok(out)
}

/// Read only through an already-live warm server; never spawns a new process (so a
/// speculative WSL read cannot cold-boot a stopped distro).
fn try_existing_app_server_for<T>(
    slot: Warm,
    backend: &CodexBackend,
    mut f: impl FnMut(&mut AppServer) -> Result<T>,
) -> Result<T> {
    let servers = warm_servers(slot);
    let server = servers.lock().unwrap_or_else(|e| e.into_inner()).get(backend).cloned();
    let Some(server) = server else {
        bail!("no warm app-server for {}", backend.as_id());
    };
    let mut guard = server.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(app) = guard.as_mut() {
        match f(app) {
            Ok(v) => return Ok(v),
            Err(e) => {
                *guard = None;
                return Err(e);
            }
        }
    }
    bail!("no warm app-server for {}", backend.as_id())
}

/// Read from a backend the look-up named. That answer can be some seconds old, so without a
/// live connection a WSL distro is looked up again first: connecting would start it.
fn read_listed<T>(backend: &CodexBackend, mut f: impl FnMut(&mut AppServer) -> Result<T>) -> Result<T> {
    if backend.is_wsl() {
        if let Ok(v) = try_existing_app_server_for(Warm::Threads, backend, &mut f) {
            return Ok(v);
        }
        if !crate::wsl::still_in_use(backend) {
            bail!("{} is no longer running", backend.as_id());
        }
    }
    with_read_app_server_for(Warm::Threads, backend, f)
}

/// Run a read on every backend in use, side by side. Those that fail are skipped; an
/// error only when all do.
fn read_all<T: Send>(
    backends: &[CodexBackend],
    f: impl Fn(&mut AppServer) -> Result<T> + Sync,
) -> Result<Vec<(CodexBackend, T)>> {
    read_side_by_side(&[], || backends.to_vec(), |b, _| read_listed(b, &f))
}

/// Read every backend `look_up` names, side by side. The `early` ones start before it has
/// answered (`speculative == true`), so that it holds up only the others; one it doesn't
/// name is dropped. A speculative WSL read that fails though `look_up` *does* confirm the
/// distro is retried normally (`speculative == false`); the native one was a full read.
fn read_side_by_side<T: Send>(
    early: &[CodexBackend],
    look_up: impl FnOnce() -> Vec<CodexBackend>,
    read: impl Fn(&CodexBackend, bool) -> Result<T> + Sync,
) -> Result<Vec<(CodexBackend, T)>> {
    let read = &read;
    let (backends, results): (Vec<CodexBackend>, Vec<Result<T>>) = std::thread::scope(|s| {
        let start = |b: CodexBackend, speculative: bool| {
            (b.clone(), (speculative, s.spawn(move || read(&b, speculative))))
        };
        let mut jobs: HashMap<_, _> = early.iter().cloned().map(|b| start(b, true)).collect();
        let mut seen = std::collections::HashSet::new();
        let backends: Vec<CodexBackend> = look_up().into_iter().filter(|b| seen.insert(b.clone())).collect();
        for b in &backends {
            if !jobs.contains_key(b) {
                let (b, job) = start(b.clone(), false);
                jobs.insert(b, job);
            }
        }
        // Collect results; any speculative job that failed on a confirmed backend gets one
        // normal retry (in parallel across all such backends).
        let mut settled: HashMap<CodexBackend, Result<T>> = HashMap::new();
        let mut retries = Vec::new();
        for b in &backends {
            match jobs.remove(b) {
                Some((speculative, job)) => match job.join() {
                    Ok(Ok(v)) => {
                        settled.insert(b.clone(), Ok(v));
                    }
                    Ok(Err(_)) if speculative && b.is_wsl() => {
                        let b = b.clone();
                        retries.push((b.clone(), s.spawn(move || read(&b, false))));
                    }
                    Ok(Err(e)) => {
                        settled.insert(b.clone(), Err(e));
                    }
                    Err(_) => {
                        settled.insert(b.clone(), Err(anyhow::anyhow!("reading from Codex panicked")));
                    }
                },
                None => {
                    settled.insert(b.clone(), Err(anyhow::anyhow!("reading from Codex panicked")));
                }
            }
        }
        for (b, job) in retries {
            let res = job.join().unwrap_or_else(|_| Err(anyhow::anyhow!("reading from Codex panicked")));
            settled.insert(b, res);
        }
        let results = backends
            .iter()
            .map(|b| {
                settled
                    .remove(b)
                    .unwrap_or_else(|| Err(anyhow::anyhow!("reading from Codex panicked")))
            })
            .collect();
        (backends, results)
    });
    let mut out = Vec::new();
    let mut first_error = None;
    for (backend, result) in backends.into_iter().zip(results) {
        match result {
            Ok(v) => out.push((backend, v)),
            Err(e) => {
                crate::wsl::note_failure(&backend);
                first_error.get_or_insert(e);
            }
        }
    }
    match first_error {
        Some(e) if out.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// The command that installs the Codex CLI, when that is what's missing: no `codex` on this
/// computer, none in a running WSL distro, and no WSL one chosen in the settings.
pub fn codex_setup() -> Option<&'static str> {
    let command = platform::current().codex_install_command()?;
    let missing = !codex::native_codex_available()
        && crate::wsl::backends_in_use().iter().all(|b| *b == CodexBackend::Native);
    missing.then_some(command)
}

/// See `DetectPayload::setup_command`.
fn windows_chat_setup(
    screen: header::ScreenKind,
    known: bool,
    backends: &[CodexBackend],
) -> Option<&'static str> {
    let read = !matches!(
        screen,
        header::ScreenKind::NewSession | header::ScreenKind::Unavailable | header::ScreenKind::Loading
    );
    if known || !read || backends.contains(&CodexBackend::Native) {
        return None;
    }
    platform::current().codex_install_command()
}

/// The recent chats of every backend in use, newest first, and who owns each.
pub struct Chats {
    pub threads: Vec<codex::ThreadSummary>,
    /// The backends that answered.
    pub backends: Vec<CodexBackend>,
    owners: HashMap<String, CodexBackend>,
}

impl Chats {
    pub fn read() -> Result<Self> {
        Ok(Self::read_timed()?.0)
    }

    /// And what took how long, for the log.
    fn read_timed() -> Result<(Self, String)> {
        let began = Instant::now();
        // Asking `wsl.exe` which distros run takes about as long as reading a chat list, so
        // the lists sure to be needed are read meanwhile.
        let mut early = Vec::new();
        if crate::wsl::configured().is_none() {
            if codex::native_codex_available() {
                early.push(CodexBackend::Native);
            }
            early.extend(connected_wsl());
        }
        let looked = Cell::new(0);
        let look_up = || {
            let backends = crate::wsl::backends_in_use();
            looked.set(began.elapsed().as_millis());
            backends
        };
        let lists = read_side_by_side(&early, look_up, |b, speculative| {
            // Speculative WSL reads must never cold-boot a distro that may have just stopped.
            let list = if speculative && b.is_wsl() {
                try_existing_app_server_for(Warm::Threads, b, |app| app.thread_list(None))?
            } else {
                read_listed(b, |app| app.thread_list(None))?
            };
            Ok((list, began.elapsed().as_millis()))
        })?;
        let mut spent = format!("which Codex {}", looked.get());
        for (backend, (_, millis)) in &lists {
            let whose = if backend.is_wsl() { "WSL" } else { "own" };
            spent += &format!(", {whose} chats {millis}");
        }
        Ok((Self::merge(lists.into_iter().map(|(b, (list, _))| (b, list)).collect()), spent))
    }

    fn merge(lists: Vec<(CodexBackend, Vec<codex::ThreadSummary>)>) -> Self {
        let mut chats = Self { threads: Vec::new(), backends: Vec::new(), owners: HashMap::new() };
        for (backend, list) in lists {
            for t in list {
                // Listed twice when a distro shares the Windows store: the first one keeps it.
                if !chats.owners.contains_key(&t.id) {
                    chats.owners.insert(t.id.clone(), backend.clone());
                    chats.threads.push(t);
                }
            }
            chats.backends.push(backend);
        }
        if chats.backends.len() > 1 {
            chats.threads.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
        }
        chats
    }

    pub fn owner(&self, id: &str) -> Option<&CodexBackend> {
        self.owners.get(id)
    }
}

/// Which backends listed a chat or project in a folder, so the panel's lookups for that
/// folder (skills, MCP, models) go to the right Codex.
static FOLDERS: Mutex<BTreeMap<String, Vec<CodexBackend>>> = Mutex::new(BTreeMap::new());

fn remember_folder(folder: &str, backend: &CodexBackend) {
    let mut folders = FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    let owners = folders.entry(folder.to_owned()).or_default();
    if !owners.contains(backend) {
        owners.push(backend.clone());
    }
}

fn backend_for_folder(folder: Option<&str>) -> CodexBackend {
    backend_for_folder_or(folder, crate::wsl::active())
}

/// The backend the panel names, unless only another one has the folder; else the folder's.
fn asked_backend(folder: Option<&str>, asked: Option<CodexBackend>) -> CodexBackend {
    backend_for_folder_or(folder, asked.unwrap_or_else(crate::wsl::active))
}

/// `active` if it has the folder too, or if no backend is known to have it.
fn backend_for_folder_or(folder: Option<&str>, active: CodexBackend) -> CodexBackend {
    let folders = FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    match folder.and_then(|f| folders.get(f)) {
        Some(owners) if !owners.contains(&active) => owners.first().cloned().unwrap_or(active),
        _ => active,
    }
}

/// The backend to schedule a chat through, for the command line (the panel knows it).
pub fn backend_of_thread(id: &str) -> Result<CodexBackend> {
    let backends = crate::wsl::backends_in_use();
    if let [only] = backends.as_slice() {
        return Ok(only.clone());
    }
    let has = |list: &[codex::ThreadSummary]| list.iter().any(|t| t.id == id);
    let recent = read_all(&backends, |app| Ok(has(&app.thread_list(None)?)))?;
    let found = match recent.into_iter().find(|(_, has)| *has) {
        Some(hit) => Some(hit),
        None => read_all(&backends, |app| Ok(has(&app.thread_list_all(10)?)))?.into_iter().find(|(_, has)| *has),
    };
    found.map(|(b, _)| b).with_context(|| unclear_backend("this chat", &backends))
}

/// The backend to start a new session through, for the command line: the one with a
/// project in that folder.
pub fn backend_of_project(cwd: &str) -> Result<CodexBackend> {
    let backends = crate::wsl::backends_in_use();
    if let [only] = backends.as_slice() {
        return Ok(only.clone());
    }
    backends
        .iter()
        .find(|b| codex::require_project_for(b, &crate::wsl::map_cwd_for_backend(cwd, b)).is_ok())
        .cloned()
        .with_context(|| unclear_backend("a project in that folder", &backends))
}

fn unclear_backend(what: &str, backends: &[CodexBackend]) -> String {
    let ids: Vec<_> = backends.iter().map(CodexBackend::as_id).collect();
    format!("no Codex here lists {what}; choose one with --backend ({})", ids.join(", "))
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadOption {
    pub id: String,
    /// Backend that owns this thread (`native` or `wsl:<distro>`).
    pub backend: String,
    pub name: String,
    pub source: Option<String>,
    pub cwd: Option<String>,
    pub updated_at: Option<i64>,
    pub scheduled: bool,
    pub scheduled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct NewSessionContext {
    /// Workspace folder matched from Codex Desktop's active New Session tab controls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Folders that match the tab's workspace name equally well (two folders with the
    /// same name). Then `cwd` is left out and the panel asks which one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cwd_choices: Vec<String>,
    /// Active collaboration mode detected on the New Session tab ("plan" or "goal").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Active sandbox mode detected on the New Session tab ("read-only" or "workspace-write").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectPayload {
    /// Backend of the open chat (`native` or `wsl:<distro>`), else the one new sessions use.
    pub backend: String,
    /// Which route identified the chat: "title", "header" or "none".
    pub route: String,
    /// Which screen Codex Desktop appears to be showing: "chat", "new_session", "other", or "unavailable".
    pub screen: header::ScreenKind,
    /// The text that was matched (window title or chat header). Never an app-only title.
    pub title: Option<String>,
    pub title_error: Option<String>,
    pub tier: Option<String>,
    pub confidence: Option<f32>,
    pub resolved: Option<ThreadOption>,
    pub ambiguous: bool,
    pub candidates: Vec<ThreadOption>,
    /// The best match and any chat matching nearly as well (the same name): the
    /// chooser lists these first. Weaker partial matches in `candidates` are not.
    pub same_name: Vec<String>,
    pub threads: Vec<ThreadOption>,
    /// Best-effort workspace/mode/sandbox mirrored from the New Session tab when `screen == "new_session"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_session_context: Option<NewSessionContext>,
    /// Whether the text in Codex's message box can be read here, and that text if it was
    /// read along with the chat (else the panel asks for it).
    pub reads_prompt_box: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_box: Option<platform::PromptBox>,
    /// The command that installs the Codex CLI, when the open chat isn't known and only WSL's
    /// Codex was found: it may be a Windows chat, or not a Codex one (a ChatGPT chat).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_command: Option<&'static str>,
    /// A user detection profile that was rejected (the built-in one is used).
    pub profile_error: Option<String>,
    /// Why no chat was found, or none for certain, for the log (see `Detection::failure`).
    #[serde(skip)]
    pub failure: Option<String>,
    /// Which step was done after how many milliseconds, for the log.
    #[serde(skip)]
    pub timing: String,
}

/// The reset time, read separately from detection: the rate-limit call goes over
/// the network and is the slow part, so the panel shows the chat without waiting.
#[derive(Debug, Clone, Serialize)]
pub struct ResetInfo {
    /// When an after-reset schedule would fire (the scheduler's gate: the binding
    /// reset plus its margin).
    pub reset_at: DateTime<Utc>,
    /// True when the account is currently at a usage limit.
    pub limited: bool,
}

/// Read-only rate-limit call for the panel's timing chip.
pub fn reset_info(backend: Option<CodexBackend>) -> Result<ResetInfo> {
    let known = backend.is_some();
    let active = backend.unwrap_or_else(crate::wsl::active);
    let read = |b: &CodexBackend| with_read_app_server_for(Warm::Limits, b, |app| app.limits());
    let l = match read(&active) {
        Ok(l) => l,
        // Before a chat is known this is a guess: the Windows CLI may be installed but
        // signed out, with Codex used only in WSL.
        Err(e) if !known && crate::wsl::configured().is_none() => crate::wsl::available_backends()
            .iter()
            .filter(|b| **b != active)
            .find_map(|b| read(b).ok())
            .ok_or(e)?,
        Err(e) => return Err(e),
    };
    Ok(ResetInfo {
        reset_at: l.gate_at(crate::scheduler::RESET_MARGIN_MIN),
        limited: !l.can_fire(),
    })
}

fn option(
    t: &crate::codex::ThreadSummary,
    schedules: &std::collections::HashMap<String, Option<DateTime<Utc>>>,
    backend: &CodexBackend,
) -> ThreadOption {
    ThreadOption {
        id: t.id.clone(),
        backend: backend.as_id(),
        name: t.display_title().unwrap_or_default().to_owned(),
        source: t.thread_source.clone().or_else(|| t.source.clone()),
        cwd: t.cwd.clone(),
        updated_at: t.recency_at.or(t.updated_at),
        scheduled: schedules.contains_key(&t.id),
        scheduled_at: schedules.get(&t.id).copied().flatten(),
    }
}

/// Pre-warm read-only Codex connections (and New Session vocabulary) once in the
/// background when Codex first appears, so the first panel open doesn't pay the
/// cold app-server spawn penalty. Read-only; never starts stopped WSL distros.
pub fn warm_up() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        let backends = crate::wsl::backends_in_use();
        let _ = read_all(&backends, |_| Ok(()));
        std::thread::scope(|s| {
            for b in &backends {
                s.spawn(move || {
                    let _ = codex::new_session_vocabulary_for(b);
                });
            }
        });
    });
}

/// Detect the open Codex chat by reading its header through accessibility while
/// `thread/list` runs in parallel (on a warm read-only app-server). Falls back to
/// the full picker list when the header does not resolve a single chat.
pub fn detect_active() -> Result<DetectPayload> {
    let (profile, profile_error) = header::load_profile(None);
    let p = platform::current();

    let began = Instant::now();
    // On the way, the text in Codex's message box (the panel starts with it).
    let query = platform::UiQuery {
        message_box: p.reads_prompt_box() && Store::open().is_ok_and(|s| s.prompt_box()),
        ..profile.query()
    };
    let (chats, (ui, window_read)) = std::thread::scope(|s| {
        let window = s.spawn(|| {
            let ui = p.focused_window_ui(&query);
            (ui, began.elapsed().as_millis())
        });
        let chats = Chats::read_timed();
        let gone = || (platform::UiProbe::Unavailable("window reader panicked".into()), 0);
        (chats, window.join().unwrap_or_else(|_| gone()))
    });
    let (chats, spent) = chats?;
    let threads = &chats.threads;
    for t in threads {
        if let (Some(cwd), Some(backend)) = (&t.cwd, chats.owner(&t.id)) {
            remember_folder(cwd, backend);
        }
    }
    let schedules = Store::open()
        .and_then(|s| s.scheduled_threads())
        .unwrap_or_default();
    let owner = |id: &str| chats.owner(id).cloned().unwrap_or(CodexBackend::Native);
    let mut all: Vec<ThreadOption> = threads.iter().map(|t| option(t, &schedules, &owner(&t.id))).collect();
    all.sort_by_key(|t| std::cmp::Reverse(t.updated_at));

    let mut d = header::route(
        &profile,
        false,
        || platform::TitleProbe::Unavailable(String::new()),
        |_| ui,
        threads,
        &schedules,
    );
    if d.screen == header::ScreenKind::NewSession
        && !d.unmatched_header.is_empty()
        && !read_all(&chats.backends, |app| app.thread_list_all(10))
            .is_ok_and(|lists| {
                // Every backend must have answered: the header may name any one's chat.
                let complete = lists.len() == chats.backends.len();
                complete && header::still_new_session(&d, &Chats::merge(lists).threads, &schedules)
            })
    {
        // The header names a chat older than the recent list (or the check failed):
        // not the New Session screen. Panel stays as it was before this inference.
        d.screen = header::ScreenKind::Other;
        d.composer_controls.clear();
        d.composer_names.clear();
    }
    let find = |id: &str| threads.iter().find(|t| t.id == id).map(|t| option(t, &schedules, &owner(&t.id)));
    let m = d.result.as_ref();
    let resolved = m.and_then(|m| m.resolved.as_ref()).and_then(|r| find(&r.id));
    let failure = match m {
        _ if d.screen == header::ScreenKind::NewSession => None,
        Some(m) if resolved.is_some() => {
            (m.tier != "exact").then(|| format!("chat to confirm ({}): {}", m.tier, d.failure()))
        }
        _ => Some(format!("no chat found: {}", d.failure())),
    };
    // Explain only when nothing was found at all (New Session is a valid screen, not an error).
    let title_error = if d.screen != header::ScreenKind::NewSession
        && resolved.is_none()
        && m.map_or(true, |m| m.candidates.is_empty())
    {
        d.header_error.clone().or(d.title_error.clone())
    } else {
        None
    };
    let known = resolved.is_some() || m.is_some_and(|m| m.ambiguous);
    let setup_command = windows_chat_setup(d.screen, known, &chats.backends)
        .filter(|_| crate::wsl::configured().is_none());
    // The open chat's backend; on the New Session screen, the one that has its project.
    let mut backend = resolved.as_ref().map(|t| owner(&t.id));
    let mut failure = failure;
    let new_session_context = (d.screen == header::ScreenKind::NewSession).then(|| {
        // Only the projects of the Codex selected on the screen count.
        let shown = screen_backend(d.composer_controls.iter().chain(&d.composer_names), &chats.backends);
        if let Some(b) = &shown {
            backend = Some(b.clone());
        }
        let asked: Vec<&CodexBackend> =
            chats.backends.iter().filter(|b| shown.as_ref().map_or(true, |s| s == *b)).collect();
        let read = |b: &CodexBackend, vocabulary: &codex::Vocabulary| {
            let own: Vec<_> = threads.iter().filter(|t| chats.owner(&t.id) == Some(b)).cloned().collect();
            extract_new_session_context(&d.composer_controls, &d.composer_names, vocabulary, &own)
        };
        let recognised = |c: &NewSessionContext| c.cwd.is_some() || !c.cwd_choices.is_empty();
        // What was read last time answers at once; only a screen it doesn't explain (e.g. a
        // new project) waits for a new look.
        for b in &asked {
            if let Some(context) = codex::new_session_vocabulary_at_hand(b).map(|v| read(b, &v)).filter(recognised) {
                backend = Some((*b).clone());
                return context;
            }
        }
        let vocabularies: Vec<codex::Vocabulary> = std::thread::scope(|s| {
            let jobs: Vec<_> = asked.iter().map(|b| s.spawn(|| codex::new_session_vocabulary_for(b))).collect();
            jobs.into_iter().map(|j| j.join().ok().and_then(Result::ok).unwrap_or_default()).collect()
        });
        let mut first = None;
        for (b, vocabulary) in asked.iter().zip(&vocabularies) {
            let context = read(b, vocabulary);
            if recognised(&context) {
                backend = Some((*b).clone());
                return context;
            }
            first.get_or_insert(context);
        }
        failure = Some(format!(
            "New session screen, no project recognised: {} buttons and {} other names by the message box, WSL shown {}",
            d.composer_controls.len(),
            d.composer_names.len(),
            shown.as_ref().is_some_and(CodexBackend::is_wsl)
        ));
        first.unwrap_or_default()
    });
    let backend = backend.unwrap_or_else(|| {
        let active = crate::wsl::active();
        if chats.backends.contains(&active) { active } else { chats.backends[0].clone() }
    });
    crate::wsl::set_active(backend.clone());
    Ok(DetectPayload {
        setup_command,
        backend: backend.as_id(),
        route: match d.route {
            Route::Title => "title",
            Route::Header => "header",
            Route::None => "none",
        }
        .into(),
        screen: d.screen,
        title: d.text.clone(),
        title_error,
        tier: m.map(|m| m.tier.clone()),
        confidence: m.map(|m| m.confidence),
        resolved,
        ambiguous: m.map_or(false, |m| m.ambiguous),
        candidates: m
            .map(|m| m.candidates.iter().filter_map(|c| find(&c.id)).collect())
            .unwrap_or_default(),
        same_name: m
            .and_then(|m| {
                let best = m.candidates.first()?.score;
                Some(
                    m.candidates
                        .iter()
                        .filter(|c| (best - c.score).abs() < header::TIE)
                        .map(|c| c.id.clone())
                        .collect(),
                )
            })
            .unwrap_or_default(),
        threads: all,
        new_session_context,
        reads_prompt_box: p.reads_prompt_box(),
        prompt_box: d.prompt_box,
        profile_error,
        failure,
        timing: format!(
            "{} ms ({spent}, window {window_read}{}{})",
            began.elapsed().as_millis(),
            if d.note.is_empty() { "" } else { ": " },
            d.note // counts only, never a title
        ),
    })
}

/// The backend Codex's New Session screen is set to: the WSL distro its location button
/// names ("WSL: Ubuntu", names in every language), else this computer's. That one's label
/// is translated ("This computer"), so it is never looked for. None: neither is in use.
fn screen_backend<'a>(labels: impl Iterator<Item = &'a String>, backends: &[CodexBackend]) -> Option<CodexBackend> {
    let labels: Vec<String> = labels.map(|l| crate::detection::normalize(l)).collect();
    backends
        .iter()
        .find(|b| b.is_wsl() && labels.contains(&crate::detection::normalize(&b.label())))
        .or_else(|| backends.iter().find(|b| !b.is_wsl()))
        .cloned()
}

/// Match read-only New Session composer button/popup labels against names Codex
/// reports (projects, the Plan preset, the goals feature, the sandbox values of its
/// API). No on-screen wording is written into this program: a label that matches
/// none of these is ignored. All matching happens in memory; raw labels are discarded.
fn extract_new_session_context(
    controls: &[String],
    names: &[String],
    vocabulary: &codex::Vocabulary,
    threads: &[codex::ThreadSummary],
) -> NewSessionContext {
    let projects = &vocabulary.projects;
    use crate::detection::normalize;
    use std::path::Path;

    // Build candidate (normalized_label, cwd, priority) entries. Registered projects take priority over thread cwds.
    let mut known: Vec<(String, String, u8)> = Vec::new();
    for p in projects {
        let Some(root) = p.roots.first() else {
            continue;
        };
        let n = normalize(&p.name);
        if !n.is_empty() {
            known.push((n, root.path.clone(), 2));
        }
        for r in &p.roots {
            if let Some(base) = Path::new(&r.path).file_name().and_then(|s| s.to_str()) {
                let bn = normalize(base);
                if !bn.is_empty() {
                    known.push((bn, r.path.clone(), 2));
                }
            }
        }
    }
    let mut seen_thread_cwds = std::collections::HashSet::new();
    for t in threads {
        if let Some(ref cwd) = t.cwd {
            if seen_thread_cwds.insert(cwd.clone()) {
                if let Some(base) = Path::new(cwd).file_name().and_then(|s| s.to_str()) {
                    let bn = normalize(base);
                    if !bn.is_empty() {
                        known.push((bn, cwd.clone(), 1));
                    }
                }
            }
        }
    }

    // Each control's normalized text, plus the part after its last ':' or '：'.
    let buttons = controls.len();
    let controls: Vec<Vec<String>> = controls
        .iter()
        .chain(names)
        .map(|raw| {
            let mut tokens = Vec::new();
            let full = normalize(raw);
            if !full.is_empty() {
                tokens.push(full);
            }
            if let Some((_, rhs)) = raw.rsplit_once(':').or_else(|| raw.rsplit_once('：')) {
                let sub = normalize(rhs);
                if !sub.is_empty() {
                    tokens.push(sub);
                }
            }
            tokens
        })
        .collect();

    // Every folder at the best rank: more than one means the name is ambiguous.
    let mut best: Option<(u8, usize)> = None;
    let mut best_cwds: Vec<String> = Vec::new();
    let mut names_a_project = vec![false; controls.len()];
    for (i, tokens) in controls.iter().enumerate() {
        for tok in tokens {
            for (label, cwd, prio) in &known {
                if tok == label {
                    names_a_project[i] = true;
                    let rank = (*prio, label.len());
                    if best.map_or(true, |b| rank > b) {
                        best = Some(rank);
                        best_cwds.clear();
                    }
                    if best == Some(rank) && !best_cwds.contains(cwd) {
                        best_cwds.push(cwd.clone());
                    }
                }
            }
        }
    }

    // A label "has" a name when the name appears in it as whole words, so "Plan"
    // matches a "Plan mode" button but not "Planner". Controls that named a
    // project are skipped, so a project called "Plan" doesn't switch the mode.
    let has = |tokens: &[String], name: &str| {
        let name = normalize(name);
        !name.is_empty() && tokens.iter().any(|t| format!(" {t} ").contains(&format!(" {name} ")))
    };
    let singular = |n: &String| n.strip_suffix('s').map(str::to_owned);
    let goal_names: Vec<String> = vocabulary
        .goal_names
        .iter()
        .flat_map(|n| [Some(n.clone()), singular(n)])
        .flatten()
        .collect();
    let read_only = crate::model::SessionSandbox::ReadOnly.as_str();
    let mut mode = None;
    let mut sandbox = None;
    // Only a button shows a setting: other text there may just mention one.
    for (tokens, project) in controls.iter().zip(&names_a_project).take(buttons) {
        if *project {
            continue;
        }
        if mode.is_none() {
            if vocabulary.plan_names.iter().any(|n| has(tokens, n)) {
                mode = Some("plan".into());
            } else if goal_names.iter().any(|n| has(tokens, n)) {
                mode = Some("goal".into());
            }
        }
        if sandbox.is_none() && has(tokens, read_only) {
            sandbox = Some(read_only.into());
        }
    }

    let (cwd, cwd_choices) = if best_cwds.len() == 1 {
        (best_cwds.pop(), Vec::new())
    } else {
        (None, best_cwds)
    };
    NewSessionContext {
        cwd,
        cwd_choices,
        mode,
        sandbox,
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AttachmentView {
    /// Its place in the schedule; an edit refers to it to keep it.
    pub position: usize,
    /// `file`, `mcp`, `image`, or a newer kind this build does not understand.
    pub kind: String,
    pub name: String,
    /// Present for file references; absent for embedded images, MCP refs, and unknown kinds.
    pub path: Option<String>,
    /// Present for MCP references.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<crate::attach::McpReference>,
    /// A file reference whose file no longer exists.
    pub missing: bool,
    /// An embedded image's size in bytes (0 once it has been sent or canceled).
    pub bytes: usize,
}

fn attachment_view(position: usize, a: &crate::attach::Attachment, backend: &CodexBackend) -> AttachmentView {
    use crate::attach::Attachment;
    let path = a.as_file().map(|(_, path)| crate::wsl::display_path(path, backend));
    // Looking inside a distro would start it, and lists are refreshed often: only files
    // on this computer's own drives are checked.
    let inside_distro = path.as_deref().is_some_and(|p| backend.is_wsl() && p.starts_with(r"\\"));
    let missing = !inside_distro && path.as_deref().is_some_and(|p| !std::path::Path::new(p).exists());
    AttachmentView {
        position,
        kind: a.kind().to_string(),
        name: a.name().to_string(),
        path,
        mcp: a.as_mcp().cloned(),
        missing: missing || a.is_unknown(),
        bytes: match a {
            Attachment::Image { data, .. } => data.len(),
            _ => 0,
        },
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleView {
    pub id: String,
    pub backend: String,
    pub thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_session: Option<NewSession>,
    pub message: String,
    pub fire_kind: String,
    pub fire_at: Option<DateTime<Utc>>,
    pub state: String,
    pub keep_awake: bool,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub attachments: Vec<AttachmentView>,
}

fn view(s: &Schedule, attachments: &[crate::attach::Attachment]) -> ScheduleView {
    ScheduleView {
        id: s.id.clone(),
        backend: s.backend.as_id(),
        thread_id: s.thread_id.clone(),
        new_session: s.new_session.clone(),
        message: s.message.clone(),
        fire_kind: s.fire_kind.as_str().to_string(),
        fire_at: s.fire_at,
        state: s.state.as_str().to_string(),
        keep_awake: s.keep_awake,
        created_at: s.created_at,
        last_error: s.last_error.clone(),
        attachments: attachments.iter().enumerate().map(|(i, a)| attachment_view(i, a, &s.backend)).collect(),
    }
}

#[derive(Debug, Deserialize)]
pub struct NewSchedule {
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub new_session: Option<NewSession>,
    pub message: String,
    /// `after_reset`, `now`, or `at`
    pub timing: String,
    /// Local `YYYY-MM-DD HH:MM` or RFC3339; used when timing == "at".
    pub at: Option<String>,
    pub keep_awake: bool,
    /// Files, MCP refs, and images to send with it (`keep` is not valid here).
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
    /// Backend that owns the chosen thread; omitted by older clients (then the
    /// currently detected backend is used).
    #[serde(default)]
    pub backend: Option<CodexBackend>,
}

/// An attachment as the panel sends it when saving a schedule.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttachmentInput {
    /// A file Codex reads when the prompt runs (must exist now).
    File { path: String },
    /// An MCP server, tool, or resource reference.
    Mcp { reference: crate::attach::McpReference },
    /// An image to embed: pasted, or read from disk by `inspect_attachments`.
    Image { name: String, data_url: String },
    /// When editing: keep the schedule's existing attachment at this position.
    Keep { position: usize },
}

/// Turn the panel's attachment list into stored attachments. `current` is the
/// schedule's present list (empty when creating), which `keep` refers to.
fn resolve_attachments(
    backend: &CodexBackend,
    current: &[crate::attach::Attachment],
    inputs: &[AttachmentInput],
) -> Result<Vec<crate::attach::Attachment>> {
    use crate::attach::{self, Attachment};
    let mut out = Vec::with_capacity(inputs.len());
    for input in inputs {
        let att = match input {
            AttachmentInput::File { path } => attach::file_for(backend, std::path::Path::new(path))?,
            AttachmentInput::Mcp { reference } => Attachment::Mcp(reference.normalized()?),
            AttachmentInput::Image { name, data_url } => attach::image_from_data_url(name, data_url)?,
            AttachmentInput::Keep { position } => {
                let a = current.get(*position).context("that attachment no longer exists")?;
                if matches!(a, Attachment::Image { data, .. } if data.is_empty()) {
                    bail!("that image is no longer kept; attach it again");
                }
                a.clone()
            }
        };
        // The panel drops duplicates; a repeated MCP reference adds nothing to the prompt.
        if let Attachment::Mcp(reference) = &att {
            if out.iter().any(|a| matches!(a, Attachment::Mcp(r) if r == reference)) {
                continue;
            }
        }
        out.push(att);
    }
    Ok(out)
}

/// The message as it will be sent must fit `codex queue` when it goes that way
/// (no images); with images it goes through the app-server, and Codex must offer that.
/// Refuse at once what would be refused at sending time, maybe hours later: a login that
/// isn't a ChatGPT one, or (for an existing chat) a Codex without `codex queue`. If Codex
/// can't be asked now, it is left to the sending.
pub fn check_codex_ready(backend: &CodexBackend, existing_chat: bool) -> Result<()> {
    let read = with_read_app_server_for(Warm::Limits, backend, |app| app.account_type());
    if read.is_ok_and(|a| a != "chatgpt") {
        // The warm server may be from before a new login: drop it and reconnect so a new
        // ChatGPT login replaces the stale Warm::Limits server for future limit reads too.
        drop_warm_server(Warm::Limits, backend);
        let fresh = with_read_app_server_for(Warm::Limits, backend, |app| app.account_type());
        if fresh.is_ok_and(|a| a != "chatgpt") {
            bail!("i18n:error.login");
        }
    }
    if existing_chat && !codex::can_queue(backend) {
        bail!("i18n:cli.no_queue");
    }
    Ok(())
}

fn check_sendable(
    backend: &CodexBackend,
    thread_id: &str,
    message: &str,
    attachments: &[crate::attach::Attachment],
) -> Result<()> {
    let has_images = attachments.iter().any(|a| a.as_image().is_some());
    if has_images {
        codex::ensure_image_queue_supported_for(backend, thread_id)?;
    } else if crate::attach::compose(message, attachments).chars().count() > codex::MAX_MESSAGE_CHARS {
        bail!("the message with its attachments is too long");
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct UpdateSchedule {
    pub id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub new_session: Option<NewSession>,
    pub message: String,
    pub timing: String,
    pub at: Option<String>,
    pub keep_awake: bool,
    /// The schedule's full attachment list after the edit (`keep` for existing ones).
    /// Omitted by older clients: then a schedule with attachments is not edited, so
    /// they can't be dropped by a client that doesn't know about them.
    #[serde(default)]
    pub attachments: Option<Vec<AttachmentInput>>,
    /// Backend that owns the chosen chat, when the edit moves the prompt to another one.
    #[serde(default)]
    pub backend: Option<CodexBackend>,
}

#[derive(Debug, Serialize)]
pub struct CreatedSchedule {
    pub id: String,
    pub fire_at: Option<DateTime<Utc>>,
    pub kind: String,
}

fn validate_message(message: &str) -> Result<()> {
    if message.trim().is_empty() {
        bail!("message must not be empty");
    }
    if message.chars().count() > codex::MAX_MESSAGE_CHARS {
        bail!("message is too long");
    }
    Ok(())
}

fn validate_thread_and_message(thread_id: &str, message: &str) -> Result<()> {
    Uuid::parse_str(thread_id).map_err(|_| anyhow::anyhow!("thread must be a UUID"))?;
    validate_message(message)
}

fn clean_opt(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Where sessions with no project get their folders: the folder chosen in the
/// settings, else `~/Documents/Codex` (Codex's own default for its no-project chats;
/// someone who changed it in Codex sets the same folder here).
pub fn projectless_root() -> Option<std::path::PathBuf> {
    projectless_root_for(&crate::wsl::active())
}

pub(crate) fn projectless_root_for(backend: &CodexBackend) -> Option<std::path::PathBuf> {
    if let Some(dir) = Store::open().ok().and_then(|s| s.projectless_root()) {
        return Some(crate::wsl::map_cwd_for_backend(&dir, backend).into());
    }
    match backend {
        CodexBackend::Wsl(_) => {
            crate::wsl::home_dir(backend).map(|h| format!("{}/Documents/Codex", h.trim_end_matches('/')).into())
        }
        CodexBackend::Native => {
            platform::current().home_dir().map(|h| h.join("Documents").join("Codex"))
        }
    }
}

fn normalize_new_session(
    raw: &NewSession,
    check_directives: bool,
    backend: &CodexBackend,
) -> Result<NewSession> {
    if raw.no_project {
        let root = projectless_root_for(backend).context("no home folder for sessions with no project")?;
        let root = root.to_string_lossy().into_owned();
        codex::validate_projectless_root_for(backend, &root)?;
        let target = NewSession {
            cwd: root,
            no_project: true,
            project_id: None,
            project_name: None,
            title: clean_opt(raw.title.as_deref()),
            sandbox: raw.sandbox,
            mode: raw.mode,
            model: clean_opt(raw.model.as_deref()),
            reasoning_effort: clean_opt(raw.reasoning_effort.as_deref()),
        };
        if check_directives {
            codex::check_new_session_directives_for(backend, &target)?;
        }
        return Ok(target);
    }
    let cwd = codex::normalized_workspace(raw.cwd.trim()).into_owned();
    codex::validate_workspace_for(backend, &cwd)?;
    let project = codex::require_project_for(backend, &cwd)?;
    // Stored exactly as chosen: a missing model or effort means "Codex default,
    // decided when the session starts", and is shown that way. Never filled in here.
    let model = clean_opt(raw.model.as_deref());
    let reasoning_effort = clean_opt(raw.reasoning_effort.as_deref());
    let target = NewSession {
        cwd,
        no_project: false,
        project_id: Some(project.id),
        project_name: clean_opt(raw.project_name.as_deref())
            .or_else(|| clean_opt(Some(&project.name))),
        title: clean_opt(raw.title.as_deref()),
        sandbox: raw.sandbox,
        mode: raw.mode,
        model,
        reasoning_effort,
    };
    if check_directives {
        codex::check_new_session_directives_for(backend, &target)?;
    }
    Ok(target)
}

fn parse_timing(timing: &str, at: Option<&str>) -> Result<(FireKind, Option<DateTime<Utc>>)> {
    match timing {
        "after_reset" => Ok((FireKind::AfterReset, None)),
        "now" => Ok((FireKind::Absolute, Some(Utc::now()))),
        "at" => {
            let s = at.context("absolute time is required")?;
            let at = parse_when(s)?;
            if at <= Utc::now() {
                bail!("the chosen time is in the past; choose a future time or Now");
            }
            Ok((FireKind::Absolute, Some(at)))
        }
        other => bail!("unknown timing `{other}`"),
    }
}

/// A skill the panel's picker offers for a chat. See `codex::Skill`.
#[derive(Debug, Clone, Serialize)]
pub struct SkillOption {
    pub name: String,
    /// The skill's display name, else its name title-cased ("wait-what" → "Wait What";
    /// "pdf:pdf" → "Pdf"). Pills and picker rows show the name (a pill keeps the text's
    /// width); the label goes to the clipboard as the pill's display name, which Codex shows.
    pub label: String,
    pub description: String,
    pub path: String,
    /// Where it comes from, for telling two skills with the same name apart:
    /// "~/.agents", "~/plugins/pdf", or the folder inside the chat's project.
    pub origin: String,
    /// Another enabled skill has the same name: the prompt must name this one by path.
    pub shared: bool,
}

/// The enabled skills Codex offers for a chat's folder (stable, read-only
/// `skills/list`). `reload`: re-scan from disk, so a skill installed while the app runs
/// shows up. auto-resume never opens a skill's file.
pub fn list_skills(cwd: Option<String>, reload: bool, backend: Option<CodexBackend>) -> Result<Vec<SkillOption>> {
    let backend = asked_backend(cwd.as_deref(), backend);
    let skills = with_read_app_server_for(Warm::Threads, &backend, |app| app.skills_list(cwd.as_deref(), reload))?;
    let home = crate::wsl::home_dir(&backend);
    Ok(skill_options(skills, cwd.as_deref(), home.as_deref().map(std::path::Path::new)))
}

/// Configured MCP servers, tools, and resources for a chat's folder (stable,
/// read-only `mcpServerStatus/list`).
pub fn list_mcp(cwd: Option<String>, backend: Option<CodexBackend>) -> Result<Vec<codex::McpServer>> {
    let backend = asked_backend(cwd.as_deref(), backend);
    // Codex reads project MCP config from the folder it starts in; without the chat's
    // folder it would list auto-resume's own instead.
    if let Some(dir) = cwd.as_deref().filter(|d| !d.trim().is_empty()) {
        if !crate::wsl::path_is_dir(&backend, dir) {
            bail!("the chat's folder no longer exists");
        }
    }
    codex::list_mcp_for(&backend, cwd.as_deref())
}

/// A Codex a new session can run in: its id and name.
#[derive(Debug, Clone, Serialize)]
pub struct BackendOption {
    pub id: String,
    pub label: String,
}

/// The backends in use, for the New session switch.
pub fn list_backends() -> Vec<BackendOption> {
    crate::wsl::backends_in_use().iter().map(|b| BackendOption { id: b.as_id(), label: b.label() }).collect()
}

/// A Codex project and the backend that has it.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectOption {
    #[serde(flatten)]
    pub project: codex::Project,
    pub backend: String,
}

/// Registered Codex Desktop projects (`project/list`) of every backend in use.
pub fn list_projects() -> Result<Vec<ProjectOption>> {
    let backends = crate::wsl::backends_in_use();
    let lists: Vec<Result<Vec<codex::Project>>> = std::thread::scope(|s| {
        let jobs: Vec<_> = backends.iter().map(|b| s.spawn(move || codex::list_projects_for(b))).collect();
        jobs.into_iter()
            .map(|j| j.join().unwrap_or_else(|_| Err(anyhow::anyhow!("reading projects panicked"))))
            .collect()
    });
    let mut out = Vec::new();
    let mut first_error = None;
    let mut answered = Vec::new();
    for (backend, list) in backends.iter().zip(lists) {
        match list {
            Ok(projects) => {
                answered.push(backend.clone());
                out.extend(projects.into_iter().map(|p| (p, backend.clone())));
            }
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    if let (Some(e), true) = (first_error, answered.is_empty()) {
        return Err(e);
    }
    let waiting = Store::open().and_then(|s| s.active()).unwrap_or_default();
    out.extend(projects_of_schedules(&waiting, &answered));
    Ok(out
        .into_iter()
        .map(|(project, backend)| {
            for root in &project.roots {
                remember_folder(&root.path, &backend);
            }
            ProjectOption { project, backend: backend.as_id() }
        })
        .collect())
}

/// Projects of waiting new sessions whose Codex wasn't asked (a stopped distro), so those
/// can still be edited. Saving checks the project with that Codex.
fn projects_of_schedules(schedules: &[Schedule], answered: &[CodexBackend]) -> Vec<(codex::Project, CodexBackend)> {
    let mut out: Vec<(codex::Project, CodexBackend)> = Vec::new();
    for s in schedules.iter().filter(|s| !answered.contains(&s.backend)) {
        let Some((ns, id)) = s.new_session.as_ref().and_then(|ns| Some((ns, ns.project_id.clone()?))) else { continue };
        if !out.iter().any(|(p, b)| p.id == id && *b == s.backend) {
            let name = ns.project_name.clone().unwrap_or_default();
            let roots = vec![codex::ProjectRoot { path: ns.cwd.clone() }];
            out.push((codex::Project { id, name, roots }, s.backend.clone()));
        }
    }
    out
}

/// Check a folder chosen for sessions with no project, as the Codex in use would see it.
pub fn check_projectless_root(folder: &str) -> Result<()> {
    let backend = crate::wsl::active();
    codex::validate_projectless_root_for(&backend, &crate::wsl::map_cwd_for_backend(folder, &backend))
}

/// Where a folder picker should start: the current folder as this computer spells it.
/// One inside a distro is not offered, as looking there would start the distro.
pub fn projectless_picker_start() -> Option<std::path::PathBuf> {
    let folder = projectless_root()?;
    let shown = crate::wsl::display_path(&folder.to_string_lossy(), &crate::wsl::active());
    let dir = std::path::PathBuf::from(&shown);
    (!shown.starts_with(r"\\") && dir.is_dir()).then_some(dir)
}

/// Visible Codex models plus the user's current effective defaults from `config/read`.
#[derive(Debug, Clone, Serialize)]
pub struct ModelCatalog {
    pub models: Vec<codex::ModelInfo>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
}

/// Visible Codex models and the current default model / reasoning effort for `cwd`
/// (stable `model/list` + `config/read`).
pub fn list_models(cwd: Option<String>, backend: Option<CodexBackend>) -> Result<ModelCatalog> {
    with_read_app_server_for(Warm::Threads, &asked_backend(cwd.as_deref(), backend), |app| {
        let models = app.models()?;
        let (cfg_model, cfg_effort) = app
            .config_model_defaults(cwd.as_deref())
            .unwrap_or((None, None));
        let (default_model, default_reasoning_effort) =
            codex::merge_model_defaults(cfg_model, cfg_effort, &models);
        Ok(ModelCatalog {
            models,
            default_model,
            default_reasoning_effort,
        })
    })
}

/// Recent finished new-session receipts for the panel.
pub fn recent_sessions() -> Result<Vec<RecentSessionRun>> {
    Store::open()?.recent_sessions()
}

/// Whether a scheduled prompt is being sent or run right now.
pub fn schedules_in_flight() -> Result<bool> {
    Store::open()?.any_in_flight()
}

/// Dismiss finished new-session receipts in the panel (CLI logs stay intact).
pub fn clear_recent_sessions(up_to: Option<chrono::DateTime<chrono::Utc>>) -> Result<()> {
    Store::open()?.clear_recent_sessions(up_to)
}

fn skill_options(skills: Vec<codex::Skill>, cwd: Option<&str>, home: Option<&std::path::Path>) -> Vec<SkillOption> {
    let shared = |name: &str| skills.iter().filter(|s| s.name == name).count() > 1;
    skills
        .iter()
        .map(|s| SkillOption {
            name: s.name.clone(),
            label: s.display_name.clone().filter(|d| !d.trim().is_empty()).unwrap_or_else(|| skill_label(&s.name)),
            description: s.description.clone(),
            path: s.path.clone(),
            origin: skill_origin(&s.path, cwd, home),
            shared: shared(&s.name),
        })
        .collect()
}

/// "wait-what" → "Wait What", "pdf:pdf" → "Pdf" (the part after a plugin's colon).
fn skill_label(name: &str) -> String {
    let base = name.rsplit(':').next().unwrap_or(name);
    base.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The folder a skill lives under, shortened: the part before its `skills` folder,
/// relative to the chat's folder or with `~` for the home folder.
fn skill_origin(path: &str, cwd: Option<&str>, home: Option<&std::path::Path>) -> String {
    let norm = path.replace('\\', "/");
    let root = match norm.rfind("/skills/") {
        Some(i) => &norm[..i],
        None => norm.rsplit_once('/').map(|(d, _)| d).unwrap_or(&norm),
    };
    let under = |base: &str| {
        let base = base.replace('\\', "/");
        let base = base.trim_end_matches('/');
        root.strip_prefix(base).filter(|r| r.is_empty() || r.starts_with('/')).map(str::to_owned)
    };
    if let Some(rest) = cwd.and_then(under) {
        return if rest.is_empty() { ".".into() } else { rest.trim_start_matches('/').to_string() };
    }
    if let Some(rest) = home.and_then(|h| under(&h.to_string_lossy())) {
        return format!("~{rest}");
    }
    root.to_string()
}

pub fn list_schedules() -> Result<Vec<ScheduleView>> {
    let store = Store::open()?;
    let mut out = Vec::new();
    for s in store.list()? {
        let attachments = store.attachments(&s.id)?;
        out.push(view(&s, &attachments));
    }
    Ok(out)
}

/// The schedule's attachments, with the files the edit keeps spelled for `new`. Removed
/// ones are left alone: `new` need not reach them.
fn respell_kept(
    mut current: Vec<crate::attach::Attachment>,
    inputs: &[AttachmentInput],
    old: &CodexBackend,
    new: &CodexBackend,
) -> Result<Vec<crate::attach::Attachment>> {
    if old == new {
        return Ok(current);
    }
    for (i, a) in current.iter_mut().enumerate() {
        let kept = inputs.iter().any(|k| matches!(k, AttachmentInput::Keep { position } if *position == i));
        if let (true, crate::attach::Attachment::File { path, .. }) = (kept, a) {
            *path = crate::wsl::prompt_path(&crate::wsl::display_path(path, old), new)
                .with_context(|| format!("{path} can't be reached from {}", new.label()))?;
        }
    }
    Ok(current)
}

/// The backend an edit moves a schedule to: None while its chat or folder is unchanged.
fn edited_backend(req: &UpdateSchedule, existing: Option<&Schedule>) -> Option<CodexBackend> {
    match (&req.new_session, existing) {
        // The New session switch: "No project" has no folder to tell them apart.
        (Some(_), Some(old)) if req.backend.is_some() => req.backend.clone().filter(|b| *b != old.backend),
        (Some(new), Some(old)) => {
            let same = old.new_session.as_ref().is_some_and(|o| new.no_project || o.cwd == new.cwd.trim());
            (!same).then(|| backend_for_folder(Some(new.cwd.trim())))
        }
        (None, Some(old)) if old.thread_id == req.thread_id => None,
        _ => req.backend.clone(),
    }
}

pub fn update_schedule(req: &UpdateSchedule) -> Result<ScheduleView> {
    Uuid::parse_str(&req.id).map_err(|_| anyhow::anyhow!("schedule must be a UUID"))?;
    let store = Store::open()?;
    let existing = store.list()?.into_iter().find(|s| s.id == req.id);
    let old_backend = existing.as_ref().map(|s| s.backend.clone()).unwrap_or_else(crate::wsl::active);
    let backend = edited_backend(req, existing.as_ref()).unwrap_or_else(|| old_backend.clone());
    let (kind, fire_at) = parse_timing(&req.timing, req.at.as_deref())?;
    let (thread_id, new_session) = match &req.new_session {
        Some(ns) => {
            validate_message(&req.message)?;
            (String::new(), Some(normalize_new_session(ns, true, &backend)?))
        }
        None => {
            validate_thread_and_message(&req.thread_id, &req.message)?;
            (req.thread_id.clone(), None)
        }
    };
    let current = store.attachments(&req.id)?;
    let next = match &req.attachments {
        Some(inputs) => {
            let current = respell_kept(current, inputs, &old_backend, &backend)?;
            resolve_attachments(&backend, &current, inputs)?
        }
        None if current.is_empty() => Vec::new(),
        None => bail!(
            "this schedule has attachments and this client can't keep them; update auto-resume, or cancel and recreate it"
        ),
    };
    if new_session.is_none() {
        check_sendable(&backend, &thread_id, &req.message, &next)?;
    }
    check_codex_ready(&backend, new_session.is_none())?;
    let now = Utc::now();
    let draft = Schedule {
        id: req.id.clone(),
        backend,
        thread_id,
        new_session,
        message: req.message.clone(),
        fire_kind: kind,
        fire_at,
        stagger_at: None,
        state: ScheduleState::Pending,
        attempts: 0,
        last_error: None,
        queue_item_id: None,
        wake_at: None,
        wake_registered: false,
        keep_awake: req.keep_awake,
        created_at: now,
        updated_at: now,
    };
    if !store.save_pending(&draft, &next)? {
        bail!("only pending or waiting-for-reset schedules can be edited");
    }
    let updated = store
        .list()?
        .into_iter()
        .find(|s| s.id == req.id)
        .context("updated schedule disappeared")?;
    Ok(view(&updated, &next))
}

/// What the panel shows for a file picked, dropped or pasted as a path: an image
/// (with its data, for the thumbnail and for saving), or a file reference (any other
/// file, or an image too large to embed).
#[derive(Debug, Clone, Serialize)]
pub struct AttachmentPreview {
    pub kind: String,
    pub name: String,
    pub path: String,
    pub data_url: Option<String>,
    pub bytes: u64,
    /// An image attached as a file because it is over the embedding limit.
    pub large_image: bool,
}

pub fn inspect_attachment(path: &str) -> Result<AttachmentPreview> {
    use crate::attach::{self, Attachment};
    // A path on this computer: saving spells it for the chat's Codex.
    let backend = CodexBackend::Native;
    let p = std::path::Path::new(path);
    let bytes = std::fs::metadata(p).with_context(|| format!("file not found: {path}"))?.len();
    let as_image = attach::image_for(&backend, p).ok();
    let (a, large_image) = match as_image {
        Some((a, as_file)) => (a, as_file),
        None => (attach::file_for(&backend, p)?, false),
    };
    Ok(match a {
        Attachment::Image { name, mime, data } => AttachmentPreview {
            kind: "image".into(),
            name,
            path: path.into(),
            data_url: Some(attach::data_url(&mime, &data)),
            bytes,
            large_image: false,
        },
        other => {
            let (name, abs) = other.as_file().map(|(n, p)| (n.to_string(), p.to_string())).unwrap_or_default();
            AttachmentPreview { kind: "file".into(), name, path: abs, data_url: None, bytes, large_image }
        }
    })
}

/// A saved schedule's embedded image, as a `data:` URL for the panel's thumbnail
/// and preview. Fails once the image has been sent or canceled.
pub fn attachment_image(schedule_id: &str, position: usize) -> Result<String> {
    let list = Store::open()?.attachments(schedule_id)?;
    match list.get(position).and_then(|a| match a {
        crate::attach::Attachment::Image { mime, data, .. } if !data.is_empty() => Some((mime, data)),
        _ => None,
    }) {
        Some((mime, data)) => Ok(crate::attach::data_url(mime, data)),
        None => bail!("that image is no longer kept"),
    }
}

pub fn cancel_schedule(id: &str) -> Result<()> {
    if !Store::open()?.cancel(id)? {
        bail!("only pending or waiting-for-reset schedules can be canceled");
    }
    Ok(())
}

pub fn create_schedule(req: &NewSchedule) -> Result<CreatedSchedule> {
    let mut backend = req.backend.clone().unwrap_or_else(crate::wsl::active);
    if let Some(ns) = req.new_session.as_ref().filter(|ns| !ns.no_project) {
        // The project decides, not the chat that happens to be open.
        backend = backend_for_folder_or(Some(ns.cwd.trim()), backend);
    }
    let (kind, fire_at) = parse_timing(&req.timing, req.at.as_deref())?;
    let (thread_id, new_session) = match &req.new_session {
        Some(ns) => {
            validate_message(&req.message)?;
            (String::new(), Some(normalize_new_session(ns, true, &backend)?))
        }
        None => {
            validate_thread_and_message(&req.thread_id, &req.message)?;
            (req.thread_id.clone(), None)
        }
    };
    if req.attachments.iter().any(|a| matches!(a, AttachmentInput::Keep { .. })) {
        bail!("a new schedule has no attachments to keep");
    }
    let attachments = resolve_attachments(&backend, &[], &req.attachments)?;
    if new_session.is_none() {
        check_sendable(&backend, &thread_id, &req.message, &attachments)?;
    }
    check_codex_ready(&backend, new_session.is_none())?;
    let now = Utc::now();
    let schedule = Schedule {
        id: Uuid::new_v4().to_string(),
        backend,
        thread_id,
        new_session,
        message: req.message.clone(),
        fire_kind: kind,
        fire_at,
        stagger_at: None,
        state: ScheduleState::Pending,
        attempts: 0,
        last_error: None,
        queue_item_id: None,
        wake_at: None,
        wake_registered: false,
        keep_awake: req.keep_awake,
        created_at: now,
        updated_at: now,
    };
    Store::open()?.add_with(&schedule, &attachments)?;
    Ok(CreatedSchedule {
        id: schedule.id,
        fire_at,
        kind: kind.as_str().to_string(),
    })
}

pub fn parse_when(s: &str) -> Result<DateTime<Utc>> {
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    for fmt in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            if let Some(local) = Local.from_local_datetime(&naive).single() {
                return Ok(local.with_timezone(&Utc));
            }
        }
    }
    bail!("cannot parse time `{s}`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_chat_offers_setup_when_only_wsl_has_codex() {
        use header::ScreenKind::*;
        let wsl = [CodexBackend::Wsl("Ubuntu".into())];
        let both = [CodexBackend::Native, CodexBackend::Wsl("Ubuntu".into())];
        assert_eq!(windows_chat_setup(Chat, false, &wsl), platform::current().codex_install_command());
        assert_eq!(windows_chat_setup(Chat, true, &wsl), None, "a WSL chat");
        assert_eq!(windows_chat_setup(NewSession, false, &wsl), None);
        assert_eq!(windows_chat_setup(Loading, false, &wsl), None);
        assert_eq!(windows_chat_setup(Chat, false, &both), None);
    }

    #[test]
    fn known_chat_lists_do_not_wait_for_the_look_up() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (known, new, stopped) =
            (CodexBackend::Native, CodexBackend::Wsl("New".into()), CodexBackend::Wsl("Stopped".into()));
        let read_early = AtomicBool::new(false);
        let look_up = || {
            // Ends only once the known one has been read: it would hang if that waited.
            let until = Instant::now() + std::time::Duration::from_secs(10);
            while !read_early.load(Ordering::SeqCst) {
                assert!(Instant::now() < until, "the known list waited for the look-up");
                std::thread::yield_now();
            }
            vec![known.clone(), new.clone()]
        };
        let lists = read_side_by_side(&[known.clone(), stopped], look_up, |b, _| {
            if *b == CodexBackend::Native {
                read_early.store(true, Ordering::SeqCst);
            }
            Ok(b.as_id())
        });
        // In the look-up's order, with the new one and without the one it doesn't name.
        assert_eq!(lists.unwrap(), [(known.clone(), known.as_id()), (new.clone(), new.as_id())]);
    }

    #[test]
    fn speculative_early_failure_retries_only_confirmed_backends_and_deduplicates() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let confirmed = CodexBackend::Wsl("Running".into());
        let stopped = CodexBackend::Wsl("Stopped".into());
        let non_speculative_stopped = AtomicUsize::new(0);
        let confirmed_retries = AtomicUsize::new(0);
        let lists = read_side_by_side(
            &[confirmed.clone(), stopped.clone()],
            || vec![confirmed.clone(), confirmed.clone()],
            |b, speculative| {
                if *b == stopped {
                    if !speculative {
                        non_speculative_stopped.fetch_add(1, Ordering::SeqCst);
                    }
                    bail!("stopped");
                }
                if speculative {
                    bail!("warm server closed");
                }
                confirmed_retries.fetch_add(1, Ordering::SeqCst);
                Ok(b.as_id())
            },
        );
        assert_eq!(lists.unwrap(), [(confirmed.clone(), confirmed.as_id())]);
        assert_eq!(non_speculative_stopped.load(Ordering::SeqCst), 0);
        assert_eq!(confirmed_retries.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn picker_uses_preview_or_leaves_the_label_for_localization() {
        for (preview, expected) in [(" First\nmessage ", "First message"), ("  ", "")] {
            let thread = codex::ThreadSummary::from_list_entry(&serde_json::json!({
                "id": "chat", "name": null, "preview": preview
            })).unwrap();
            assert_eq!(option(&thread, &Default::default(), &CodexBackend::Native).name, expected);
        }
    }

    #[test]
    fn parses_rfc3339_and_local_minutes() {
        assert!(parse_when("2026-11-22T19:31:00-07:00").is_ok());
        assert!(parse_when("2026-11-22 19:31").is_ok());
    }

    #[test]
    fn rejects_garbage_time() {
        assert!(parse_when("tomorrow-ish").is_err());
    }
}


#[cfg(test)]
mod attachment_protocol_tests {
    use super::*;
    use crate::attach::Attachment;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn panel_inputs_become_attachments_and_keep_refers_to_the_current_list() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.txt");
        std::fs::write(&f, "hi").unwrap();
        let current = vec![
            Attachment::File { name: "old.txt".into(), path: "/x/old.txt".into() },
            Attachment::Image { name: "old.png".into(), mime: "image/png".into(), data: PNG.to_vec() },
            Attachment::Image { name: "sent.png".into(), mime: "image/png".into(), data: vec![] },
        ];
        let native = CodexBackend::Native;
        let got = resolve_attachments(
            &native,
            &current,
            &[
                AttachmentInput::Keep { position: 1 },
                AttachmentInput::File { path: f.to_string_lossy().into() },
                AttachmentInput::Image {
                    name: "Pasted image".into(),
                    data_url: crate::attach::data_url("image/png", PNG),
                },
            ],
        )
        .unwrap();
        assert_eq!(got[0], current[1]);
        assert!(matches!(&got[1], Attachment::File { name, .. } if name == "a.txt"));
        assert!(matches!(&got[2], Attachment::Image { name, .. } if name == "Pasted image"));
        // Out of range, an image that is no longer kept, or a missing file: refused.
        assert!(resolve_attachments(&native, &current, &[AttachmentInput::Keep { position: 9 }]).is_err());
        assert!(resolve_attachments(&native, &current, &[AttachmentInput::Keep { position: 2 }]).is_err());
        let gone = AttachmentInput::File { path: dir.path().join("gone.txt").to_string_lossy().into() };
        assert!(resolve_attachments(&native, &[], &[gone]).is_err());
    }

    #[test]
    fn repeated_mcp_references_are_added_once() {
        let r = crate::attach::McpReference { server: "docs".into(), tool: Some("search".into()), resource: None };
        let current = vec![Attachment::Mcp(r.clone())];
        let native = CodexBackend::Native;
        let got = resolve_attachments(
            &native,
            &current,
            &[
                AttachmentInput::Keep { position: 0 },
                AttachmentInput::Mcp { reference: crate::attach::McpReference { server: " docs ".into(), ..r.clone() } },
                AttachmentInput::Mcp { reference: r.clone() },
            ],
        )
        .unwrap();
        assert_eq!(got, vec![Attachment::Mcp(r.clone())]);
        let reversed = resolve_attachments(
            &native,
            &current,
            &[
                AttachmentInput::Mcp { reference: r.clone() },
                AttachmentInput::Keep { position: 0 },
                AttachmentInput::Keep { position: 0 },
            ],
        )
        .unwrap();
        assert_eq!(reversed, vec![Attachment::Mcp(r)]);
    }

    #[test]
    fn mcp_list_refuses_a_missing_chat_folder() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone").to_string_lossy().into_owned();
        let err = list_mcp(Some(gone), None).unwrap_err().to_string();
        assert!(err.contains("no longer exists"), "{err}");
    }

    #[test]
    fn panel_attachment_json_shape() {
        let v: Vec<AttachmentInput> = serde_json::from_str(
            r#"[{"kind":"file","path":"/x/a.txt"},{"kind":"image","name":"p","data_url":"data:image/png;base64,"},{"kind":"keep","position":0}]"#,
        )
        .unwrap();
        assert_eq!(v[0], AttachmentInput::File { path: "/x/a.txt".into() });
        assert!(matches!(v[2], AttachmentInput::Keep { position: 0 }));
    }

    #[test]
    fn views_number_attachments_and_flag_missing_files() {
        let v = attachment_view(3, &Attachment::File { name: "a".into(), path: "/no/such/file".into() }, &CodexBackend::Native);
        assert_eq!((v.position, v.kind.as_str(), v.missing), (3, "file", true));
        let v = attachment_view(0, &Attachment::Image { name: "i".into(), mime: "image/png".into(), data: vec![1, 2] }, &CodexBackend::Native);
        assert_eq!((v.kind.as_str(), v.bytes, v.path.is_none()), ("image", 2, true));
        let v = attachment_view(1, &Attachment::Unknown { kind: "mcp".into(), name: "docs".into() }, &CodexBackend::Native);
        assert_eq!((v.kind.as_str(), v.missing, v.mcp.is_none()), ("mcp", true, true));
    }
}

#[cfg(test)]
mod skill_option_tests {
    use super::*;

    fn skill(name: &str, path: &str) -> codex::Skill {
        codex::Skill { name: name.into(), display_name: None, description: "D".into(), path: path.into(), scope: "user".into() }
    }

    #[test]
    fn labels_origins_and_shared_names() {
        let home = std::path::Path::new("/home-folder");
        let out = skill_options(
            vec![
                skill("wait-what", "/home-folder/.agents/skills/wait-what/SKILL.md"),
                skill("inspire", "/home-folder/.agents/skills/inspire/SKILL.md"),
                skill("inspire", "/home-folder/other/skills/inspire/SKILL.md"),
                skill("pdf:pdf", "/home-folder/plugins/pdf/skills/pdf/SKILL.md"),
                skill("local", "/work/proj/.agents/skills/local/SKILL.md"),
                skill("imagegen", "/opt/tools/skills/imagegen/SKILL.md"),
            ],
            Some("/work/proj"),
            Some(home),
        );
        let row = |i: usize| (out[i].label.as_str(), out[i].origin.as_str(), out[i].shared);
        assert_eq!(row(0), ("Wait What", "~/.agents", false));
        assert_eq!(row(1), ("Inspire", "~/.agents", true));
        assert_eq!(row(2), ("Inspire", "~/other", true));
        assert_eq!(row(3), ("Pdf", "~/plugins/pdf", false));
        assert_eq!(row(4), ("Local", ".agents", false));
        assert_eq!(row(5), ("Imagegen", "/opt/tools", false));
    }

    #[test]
    fn windows_paths_are_shortened_too() {
        let home = std::path::Path::new(r"D:\Profiles\me");
        let out = skill_options(vec![skill("x", r"D:\Profiles\me\.agents\skills\x\SKILL.md")], None, Some(home));
        assert_eq!(out[0].origin, "~/.agents");
    }
}

#[cfg(test)]
mod new_session_context_tests {
    use super::*;

    #[test]
    fn extracts_workspace_mode_and_sandbox_from_composer_controls() {
        let projects = vec![
            codex::Project {
                id: "p1".into(),
                name: "dummy".into(),
                roots: vec![codex::ProjectRoot { path: "/work/dummy".into() }],
            },
            codex::Project {
                id: "p2".into(),
                name: "auto-resume".into(),
                roots: vec![codex::ProjectRoot { path: "/work/auto-resume".into() }],
            },
        ];
        let controls = vec![
            "Location".into(),
            "Change project: auto-resume".into(),
            "Plan mode".into(),
            "Read-only".into(),
            "GPT-6.2 Sol High".into(),
        ];
        let vocabulary = codex::Vocabulary {
            projects,
            plan_names: vec!["Plan".into()],
            goal_names: vec![],
        };
        let ctx = extract_new_session_context(&controls, &[], &vocabulary, &[]);
        assert_eq!(ctx.cwd.as_deref(), Some("/work/auto-resume"));
        assert_eq!(ctx.mode.as_deref(), Some("plan"));
        assert_eq!(ctx.sandbox.as_deref(), Some("read-only"));

        // Without Codex's Plan preset name, the same screen yields no mode: nothing
        // is guessed from wording.
        let bare = codex::Vocabulary { plan_names: vec![], ..vocabulary.clone() };
        assert_eq!(extract_new_session_context(&controls, &[], &bare, &[]).mode, None);
    }

    #[test]
    fn two_folders_with_the_same_name_are_offered_not_guessed() {
        let chat = |id: &str, cwd: &str| codex::ThreadSummary {
            id: id.into(),
            name: None,
            preview: None,
            source: None,
            thread_source: None,
            updated_at: None,
            recency_at: None,
            cwd: Some(cwd.into()),
        };
        let vocabulary = codex::Vocabulary { projects: vec![], plan_names: vec![], goal_names: vec![] };
        let controls = vec!["Change project: app".into()];
        let threads = [chat("1", "/a/app"), chat("2", "/b/app"), chat("3", "/a/app")];
        let ctx = extract_new_session_context(&controls, &[], &vocabulary, &threads);
        assert_eq!(ctx.cwd, None);
        assert_eq!(ctx.cwd_choices, vec!["/a/app".to_string(), "/b/app".to_string()]);
        // One folder by that name: chosen, nothing to ask.
        let ctx = extract_new_session_context(&controls, &[], &vocabulary, &threads[..1]);
        assert_eq!(ctx.cwd.as_deref(), Some("/a/app"));
        assert!(ctx.cwd_choices.is_empty());
    }

    #[test]
    fn names_match_whole_words_and_project_labels_never_set_the_mode() {
        let vocabulary = codex::Vocabulary {
            projects: vec![codex::Project {
                id: "p".into(),
                name: "Plan".into(),
                roots: vec![codex::ProjectRoot { path: "/work/plan".into() }],
            }],
            plan_names: vec!["Plan".into()],
            goal_names: vec!["goals".into(), "Goals".into()],
        };
        let ctx = extract_new_session_context(&["Change project: Plan".into()], &[], &vocabulary, &[]);
        assert_eq!(ctx.cwd.as_deref(), Some("/work/plan"));
        assert_eq!(ctx.mode, None);
        let ctx = extract_new_session_context(&["Planner".into()], &[], &vocabulary, &[]);
        assert_eq!(ctx.mode, None);
        let ctx = extract_new_session_context(&["Goal".into()], &[], &vocabulary, &[]);
        assert_eq!(ctx.mode.as_deref(), Some("goal"));
        // Translated labels don't match the API's names: nothing is mirrored.
        let ctx = extract_new_session_context(&["计划模式".into(), "只读".into()], &[], &vocabulary, &[]);
        assert_eq!((ctx.mode, ctx.sandbox), (None, None));
    }

    #[test]
    fn matches_localized_colon_and_thread_cwd_fallback() {
        let threads = vec![codex::ThreadSummary {
            id: "t1".into(),
            name: Some("Audit".into()),
            preview: None,
            source: None,
            thread_source: None,
            updated_at: Some(10),
            recency_at: Some(10),
            cwd: Some("/work/PhysicsNotes".into()),
        }];
        let controls = vec!["更改项目：PhysicsNotes".into()];
        let ctx = extract_new_session_context(&controls, &[], &codex::Vocabulary::default(), &threads);
        assert_eq!(ctx.cwd.as_deref(), Some("/work/PhysicsNotes"));
        assert_eq!(ctx.mode, None);
        assert_eq!(ctx.sandbox, None);
    }

    #[test]
    fn a_wsl_distro_and_its_project_are_read_from_the_screen() {
        let (native, wsl) = (CodexBackend::Native, CodexBackend::Wsl("Ubuntu".into()));
        let both = [native.clone(), wsl.clone(), CodexBackend::Wsl("Ubuntu-24.04".into())];
        let labels = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let shown = |l: &[&str], b: &[CodexBackend]| screen_backend(labels(l).iter(), b);
        assert_eq!(shown(&["WSL: Ubuntu", "wsl-codex-test"], &both), Some(wsl.clone()));
        // Running locally, in any language, and whatever chat was open before.
        assert_eq!(shown(&["This computer", "Choose project"], &both), Some(native.clone()));
        assert_eq!(shown(&["此电脑", "wsl-codex-test"], &both), Some(native));
        // Only WSL in use: nothing to tell apart.
        assert_eq!(shown(&["This computer"], &[wsl]), None);
        // A name that is no button still names the project, but never sets the mode.
        let vocabulary = codex::Vocabulary {
            projects: vec![codex::Project {
                id: "p".into(),
                name: "app".into(),
                roots: vec![codex::ProjectRoot { path: "/home/a/app".into() }],
            }],
            plan_names: vec!["Plan".into()],
            goal_names: vec![],
        };
        let ctx = extract_new_session_context(&[], &labels(&["Plan a trip", "app"]), &vocabulary, &[]);
        assert_eq!((ctx.cwd.as_deref(), ctx.mode), (Some("/home/a/app"), None));
    }

    fn chat(id: &str, updated_at: i64) -> codex::ThreadSummary {
        codex::ThreadSummary::from_list_entry(&serde_json::json!({
            "id": id, "name": id, "updatedAt": updated_at, "cwd": "/home/a/app"
        }))
        .unwrap()
    }

    #[test]
    fn chats_of_two_backends_make_one_list_that_knows_the_owners() {
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        let chats = Chats::merge(vec![
            (CodexBackend::Native, vec![chat("win", 5), chat("both", 1)]),
            (wsl.clone(), vec![chat("linux", 9), chat("both", 1)]),
        ]);
        let ids: Vec<_> = chats.threads.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["linux", "win", "both"]);
        assert_eq!(chats.owner("linux"), Some(&wsl));
        assert_eq!(chats.owner("both"), Some(&CodexBackend::Native));
        assert_eq!(chats.owner("other"), None);
    }

    #[test]
    fn a_wsl_file_is_shown_with_its_windows_path() {
        use crate::attach::Attachment;
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        let v = attachment_view(0, &Attachment::File { name: "a".into(), path: "/home/a/x.txt".into() }, &wsl);
        assert_eq!(v.path.as_deref(), Some(r"\\wsl$\Ubuntu\home\a\x.txt"));
        assert!(!v.missing, "never looked up: that would start the distro");
        let v = attachment_view(0, &Attachment::File { name: "a".into(), path: "/mnt/c/no/x.txt".into() }, &wsl);
        assert_eq!(v.path.as_deref(), Some(r"C:\no\x.txt"));
        assert!(v.missing);
    }

    #[test]
    fn an_edit_that_changes_codex_respells_only_the_files_it_keeps() {
        use crate::attach::Attachment;
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        let file = |path: &str| Attachment::File { name: "f".into(), path: path.into() };
        let current = vec![file("/home/a/only-here.txt"), file("/mnt/c/work/a.txt")];
        let keep = |position| AttachmentInput::Keep { position };
        let debian = CodexBackend::Wsl("Debian".into());
        let out = respell_kept(current.clone(), &[keep(1)], &wsl, &CodexBackend::Native).unwrap();
        assert_eq!(out[1].as_file().unwrap().1, r"C:\work\a.txt");
        // The removed one can't be reached from Debian, which doesn't matter.
        assert!(respell_kept(current.clone(), &[keep(1)], &wsl, &debian).is_ok());
        assert!(respell_kept(current, &[keep(0)], &wsl, &debian).is_err());
    }

    fn waiting_new_session(backend: &CodexBackend) -> Schedule {
        let now = Utc::now();
        Schedule {
            id: "s".into(),
            backend: backend.clone(),
            thread_id: String::new(),
            new_session: Some(NewSession {
                cwd: "/home/a/app".into(),
                project_id: Some("p1".into()),
                project_name: Some("app".into()),
                ..NewSession::default()
            }),
            message: "m".into(),
            fire_kind: FireKind::AfterReset,
            fire_at: None,
            stagger_at: None,
            state: ScheduleState::Pending,
            attempts: 0,
            last_error: None,
            queue_item_id: None,
            wake_at: None,
            wake_registered: false,
            keep_awake: false,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn the_new_session_switch_decides_an_edited_sessions_backend() {
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        let old = waiting_new_session(&CodexBackend::Native);
        let edit = |backend: Option<&str>| -> UpdateSchedule {
            serde_json::from_value(serde_json::json!({
                "id": old.id, "message": "go", "timing": "after_reset", "at": null, "keep_awake": false,
                "new_session": { "cwd": "", "no_project": true }, "backend": backend,
            }))
            .unwrap()
        };
        assert_eq!(edited_backend(&edit(Some("wsl:Ubuntu")), Some(&old)), Some(wsl));
        assert_eq!(edited_backend(&edit(Some("native")), Some(&old)), None);
        // An older client names none: it stays where it is.
        assert_eq!(edited_backend(&edit(None), Some(&old)), None);
    }

    #[test]
    fn a_waiting_session_of_an_unasked_backend_keeps_its_project() {
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        let s = waiting_new_session(&wsl);
        let list = [s.clone(), s];
        let got = projects_of_schedules(&list, &[CodexBackend::Native]);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].0.roots[0].path.as_str(), &got[0].1), ("/home/a/app", &wsl));
        assert!(projects_of_schedules(&list, &[wsl]).is_empty(), "asked: its own answer counts");
    }

    #[test]
    fn a_new_session_goes_to_the_codex_that_has_its_folder() {
        let wsl = CodexBackend::Wsl("Ubuntu".into());
        remember_folder("/home/t/only-in-wsl", &wsl);
        assert_eq!(backend_for_folder_or(Some("/home/t/only-in-wsl"), CodexBackend::Native), wsl);
        assert_eq!(backend_for_folder_or(Some("/unknown"), CodexBackend::Native), CodexBackend::Native);
    }
}
