use crate::attach::Attachment;
use crate::gate::RateLimits;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// Conservative argv limit; Windows command lines are ~32K characters.
pub const MAX_MESSAGE_CHARS: usize = 20_000;

/// How long `codex queue` may take before the insertion is treated as unknown.
pub const QUEUE_TIMEOUT: Duration = Duration::from_secs(60);

use crate::platform;

/// Resolve the real Codex executable through the platform layer.
pub fn resolve_codex() -> Result<PathBuf> {
    platform::current().codex_executable()
}

/// The OS-native `codex` (Windows `codex.exe`, macOS/Linux `codex`), without any
/// WSL wrapper. Used by [`crate::wsl::command_for`].
pub fn native_command() -> Result<Command> {
    Ok(command_at(&platform::current().codex_executable()?))
}

fn command_at(codex: &Path) -> Command {
    let mut c = Command::new(codex);
    platform::hide_console(&mut c);
    // The queued turn and the read-only calls must use the app's login, not an
    // accidental API-key environment variable.
    c.env_remove("OPENAI_API_KEY");
    c.env_remove("CODEX_API_KEY");
    #[cfg(unix)]
    if let Some(path) = child_path(c.get_program().as_ref(), std::env::var_os("PATH")) {
        c.env("PATH", path);
    }
    c
}

/// The `PATH` for Codex. An npm-installed `codex` is a `#!/usr/bin/env node`
/// script, and an app opened from Finder has no Node on its `PATH`: add the
/// script's own folder (nvm and others put `node` there) and Homebrew's. They go last,
/// so the user's own order of tools stays as it is for what Codex runs.
#[cfg(unix)]
fn child_path(codex: &Path, path: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = path.iter().flat_map(std::env::split_paths).collect();
    dirs.extend(codex.parent().map(Path::to_path_buf));
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
    std::env::join_paths(dirs).ok()
}

pub fn native_codex_available() -> bool {
    native_command().is_ok()
}

fn codex_command() -> Result<Command> {
    crate::wsl::command_for(&crate::wsl::active())
}

fn codex_command_for(backend: &crate::wsl::CodexBackend) -> Result<Command> {
    crate::wsl::command_for(backend)
}

pub fn codex_version() -> Result<String> {
    let mut cmd = codex_command()?;
    cmd.arg("--version");
    let out = run_with_timeout(cmd, Duration::from_secs(30))
        .context("run `codex --version`")?
        .context("`codex --version` timed out")?;
    let mut s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        s = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    Ok(s.lines().last().unwrap_or("").to_string())
}

/// Check whether the resolved CLI actually supports `codex queue`.
pub fn supports_queue() -> Result<bool> {
    has_queue(codex_command()?)
}

/// Why a new session was refused; the panel (app.js) knows it by this text.
const LOGIN_REQUIRED: &str = "A Codex subscription login is required.";

static CAN_QUEUE: std::sync::Mutex<Vec<crate::wsl::CodexBackend>> = std::sync::Mutex::new(Vec::new());

/// Whether prompts can be queued with this Codex. Only a clear "no" is `false`; a yes is
/// remembered while auto-resume runs.
pub fn can_queue(backend: &crate::wsl::CodexBackend) -> bool {
    let known = || CAN_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if known().contains(backend) {
        return true;
    }
    match codex_command_for(backend).and_then(has_queue) {
        Ok(true) => {
            known().push(backend.clone());
            true
        }
        // `wsl` failing to start the distro looks the same.
        Ok(false) => backend.is_wsl(),
        Err(_) => true,
    }
}

/// Use this `codex` from now on (chosen by hand), after checking that it is one and has
/// `codex queue`. "" goes back to looking it up.
pub fn choose(path: &str) -> Result<()> {
    let path = path.trim();
    if !path.is_empty() {
        let file = Path::new(path);
        let named = file.file_stem().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("codex"));
        if !file.is_absolute() || !file.is_file() || !named || (cfg!(windows) && platform::is_script_shim(file)) {
            bail!("i18n:cli.not_codex");
        }
        if !has_queue(command_at(file)).unwrap_or(false) {
            bail!("i18n:cli.no_queue");
        }
    }
    crate::store::Store::open()?.set_codex_path(path)?;
    CAN_QUEUE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    crate::wsl::clear_active();
    Ok(())
}

fn has_queue(mut cmd: Command) -> Result<bool> {
    cmd.args(["queue", "--help"]);
    let out = match run_with_timeout(cmd, Duration::from_secs(10))
        .context("run `codex queue --help`")?
    {
        Some(out) => out,
        None => bail!("`codex queue --help` timed out"),
    };
    if !out.status.success() {
        return Ok(false);
    }
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(is_queue_help(&text))
}

fn is_queue_help(text: &str) -> bool {
    text.contains("Usage: codex queue")
        || (text.contains("--thread") && text.contains("--message"))
}

/// Process presence, delegated to the platform layer.
pub fn app_running() -> bool {
    platform::current().app_running()
}

#[derive(Debug, Clone)]
pub struct ThreadSummary {
    pub id: String,
    pub name: Option<String>,
    /// Single-line first-message preview, retained only when the thread has no title.
    pub preview: Option<String>,
    pub source: Option<String>,
    pub thread_source: Option<String>,
    pub updated_at: Option<i64>,
    pub recency_at: Option<i64>,
    pub cwd: Option<String>,
}

impl ThreadSummary {
    pub(crate) fn from_list_entry(t: &Value) -> Option<Self> {
        let id = t["id"].as_str().filter(|id| !id.is_empty())?;
        let name = t["name"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let preview = if name.is_none() {
            t["preview"].as_str()
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        Some(Self {
            id: id.to_owned(),
            name: name.map(str::to_owned),
            preview,
            source: value_to_str(t.get("source")),
            thread_source: value_to_str(t.get("threadSource")),
            updated_at: t.get("updatedAt").and_then(Value::as_i64),
            recency_at: t.get("recencyAt").and_then(Value::as_i64),
            cwd: t.get("cwd").and_then(Value::as_str).map(str::to_owned),
        })
    }

    pub fn display_title(&self) -> Option<&str> {
        self.name.as_deref().or(self.preview.as_deref())
    }
}

#[derive(Debug, Clone)]
pub struct QueueOutput {
    pub stdout: String,
    pub item_id: Option<String>,
}

/// Why an insertion did not end in a clean "queued".
#[derive(Debug)]
pub enum QueueError {
    /// The CLI could not start or reported failure (nonzero exit).
    Failed(String),
    /// The CLI did not finish in time and was killed. It may or may not have
    /// queued the message, so the schedule becomes `unknown` and is not retried.
    TimedOut(String),
}

impl std::fmt::Display for QueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(m) | Self::TimedOut(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for QueueError {}

/// The stable delivery path: the documented `codex queue` command.
/// No `--resume`, `--remote`, or `-c`; the prompt is ordinary user input.
/// Schedules with embedded images use [`queue_with_images`] instead.
pub fn queue_message(thread: &str, message: &str) -> std::result::Result<QueueOutput, QueueError> {
    queue_message_for(&crate::wsl::active(), thread, message)
}

pub fn queue_message_for(
    backend: &crate::wsl::CodexBackend,
    thread: &str,
    message: &str,
) -> std::result::Result<QueueOutput, QueueError> {
    if message.chars().count() > MAX_MESSAGE_CHARS {
        return Err(QueueError::Failed(format!(
            "message is {} characters; the queue argv limit is {}",
            message.chars().count(),
            MAX_MESSAGE_CHARS
        )));
    }
    let mut cmd = codex_command_for(backend).map_err(|e| QueueError::Failed(format!("{e:#}")))?;
    cmd.args(queue_args(thread, message));
    let out = match run_with_timeout(cmd, QUEUE_TIMEOUT) {
        Ok(Some(out)) => out,
        Ok(None) => {
            return Err(QueueError::TimedOut(format!(
                "`codex queue` did not finish within {} s and was stopped; it may or may not have \
                 queued the message. Not retried: check the chat in Codex.",
                QUEUE_TIMEOUT.as_secs()
            )))
        }
        Err(e) => return Err(QueueError::Failed(format!("could not run `codex queue`: {e}"))),
    };
    if !out.status.success() {
        return Err(QueueError::Failed(format!(
            "codex queue failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let item_id = parse_item_id(&stdout);
    Ok(QueueOutput { stdout, item_id })
}

/// `--message=…` in one argument: apart, Codex reads a prompt that starts with
/// "-" (a list, a flag) as another option and refuses it.
fn queue_args(thread: &str, message: &str) -> [String; 4] {
    ["queue".into(), "--thread".into(), thread.into(), format!("--message={message}")]
}

/// Delivery for a prompt with images: the app-server's `thread/queue/add`, an
/// **experimental** Codex API (opted in per connection). It queues one ordinary
/// user message (text plus embedded images) exactly as `codex queue` queues text;
/// it never starts a turn. A timeout counts as "maybe queued", as for `codex queue`.
pub fn queue_with_images(
    thread: &str,
    text: &str,
    images: &[(&str, &[u8])],
) -> std::result::Result<QueueOutput, QueueError> {
    queue_with_images_for(&crate::wsl::active(), thread, text, images)
}

pub fn queue_with_images_for(
    backend: &crate::wsl::CodexBackend,
    thread: &str,
    text: &str,
    images: &[(&str, &[u8])],
) -> std::result::Result<QueueOutput, QueueError> {
    let mut app = AppServer::start_in_for(true, None, backend.clone())
        .map_err(|e| QueueError::Failed(format!("{e:#}")))?;
    let params = json!({
        "threadId": thread,
        "clientUserMessageId": uuid::Uuid::new_v4().to_string(),
        "input": queue_input(text, images),
    });
    let v = app.request_outcome("thread/queue/add", params, QUEUE_TIMEOUT).map_err(|e| match e {
        QueueError::Failed(m) => QueueError::Failed(format!(
            "{m} (images need Codex's experimental thread/queue/add; update the Codex CLI if it is missing)"
        )),
        t => t,
    })?;
    let item_id = v
        .get("queuedSubmission")
        .and_then(|q| q.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(QueueOutput {
        stdout: format!("thread/queue/add: queued {}", item_id.as_deref().unwrap_or("(no id)")),
        item_id,
    })
}

fn queue_input(text: &str, images: &[(&str, &[u8])]) -> Value {
    let mut input = vec![json!({ "type": "text", "text": text, "text_elements": [] })];
    for (mime, data) in images {
        input.push(json!({ "type": "image", "url": crate::attach::data_url(mime, data) }));
    }
    Value::Array(input)
}

/// Where a queued prompt stands.
pub struct QueuedPrompt {
    /// It is still in the chat's queue: Codex hasn't started it.
    pub waiting: bool,
    /// The chat, if it is among the 100 updated last.
    pub chat: Option<ThreadSummary>,
}

/// Read-only: whether `item` still waits in the chat's queue (experimental
/// `thread/queue/list`; only the items' ids are used).
pub fn queued_prompt(backend: &crate::wsl::CodexBackend, thread: &str, item: &str) -> Result<QueuedPrompt> {
    let mut app = AppServer::start_in_for(true, None, backend.clone())?;
    let mut params = json!({ "threadId": thread });
    let mut waiting = false;
    for page in 0.. {
        if page == 10 {
            bail!("the chat's queue is too long to read");
        }
        let v = app.request("thread/queue/list", params.clone(), Duration::from_secs(30))?;
        if queue_page_has(&v, item)? {
            waiting = true;
            break;
        }
        match v["nextCursor"].as_str().filter(|c| !c.is_empty()) {
            Some(c) => params["cursor"] = json!(c),
            None => break,
        }
    }
    let chat = if waiting {
        app.thread_list(None)
            .ok()
            .and_then(|threads| threads.into_iter().find(|t| t.id == thread))
    } else {
        None
    };
    Ok(QueuedPrompt { waiting, chat })
}

fn queue_page_has(page: &Value, item: &str) -> Result<bool> {
    let items = page["data"].as_array().ok_or_else(|| anyhow!("thread/queue/list returned no data array"))?;
    Ok(items.iter().any(|i| i["id"].as_str() == Some(item)))
}

/// Whether this Codex offers `thread/queue/add`, checked with a read-only
/// `thread/queue/list` on the given thread. Used before accepting images.
pub fn ensure_image_queue_supported(thread: &str) -> Result<()> {
    ensure_image_queue_supported_for(&crate::wsl::active(), thread)
}

pub fn ensure_image_queue_supported_for(
    backend: &crate::wsl::CodexBackend,
    thread: &str,
) -> Result<()> {
    let mut app = AppServer::start_in_for(true, None, backend.clone())?;
    match app.request_outcome("thread/queue/list", json!({ "threadId": thread }), Duration::from_secs(30)) {
        Ok(_) => Ok(()),
        Err(QueueError::Failed(detail)) => Err(ImageQueueUnsupported(detail).into()),
        Err(QueueError::TimedOut(m)) => Err(anyhow!(m).context("Codex didn't answer the check for image support")),
    }
}

/// Codex answered, but refused the experimental queue API that images need
/// (typically a Codex CLI without it). The GUI shows its own message for this.
#[derive(Debug)]
pub struct ImageQueueUnsupported(pub String);

impl std::fmt::Display for ImageQueueUnsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "this Codex CLI doesn't offer the experimental queue API (thread/queue/*) needed for images: {}",
            self.0
        )
    }
}

impl std::error::Error for ImageQueueUnsupported {}

/// The "Queued message <id>" line is not a documented contract: use it when
/// present, never fail when it is missing (exit status decides success).
fn parse_item_id(stdout: &str) -> Option<String> {
    stdout
        .split("Queued message ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .map(str::to_owned)
}

/// Run a command, collecting stdout/stderr, and kill it after `timeout`.
/// Returns `Ok(None)` on timeout.
pub(crate) fn run_with_timeout(mut cmd: Command, timeout: Duration) -> std::io::Result<Option<Output>> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    // Drain both pipes on threads so a chatty child can't block on a full pipe.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out_t = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err_t = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let began = Instant::now();
    let deadline = began + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(Output {
                status,
                stdout: out_t.join().unwrap_or_default(),
                stderr: err_t.join().unwrap_or_default(),
            }));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        // Often at first: a quick command (each `wsl.exe` look-up) isn't held up by the wait.
        std::thread::sleep((began.elapsed() / 10).clamp(Duration::from_millis(2), Duration::from_millis(100)));
    }
}

type AppServerWrite = (Vec<u8>, mpsc::SyncSender<std::io::Result<()>>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct FinishedTurn {
    thread_id: String,
    turn_id: String,
    status: String,
    /// Codex's code for why it failed (`codexErrorInfo`), never its message.
    error: Option<String>,
}

/// The name of a turn's `error.codexErrorInfo`: a string, or an object with one key.
fn turn_error_code(turn: &Value) -> Option<String> {
    let info = turn.pointer("/error/codexErrorInfo")?;
    info.as_str().map(str::to_owned).or_else(|| info.as_object()?.keys().next().cloned())
}

/// Why a turn ended early, in fixed words.
fn turn_failure(status: &str, code: Option<&str>) -> &'static str {
    match code {
        Some("usageLimitExceeded") => "The Codex usage limit was reached.",
        Some(
            "sessionBudgetExceeded" | "apiKeySpendLimitExceeded" | "projectSpendLimitExceeded"
            | "organizationSpendLimitExceeded",
        ) => "A Codex spending limit was reached.",
        Some("rateLimitExceeded") => "Codex received too many requests at once.",
        Some("serverOverloaded" | "flexUnavailable" | "policyCapacityUnavailable" | "internalServerError") => {
            "Codex's servers were busy or had an error."
        }
        Some(
            "httpConnectionFailed" | "responseStreamConnectionFailed" | "responseStreamDisconnected"
            | "responseTooManyFailedAttempts",
        ) => "The connection to Codex's servers failed.",
        Some("unauthorized") => "Codex needs you to sign in again.",
        Some("modelNotFound") => "The chosen model isn't available.",
        Some("contextWindowExceeded") => "The session grew too long for the model.",
        Some("cyberPolicy" | "bioPolicy" | "misalignmentPolicyViolation") => {
            "Codex stopped the turn under one of its policies."
        }
        Some("sandboxError") => "Codex's sandbox failed.",
        _ if status == "interrupted" => "The turn was interrupted before it finished.",
        _ => "The turn failed. Open the session in Codex for the reason.",
    }
}

const MAX_BUFFERED_FINISHED_TURNS: usize = 64;

fn record_turn_completed(buf: &mut Vec<FinishedTurn>, value: &Value) {
    if value.get("method").and_then(Value::as_str) != Some("turn/completed") {
        return;
    }
    let event = &value["params"];
    if let (Some(thread), Some(turn), Some(status)) = (
        event["threadId"].as_str(),
        event["turn"]["id"].as_str(),
        event["turn"]["status"].as_str(),
    ) {
        if buf.len() >= MAX_BUFFERED_FINISHED_TURNS {
            buf.remove(0);
        }
        buf.push(FinishedTurn {
            thread_id: thread.to_owned(),
            turn_id: turn.to_owned(),
            status: status.to_owned(),
            error: turn_error_code(&event["turn"]),
        });
    }
}

fn take_finished_turn(buf: &mut Vec<FinishedTurn>, thread: &str, turn: &str) -> Option<FinishedTurn> {
    let idx = buf
        .iter()
        .position(|e| e.thread_id == thread && e.turn_id == turn)?;
    Some(buf.remove(idx))
}

/// A plain `codex app-server` child: one JSON-RPC message per line.
fn read_json_lines(stdout: impl Read, tx: mpsc::Sender<Value>) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if tx.send(v).is_err() {
                break;
            }
        }
    }
}

fn is_response(v: &Value, id: u64) -> bool {
    v.get("id").and_then(Value::as_u64) == Some(id) && v.get("method").is_none()
}

/// How waiting for one reply ended, when it did not bring the reply.
#[derive(Debug)]
enum Reply {
    Timeout,
    Closed(String),
    Error(String),
}

impl Reply {
    fn into_queue_error(self, method: &str) -> QueueError {
        match self {
            Reply::Timeout => {
                QueueError::TimedOut(format!("app-server request timed out ({method})"))
            }
            Reply::Closed(m) => QueueError::TimedOut(m),
            Reply::Error(m) => QueueError::Failed(m),
        }
    }
}

/// A connection to Codex via its public app-server protocol: JSON lines to a
/// `codex app-server` child.
pub struct AppServer {
    child: Child,
    writer: Option<mpsc::Sender<AppServerWrite>>,
    rx: Receiver<Value>,
    next_id: u64,
    finished_turns: Vec<FinishedTurn>,
    backend: crate::wsl::CodexBackend,
}

impl AppServer {
    pub fn start() -> Result<Self> {
        Self::start_in(false, None)
    }

    pub fn start_for(backend: crate::wsl::CodexBackend) -> Result<Self> {
        Self::start_in_for(false, None, backend)
    }

    pub fn backend(&self) -> &crate::wsl::CodexBackend {
        &self.backend
    }

    /// Whether its process is still running.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// `experimental`: opt in to Codex's experimental app-server methods
    /// (`capabilities.experimentalApi`), needed for `thread/queue/add` and
    /// new-session discovery/modes.
    fn start_in(experimental: bool, cwd: Option<&str>) -> Result<Self> {
        Self::start_in_for(experimental, cwd, crate::wsl::active())
    }

    fn start_in_for(
        experimental: bool,
        cwd: Option<&str>,
        backend: crate::wsl::CodexBackend,
    ) -> Result<Self> {
        match Self::try_start(experimental, cwd, backend.clone()) {
            Err(_) if crate::wsl::codex_moved(&backend) => Self::try_start(experimental, cwd, backend),
            started => started,
        }
    }

    fn try_start(
        experimental: bool,
        cwd: Option<&str>,
        backend: crate::wsl::CodexBackend,
    ) -> Result<Self> {
        let mut s = Self::spawn(cwd, backend)?;
        let startup_timeout = Duration::from_secs(30);
        let id = s.send_initialize(experimental, startup_timeout)?;
        s.await_reply(id, "initialize", Instant::now() + startup_timeout)
            .map_err(|e| anyhow::Error::new(e.into_queue_error("initialize")))
            .context("initialize app-server")?;
        s.send_initialized(startup_timeout)?;
        Ok(s)
    }

    fn send_initialize(&mut self, experimental: bool, timeout: Duration) -> Result<u64> {
        let mut init = json!({
            "clientInfo": {
                "name": "auto-resume",
                "title": "auto-resume",
                "version": env!("CARGO_PKG_VERSION")
            }
        });
        if experimental {
            init["capabilities"] = json!({ "experimentalApi": true });
        }
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":"initialize","params":init}), timeout)
            .context("initialize app-server")?;
        Ok(id)
    }

    fn send_initialized(&self, timeout: Duration) -> Result<()> {
        self.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}), timeout)
    }

    /// Start `codex app-server` and its reader and writer threads. Nothing is sent yet.
    fn spawn(cwd: Option<&str>, backend: crate::wsl::CodexBackend) -> Result<Self> {
        let mut cmd = crate::wsl::command_in(&backend, cwd)?;
        cmd.arg("app-server");
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().context("spawn `codex app-server`")?;
        let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let (writer, writes) = mpsc::channel::<AppServerWrite>();
        std::thread::spawn(move || {
            for (line, sent) in writes {
                let result = stdin.write_all(&line).and_then(|()| stdin.flush());
                let failed = result.is_err();
                let _ = sent.send(result);
                if failed {
                    break;
                }
            }
        });
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || read_json_lines(stdout, tx));
        Ok(Self {
            child,
            writer: Some(writer),
            rx,
            next_id: 1,
            finished_turns: Vec::new(),
            backend,
        })
    }

    fn send(&self, value: Value, timeout: Duration) -> Result<()> {
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        let (sent, result) = mpsc::sync_channel(1);
        self.writer
            .as_ref()
            .context("app-server input closed")?
            .send((bytes, sent))
            .map_err(|_| anyhow!("app-server input closed"))?;
        result
            .recv_timeout(timeout)
            .context("app-server did not confirm input")??;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.request_outcome(method, params, timeout)
            .map_err(anyhow::Error::new)
    }

    /// Like `request`, but tells a timeout (the server may or may not have acted)
    /// apart from a failure (it reported an error or never got the request).
    fn request_outcome(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, QueueError> {
        let id = self.next_id;
        self.next_id += 1;
        let deadline = Instant::now() + timeout;
        self.send(
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            timeout,
        )
        .map_err(|e| {
            QueueError::TimedOut(format!("app-server input unconfirmed ({method}): {e:#}"))
        })?;
        self.await_reply(id, method, deadline)
            .map_err(|e| e.into_queue_error(method))
    }

    /// Wait for the reply to request `id` until `deadline`, handling events meanwhile.
    fn await_reply(
        &mut self,
        id: u64,
        method: &str,
        deadline: Instant,
    ) -> std::result::Result<Value, Reply> {
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return Err(Reply::Timeout);
            }
            let v = match self.rx.recv_timeout(remain) {
                Ok(v) => v,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(e) => return Err(Reply::Closed(format!("app-server disconnected after {method}: {e}"))),
            };
            if is_response(&v, id) {
                if let Some(err) = v.get("error") {
                    return Err(Reply::Error(format!(
                        "app-server error: {}",
                        err.get("message").and_then(Value::as_str).unwrap_or("unknown")
                    )));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            self.handle_event(&v);
        }
    }

    fn handle_event(&mut self, value: &Value) {
        if value.get("method").and_then(Value::as_str) == Some("turn/completed") {
            record_turn_completed(&mut self.finished_turns, value);
        } else if value.get("method").is_some() && value.get("id").is_some() {
            let _ = self.send(
                json!({
                    "jsonrpc": "2.0",
                    "id": value["id"],
                    "error": {
                        "code": -32601,
                        "message": "This unattended client cannot answer interactive requests"
                    }
                }),
                Duration::from_secs(1),
            );
        }
    }

    fn wait_for_turn(
        &mut self,
        thread: &str,
        turn: &str,
        deadline: Instant,
    ) -> Option<FinishedTurn> {
        loop {
            if let Some(event) = take_finished_turn(&mut self.finished_turns, thread, turn) {
                return Some(event);
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            let value = self.rx.recv_timeout(remaining).ok()?;
            self.handle_event(&value);
        }
    }

    fn list_pages<T: serde::de::DeserializeOwned>(
        &mut self,
        method: &str,
        mut params: Value,
    ) -> Result<Vec<T>> {
        let mut all = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let deadline = Instant::now() + QUEUE_TIMEOUT;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .context("Codex catalog request timed out")?;
            let v = self.request(method, params.clone(), remaining)?;
            all.extend(serde_json::from_value::<Vec<T>>(v["data"].clone())?);
            let Some(cursor) = v["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                return Ok(all);
            };
            if !seen.insert(cursor.to_owned()) {
                bail!("Codex returned a repeated pagination cursor");
            }
            params["cursor"] = json!(cursor);
        }
    }

    fn plan_preset(&mut self) -> Result<Value> {
        let response = self.request("collaborationMode/list", json!({}), QUEUE_TIMEOUT)?;
        response["data"]
            .as_array()
            .and_then(|data| data.iter().find(|entry| entry["mode"] == "plan"))
            .cloned()
            .context("Plan mode is unavailable in this Codex CLI.")
    }

    fn require_goals(&mut self) -> Result<()> {
        let features: Vec<Value> = self.list_pages("experimentalFeature/list", json!({}))?;
        if !features
            .iter()
            .any(|feature| feature["name"] == "goals" && feature["enabled"] == true)
        {
            bail!("Goals are unavailable or disabled in this Codex CLI.");
        }
        Ok(())
    }

    /// Read-only `model/list` (stable): visible OpenAI models and their supported
    /// reasoning effort options for the New Session picker.
    pub fn models(&mut self) -> Result<Vec<ModelInfo>> {
        let mut pages = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..50 {
            let mut params = json!({
                "includeHidden": false,
                "modelProvider": "openai",
            });
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            let v = self.request("model/list", params, Duration::from_secs(30))?;
            let next = v
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            pages.push(v);
            match next {
                Some(c) if seen.insert(c.clone()) => cursor = Some(c),
                Some(_) => bail!("Codex returned a repeated model pagination cursor"),
                None => break,
            }
        }
        parse_models(&pages)
    }

    /// Read-only `config/read` (stable): effective default model and reasoning effort
    /// configured in Codex for `cwd` (matches Codex Desktop's New Session selector).
    pub fn config_model_defaults(&mut self, cwd: Option<&str>) -> Result<(Option<String>, Option<String>)> {
        let mut params = json!({ "includeLayers": false });
        if let Some(dir) = cwd.filter(|d| !d.trim().is_empty()) {
            params["cwd"] = json!(dir);
        }
        let v = self.request("config/read", params, Duration::from_secs(30))?;
        Ok(parse_config_model_defaults(&v))
    }

    pub fn account_type(&mut self) -> Result<String> {
        let v = self.request("account/read", json!({}), Duration::from_secs(30))?;
        Ok(v.get("account")
            .and_then(|a| a.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string())
    }

    pub fn limits(&mut self) -> Result<RateLimits> {
        let v = self.request("account/rateLimits/read", json!({}), Duration::from_secs(30))?;
        RateLimits::from_value(&v)
    }

    /// Read-only `skills/list` (stable): the enabled skills Codex offers for a chat's
    /// folder. Without a folder, only skills that don't depend on one (user, system,
    /// admin); never repo skills from auto-resume's own working folder. `reload` re-scans
    /// skills from disk instead of using Codex's cache (newly installed skills show up).
    pub fn skills_list(&mut self, cwd: Option<&str>, reload: bool) -> Result<Vec<Skill>> {
        let mut params = match cwd {
            Some(c) => json!({ "cwds": [c] }),
            None => json!({}),
        };
        if reload {
            params["forceReload"] = json!(true);
        }
        let v = self.request("skills/list", params, Duration::from_secs(30))?;
        parse_skills(&v, cwd.is_none())
    }

    /// Read-only `mcpServerStatus/list` (stable): configured MCP servers, their
    /// tools, and resources for the panel's `/mcp` reference picker.
    pub fn mcp_servers(&mut self) -> Result<Vec<McpServer>> {
        let mut pages = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        // One deadline for the whole list, so a stalled server can't hold the picker.
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        for page in 0.. {
            if page == MCP_MAX_PAGES {
                bail!("Codex returned more than {MCP_MAX_PAGES} pages of MCP servers");
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                bail!("listing MCP servers timed out");
            }
            let mut params = json!({ "detail": "full" });
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            let v = self.request("mcpServerStatus/list", params, left.min(Duration::from_secs(30)))?;
            let next = v
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            pages.push(v);
            match next {
                Some(c) if seen.insert(c.clone()) => cursor = Some(c),
                Some(_) => bail!("Codex returned a repeated MCP pagination cursor"),
                None => break,
            }
        }
        parse_mcp_servers(&pages)
    }

    /// Read-only `thread/list`. `source_kinds = None` uses the server default.
    pub fn thread_list(&mut self, source_kinds: Option<&[String]>) -> Result<Vec<ThreadSummary>> {
        let mut params = json!({
            "limit": 100,
            "sortKey": "updated_at",
            "sortDirection": "desc",
            "archived": false
        });
        if let Some(kinds) = source_kinds {
            params["sourceKinds"] = json!(kinds);
        }
        Ok(self.thread_page(params)?.0)
    }

    /// Every chat, archived ones too, up to `max_pages` pages of 100 each per kind.
    pub fn thread_list_all(&mut self, max_pages: usize) -> Result<Vec<ThreadSummary>> {
        let mut out = Vec::new();
        for archived in [false, true] {
            let mut params = json!({
                "limit": 100,
                "sortKey": "updated_at",
                "sortDirection": "desc",
                "archived": archived
            });
            let mut seen = std::collections::HashSet::new();
            for _ in 0..max_pages {
                let (page, next) = self.thread_page(params.clone())?;
                out.extend(page);
                match next {
                    Some(cursor) if seen.insert(cursor.clone()) => params["cursor"] = json!(cursor),
                    _ => break,
                }
            }
        }
        Ok(out)
    }

    fn thread_page(&mut self, params: Value) -> Result<(Vec<ThreadSummary>, Option<String>)> {
        let v = self.request("thread/list", params, Duration::from_secs(30))?;
        let next = v["nextCursor"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let arr = v
            .get("data")
            .or_else(|| v.get("items"))
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("thread/list returned no data array"))?;
        let out = arr.iter().filter_map(ThreadSummary::from_list_entry).collect();
        Ok((out, next))
    }
}

/// One enabled skill, as `skills/list` describes it. auto-resume never opens `path`:
/// it is shown, and written into a prompt as `[$name](path)` when two skills share
/// a name.
#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub display_name: Option<String>,
    pub description: String,
    pub path: String,
    pub scope: String,
}

/// An MCP resource advertised by a configured server.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpResource {
    pub name: String,
    pub uri: String,
}

/// One configured MCP server, as `mcpServerStatus/list` describes it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpServer {
    pub name: String,
    pub runtime_status: Option<String>,
    pub auth_status: String,
    pub tools: Vec<String>,
    pub resources: Vec<McpResource>,
    /// True for Codex's built-in connector suite (`codex_apps`), so the picker
    /// keeps user-configured MCP servers first and groups built-ins separately.
    pub builtin: bool,
}

/// Read-only MCP inventory for a workspace folder (stable `mcpServerStatus/list`).
pub fn list_mcp(cwd: Option<&str>) -> Result<Vec<McpServer>> {
    list_mcp_for(&crate::wsl::active(), cwd)
}

pub fn list_mcp_for(backend: &crate::wsl::CodexBackend, cwd: Option<&str>) -> Result<Vec<McpServer>> {
    let mut app = AppServer::start_in_for(false, cwd, backend.clone())?;
    app.mcp_servers()
}

/// Pages of `mcpServerStatus/list` read before giving up (a list never needs this many).
const MCP_MAX_PAGES: usize = 50;

fn is_hidden_internal_mcp(name: &str, plugin_id: Option<&str>) -> bool {
    matches!(name, "codex_app" | "cua_repl" | "node_repl")
        || plugin_id.is_some_and(|p| p.ends_with("@openai-bundled"))
}

fn is_opaque_connector_resource(name: &str, uri: &str) -> bool {
    name.starts_with("plugin_connector_1p_") || uri.starts_with("plugin://plugin_connector_1p_")
}

fn parse_mcp_servers(pages: &[Value]) -> Result<Vec<McpServer>> {
    let mut out: Vec<McpServer> = Vec::new();
    for page in pages {
        let entries = page
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("mcpServerStatus/list returned no data array"))?;
        for s in entries {
            let Some(name) = s.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else {
                continue;
            };
            let plugin_id = s.get("pluginId").and_then(Value::as_str);
            if is_hidden_internal_mcp(name, plugin_id) {
                continue;
            }
            if out.iter().any(|existing| existing.name == name) {
                continue;
            }
            let runtime_status = s
                .get("runtimeStatus")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let auth_status = s
                .get("authStatus")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let mut tools: Vec<String> = s
                .get("tools")
                .and_then(Value::as_object)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            tools.sort();
            let mut resources: Vec<McpResource> = s
                .get("resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|r| {
                    let rname = r.get("name").and_then(Value::as_str)?;
                    let uri = r.get("uri").and_then(Value::as_str)?;
                    if is_opaque_connector_resource(rname, uri) {
                        return None;
                    }
                    Some(McpResource {
                        name: rname.to_string(),
                        uri: uri.to_string(),
                    })
                })
                .collect();
            resources.sort_by(|a, b| a.name.cmp(&b.name).then(a.uri.cmp(&b.uri)));
            let builtin = name == "codex_apps";
            out.push(McpServer {
                name: name.to_string(),
                runtime_status,
                auth_status,
                tools,
                resources,
                builtin,
            });
        }
    }
    out.sort_by(|a, b| a.builtin.cmp(&b.builtin).then(a.name.cmp(&b.name)));
    Ok(out)
}

fn parse_skills(v: &Value, no_cwd: bool) -> Result<Vec<Skill>> {
    let entries = v
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("skills/list returned no data array"))?;
    let str_of = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).map(str::to_owned);
    let mut out: Vec<Skill> = Vec::new();
    for entry in entries {
        for s in entry.get("skills").and_then(Value::as_array).into_iter().flatten() {
            let (Some(name), Some(path)) = (str_of(s, "name"), str_of(s, "path")) else { continue };
            if s.get("enabled").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let scope = str_of(s, "scope").unwrap_or_default();
            if no_cwd && scope == "repo" {
                continue;
            }
            if out.iter().any(|o| o.path == path) {
                continue; // the same skill listed for two folders
            }
            let iface = s.get("interface");
            let description = iface
                .and_then(|i| str_of(i, "shortDescription"))
                .or_else(|| str_of(s, "shortDescription"))
                .or_else(|| str_of(s, "description"))
                .unwrap_or_default();
            out.push(Skill {
                name,
                display_name: iface.and_then(|i| str_of(i, "displayName")),
                description,
                path,
                scope,
            });
        }
    }
    Ok(out)
}

fn value_to_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Object(_)) => v.and_then(|x| serde_json::to_string(x).ok()),
        _ => None,
    }
}

impl Drop for AppServer {
    fn drop(&mut self) {
        self.writer = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One reasoning effort choice advertised by a Codex model.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReasoningEffortOption {
    pub value: String,
    pub description: String,
}

/// One visible Codex model returned by `model/list`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelInfo {
    pub model: String,
    pub display_name: String,
    pub description: String,
    pub is_default: bool,
    pub default_reasoning_effort: String,
    pub supported_reasoning_efforts: Vec<ReasoningEffortOption>,
}

/// Read-only list of visible OpenAI models from Codex (stable `model/list`).
pub fn list_models() -> Result<Vec<ModelInfo>> {
    AppServer::start()?.models()
}

pub fn merge_model_defaults(
    cfg_model: Option<String>,
    cfg_effort: Option<String>,
    models: &[ModelInfo],
) -> (Option<String>, Option<String>) {
    let matched = cfg_model
        .as_deref()
        .and_then(|slug| models.iter().find(|m| m.model == slug))
        .or_else(|| models.iter().find(|m| m.is_default))
        .or_else(|| models.first());
    let model = cfg_model.or_else(|| matched.map(|m| m.model.clone()));
    let effort = cfg_effort.or_else(|| {
        matched
            .map(|m| m.default_reasoning_effort.clone())
            .filter(|s| !s.is_empty())
    });
    (model, effort)
}

fn parse_config_model_defaults(v: &Value) -> (Option<String>, Option<String>) {
    let cfg = v.get("config").unwrap_or(v);
    let clean = |k: &str| {
        cfg.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    (clean("model"), clean("model_reasoning_effort"))
}

fn parse_models(pages: &[Value]) -> Result<Vec<ModelInfo>> {
    let mut out = Vec::new();
    for page in pages {
        let entries = page
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("model/list returned no data array"))?;
        for m in entries {
            if m.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(slug) = m.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            if out.iter().any(|existing: &ModelInfo| existing.model == slug) {
                continue;
            }
            let display_name = m
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(slug)
                .to_string();
            let description = m
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let is_default = m.get("isDefault").and_then(Value::as_bool).unwrap_or(false);
            let default_reasoning_effort = m
                .get("defaultReasoningEffort")
                .and_then(Value::as_str)
                .unwrap_or("medium")
                .to_string();
            let supported_reasoning_efforts = m
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|opt| {
                    let value = opt.get("reasoningEffort").and_then(Value::as_str)?;
                    if value.is_empty() {
                        return None;
                    }
                    let description = opt
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    Some(ReasoningEffortOption {
                        value: value.to_string(),
                        description,
                    })
                })
                .collect();
            out.push(ModelInfo {
                model: slug.to_string(),
                display_name,
                description,
                is_default,
                default_reasoning_effort,
                supported_reasoning_efforts,
            });
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub roots: Vec<ProjectRoot>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectRoot {
    pub path: String,
}

/// Registered Codex Desktop projects (experimental read-only `project/list`).
pub fn list_projects() -> Result<Vec<Project>> {
    list_projects_for(&crate::wsl::active())
}

pub fn list_projects_for(backend: &crate::wsl::CodexBackend) -> Result<Vec<Project>> {
    projects_of(&mut AppServer::start_in_for(true, None, backend.clone())?, backend)
}

/// Marks a WSL chat's folder offered as a project. Codex Desktop keeps the projects it
/// opens in WSL to itself: that distro's own `project/list` doesn't have them.
const CHAT_FOLDER_ID: &str = "folder:";

/// `project/list`; in WSL also the folders its recent chats are in.
fn projects_of(app: &mut AppServer, backend: &crate::wsl::CodexBackend) -> Result<Vec<Project>> {
    let mut projects: Vec<Project> = app.list_pages("project/list", json!({}))?;
    if backend.is_wsl() {
        let chats = app.thread_list(None)?;
        let own = crate::service::projectless_root_for(backend).map(|p| p.to_string_lossy().into_owned());
        let home = crate::wsl::home_dir(backend);
        let folders = chat_folders(&chats, &projects, own.as_deref(), home.as_deref());
        projects.extend(folders.into_iter().filter(|p| crate::wsl::path_is_dir(backend, &p.roots[0].path)));
    }
    Ok(projects)
}

/// The Linux folders of `chats` that are no project yet, latest first; not the home
/// folder, nor those made for sessions with no project (inside `projectless`).
fn chat_folders(
    chats: &[ThreadSummary],
    projects: &[Project],
    projectless: Option<&str>,
    home: Option<&str>,
) -> Vec<Project> {
    let mut out: Vec<Project> = Vec::new();
    for cwd in chats.iter().filter_map(|t| t.cwd.as_deref()).map(|c| c.trim_end_matches('/')) {
        let inside = projectless.is_some_and(|root| Path::new(cwd).starts_with(root));
        let is_home = home.is_some_and(|h| h.trim_end_matches('/') == cwd);
        if !cwd.starts_with('/')
            || inside
            || is_home
            || project_for_workspace(projects, cwd).is_some()
            || project_for_workspace(&out, cwd).is_some()
        {
            continue;
        }
        out.push(Project {
            id: format!("{CHAT_FOLDER_ID}{cwd}"),
            name: cwd.rsplit('/').next().unwrap_or(cwd).to_owned(),
            roots: vec![ProjectRoot { path: cwd.to_owned() }],
        });
    }
    out
}

/// Shown when a new session's folder is not one of Codex's projects.
pub const NOT_A_PROJECT: &str =
    "Choose a Codex project folder. To use another folder, add it as a project in Codex first.";

fn same_workspace(a: &str, b: &str) -> bool {
    let trim = |s: &str| {
        let t = s.trim_end_matches(['/', '\\']);
        if t.is_empty() { s.to_owned() } else { t.to_owned() }
    };
    let (a, b) = (trim(&normalized_workspace(a)), trim(&normalized_workspace(b)));
    // A Linux path (a WSL project) keeps its case.
    if cfg!(windows) && !a.starts_with('/') { a.eq_ignore_ascii_case(&b) } else { a == b }
}

/// The Codex project with `cwd` as one of its roots. New sessions start only in
/// these: Codex has no public way to add a folder as a project, and a session
/// started anywhere else shows in Codex without a workspace.
pub fn project_for_workspace<'a>(projects: &'a [Project], cwd: &str) -> Option<&'a Project> {
    projects
        .iter()
        .find(|p| p.roots.iter().any(|r| same_workspace(&r.path, cwd)))
}

/// Scheduling-time check: `cwd` must be a Codex project's folder.
pub fn require_project(cwd: &str) -> Result<Project> {
    require_project_for(&crate::wsl::active(), cwd)
}

pub fn require_project_for(backend: &crate::wsl::CodexBackend, cwd: &str) -> Result<Project> {
    let projects = list_projects_for(backend).context("Could not read Codex's projects.")?;
    project_for_workspace(&projects, cwd)
        .cloned()
        .ok_or_else(|| anyhow!(NOT_A_PROJECT))
}

/// The names Codex itself reports, used to recognise what its New Session screen
/// shows. Labels on the screen are compared only with these, never with wording
/// written into this program, so a reworded or translated button simply stops
/// matching instead of being misread.
#[derive(Debug, Clone, Default)]
pub struct Vocabulary {
    /// `project/list`.
    pub projects: Vec<Project>,
    /// `collaborationMode/list`: the names of the Plan preset (e.g. "Plan").
    pub plan_names: Vec<String>,
    /// `experimentalFeature/list`: the goals feature's name and display name, when enabled.
    pub goal_names: Vec<String>,
}

const VOCABULARY_TTL: Duration = Duration::from_secs(60);

/// A failed lookup is remembered this long, so a failing Codex isn't asked again
/// (with a new app-server each time) on every panel detection.
const VOCABULARY_ERROR_TTL: Duration = Duration::from_secs(15);

pub fn new_session_vocabulary() -> Result<Vocabulary> {
    new_session_vocabulary_for(&crate::wsl::active())
}

/// The last answer for one backend, and a lock so that overlapping detections wait for one
/// look-up instead of each starting an app-server of their own.
#[derive(Default)]
struct VocabularyCache {
    last: std::sync::Mutex<Option<(Instant, std::result::Result<Vocabulary, String>)>>,
    fetching: std::sync::Mutex<()>,
    refreshing: std::sync::atomic::AtomicBool,
}

impl VocabularyCache {
    fn of(backend: &crate::wsl::CodexBackend) -> std::sync::Arc<Self> {
        use std::{collections::HashMap, sync::{Arc, Mutex, OnceLock}};
        static ALL: OnceLock<Mutex<HashMap<String, Arc<VocabularyCache>>>> = OnceLock::new();
        let mut all = ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
        all.entry(backend.as_id()).or_default().clone()
    }

    fn last(&self) -> Option<(Instant, std::result::Result<Vocabulary, String>)> {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The last answer while it is recent.
    fn recent(&self) -> Option<std::result::Result<Vocabulary, String>> {
        let (at, last) = self.last()?;
        let ttl = if last.is_ok() { VOCABULARY_TTL } else { VOCABULARY_ERROR_TTL };
        (at.elapsed() < ttl).then_some(last)
    }
}

pub fn new_session_vocabulary_for(backend: &crate::wsl::CodexBackend) -> Result<Vocabulary> {
    let cache = VocabularyCache::of(backend);
    if let Some(recent) = cache.recent() {
        return recent.map_err(|e| anyhow!(e));
    }
    let _fetching = cache.fetching.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(recent) = cache.recent() {
        return recent.map_err(|e| anyhow!(e));
    }
    let fetched = fetch_vocabulary_for(backend);
    let kept = fetched.as_ref().map(Clone::clone).map_err(|e| format!("{e:#}"));
    *cache.last.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), kept));
    fetched
}

/// The last vocabulary read, however old, at once; an old one is read again on the side,
/// for the next time. None: there is none yet, or the last look-up failed.
pub fn new_session_vocabulary_at_hand(backend: &crate::wsl::CodexBackend) -> Option<Vocabulary> {
    use std::sync::atomic::Ordering;
    let cache = VocabularyCache::of(backend);
    let last = cache.last()?.1.ok()?;
    if cache.recent().is_none() && !cache.refreshing.swap(true, Ordering::AcqRel) {
        let backend = backend.clone();
        std::thread::spawn(move || {
            struct Clear<'a>(&'a std::sync::atomic::AtomicBool);
            impl Drop for Clear<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _clear = Clear(&cache.refreshing);
            let _ = new_session_vocabulary_for(&backend);
        });
    }
    Some(last)
}

fn fetch_vocabulary_for(backend: &crate::wsl::CodexBackend) -> Result<Vocabulary> {
    let mut app = AppServer::start_in_for(true, None, backend.clone())?;
    let projects = app.list_pages("project/list", json!({}))?;
    let plan_names = app
        .request("collaborationMode/list", json!({}), Duration::from_secs(10))
        .ok()
        .and_then(|r| r["data"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry["mode"] == "plan")
        .filter_map(|entry| entry["name"].as_str().map(str::to_owned))
        .collect();
    let goal_names = app
        .list_pages::<Value>("experimentalFeature/list", json!({}))
        .unwrap_or_default()
        .iter()
        .filter(|f| f["name"] == "goals" && f["enabled"] == true)
        .flat_map(|f| [f["name"].as_str(), f["displayName"].as_str()])
        .flatten()
        .map(str::to_owned)
        .collect();
    Ok(Vocabulary { projects, plan_names, goal_names })
}

pub fn check_new_session_directives(target: &crate::model::NewSession) -> Result<()> {
    check_new_session_directives_for(&crate::wsl::active(), target)
}

pub fn check_new_session_directives_for(
    backend: &crate::wsl::CodexBackend,
    target: &crate::model::NewSession,
) -> Result<()> {
    if target.mode == crate::model::SessionMode::Default {
        return Ok(());
    }
    // A no-project session's base folder may not exist until its first run.
    let cwd = Some(target.cwd.as_str())
        .filter(|c| !target.no_project || crate::wsl::path_is_dir(backend, c));
    let mut app = AppServer::start_in_for(true, cwd, backend.clone())?;
    checked_mode(&mut app, target.mode).map(|_| ())
}

fn checked_mode(app: &mut AppServer, mode: crate::model::SessionMode) -> Result<Option<Value>> {
    use crate::model::SessionMode;
    match mode {
        SessionMode::Default => Ok(None),
        SessionMode::Plan => app.plan_preset().map(Some),
        SessionMode::Goal => app.require_goals().map(|()| None),
    }
}

/// Ordinary Windows paths preserve the spelling from project/list. Translate
/// only verbatim drive/UNC prefixes that would break project association.
pub fn normalized_workspace(cwd: &str) -> Cow<'_, str> {
    #[cfg(windows)]
    {
        if let Some(path) = cwd.strip_prefix(r"\\?\") {
            if path
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("UNC\\"))
            {
                return Cow::Owned(format!(r"\\{}", &path[4..]));
            }
            if path.as_bytes().get(1) == Some(&b':') {
                return Cow::Borrowed(path);
            }
        }
    }
    Cow::Borrowed(cwd)
}

/// The base folder for sessions with no project: absolute, and a folder if it exists
/// (it is made at the first run otherwise).
pub fn validate_projectless_root(root: &str) -> Result<()> {
    validate_projectless_root_for(&crate::wsl::active(), root)
}

pub fn validate_projectless_root_for(backend: &crate::wsl::CodexBackend, root: &str) -> Result<()> {
    if (cfg!(windows) && root.starts_with(r"\\?\")) || root.trim().is_empty() {
        bail!("Choose an absolute folder for sessions with no project.");
    }
    match backend {
        crate::wsl::CodexBackend::Wsl(_) => {
            if !root.starts_with('/') || crate::wsl::path_is_file(backend, root) {
                bail!("Choose an absolute Linux folder inside WSL for sessions with no project.");
            }
        }
        crate::wsl::CodexBackend::Native => {
            let display = crate::wsl::display_path(root, backend);
            let path = Path::new(&display);
            if !path.is_absolute() || (path.exists() && !path.is_dir()) {
                bail!("Choose an absolute folder for sessions with no project.");
            }
        }
    }
    Ok(())
}

/// A folder name from a session's title or prompt, as Codex names its no-project
/// chats' folders: lowercase words joined by "-", letters and digits of any script
/// kept, at most 48 characters. "session" when nothing is left.
fn projectless_folder_name(text: &str) -> String {
    let mut name = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if name.chars().count() >= 48 {
                break;
            }
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_end_matches('-');
    // Windows can't make a folder with a device's name ("con", "com1"…).
    let device = matches!(name, "con" | "prn" | "aux" | "nul")
        || (name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.as_bytes()[3].is_ascii_digit());
    if name.is_empty() {
        "session".to_owned()
    } else if device {
        format!("{name}-session")
    } else {
        name.to_owned()
    }
}

/// Make a new session's own folder, `<root>/<YYYY-MM-DD>/<name>` (local date), with
/// "-2", "-3"… added if that name is taken: never an existing folder.
fn make_projectless_folder(
    root: &str,
    date: chrono::NaiveDate,
    text: &str,
    backend: &crate::wsl::CodexBackend,
) -> Result<String> {
    let name = projectless_folder_name(text);
    match backend {
        crate::wsl::CodexBackend::Wsl(_) => {
            let day = format!("{}/{}", root.trim_end_matches('/'), date);
            if !crate::wsl::create_dir_all(backend, &day) {
                bail!("could not create the folder for a session with no project");
            }
            for n in 1..1000 {
                let dir = if n == 1 {
                    format!("{day}/{name}")
                } else {
                    format!("{day}/{name}-{n}")
                };
                if crate::wsl::create_dir_exclusive(backend, &dir) {
                    return Ok(dir);
                }
                if crate::wsl::path_is_dir(backend, &dir) {
                    continue;
                }
                bail!("could not create the folder for a session with no project");
            }
        }
        crate::wsl::CodexBackend::Native => {
            let day = Path::new(root).join(date.to_string());
            std::fs::create_dir_all(&day)?;
            for n in 1..1000 {
                let dir = if n == 1 { day.join(&name) } else { day.join(format!("{name}-{n}")) };
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Ok(dir.to_string_lossy().into_owned()),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
    bail!("too many folders with the same name")
}

pub fn validate_workspace(cwd: &str) -> Result<()> {
    validate_workspace_for(&crate::wsl::active(), cwd)
}

pub fn validate_workspace_for(backend: &crate::wsl::CodexBackend, cwd: &str) -> Result<()> {
    if (cfg!(windows) && cwd.starts_with(r"\\?\")) || cwd.trim().is_empty() {
        bail!("Choose an existing absolute working directory.");
    }
    match backend {
        crate::wsl::CodexBackend::Wsl(_) => {
            if !cwd.starts_with('/') || !crate::wsl::path_is_dir(backend, cwd) {
                bail!("Choose an existing absolute Linux working directory inside WSL.");
            }
        }
        crate::wsl::CodexBackend::Native => {
            let display = crate::wsl::display_path(cwd, backend);
            let path = Path::new(&display);
            if !path.is_absolute() || !path.is_dir() {
                bail!("Choose an existing absolute working directory.");
            }
        }
    }
    Ok(())
}

/// How long auto-resume's app-server may run the first turn (see `run_new_session`).
const STANDALONE_TURN_TIMEOUT: Duration = Duration::from_secs(12 * 60 * 60);
const GOAL_MAX_CHARS: usize = 4000;

fn plan_collaboration_mode(
    target: &crate::model::NewSession,
    preset: &Value,
    thread: &Value,
) -> Option<Value> {
    let explicit_model = target.model.as_deref().filter(|s| !s.is_empty());
    let explicit_effort = target.reasoning_effort.as_deref().filter(|s| !s.is_empty());
    let model = explicit_model
        .or_else(|| preset["model"].as_str())
        .or_else(|| thread["model"].as_str())?;
    let effort = explicit_effort
        .map(|e| json!(e))
        .or_else(|| preset.get("reasoning_effort").filter(|v| !v.is_null()).cloned())
        .unwrap_or_else(|| thread["reasoningEffort"].clone());
    Some(json!({
        "mode": "plan",
        "settings": {
            "model": model,
            "reasoning_effort": effort,
            "developer_instructions": null
        }
    }))
}

fn goal_objective(prompt: &str) -> String {
    prompt.trim().chars().take(GOAL_MAX_CHARS).collect()
}

const WSL_NO_ANSWER: &str = "WSL did not answer. Check that the distro still starts.";

/// Recorded per run (`runs.session_transport`): new sessions run on auto-resume's own
/// app-server. Older rows may say "proxy" (Codex Desktop's, no longer used) or
/// "standalone-timeout".
pub const TRANSPORT_STANDALONE: &str = "standalone";

/// Whether a recorded transport ran on auto-resume's own app-server.
pub fn is_standalone_transport(transport: &str) -> bool {
    transport.starts_with(TRANSPORT_STANDALONE)
}

/// auto-resume's own `codex app-server` in `cwd`, after a read-only `preflight`.
fn new_session_connection<T>(
    backend: &crate::wsl::CodexBackend,
    cwd: &str,
    preflight: impl FnOnce(&mut AppServer) -> Result<T>,
) -> Result<(AppServer, T)> {
    let mut app = AppServer::start_in_for(true, Some(cwd), backend.clone())?;
    let checked = preflight(&mut app)?;
    Ok((app, checked))
}

/// New sessions running on auto-resume's own `codex app-server` child in this process.
/// Codex Desktop doesn't show those while they run, and quitting this process ends them.
static STANDALONE_RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How many new sessions are starting or running in this process right now (the
/// desktop app shows it on the pill and asks before quitting or updating).
pub fn standalone_sessions_running() -> usize {
    STANDALONE_RUNNING.load(Ordering::SeqCst)
}

/// How many standalone sessions have ended in this process. It only grows, so a
/// poller sees every finish, even a run shorter than its polling interval.
pub fn standalone_sessions_ended() -> usize {
    STANDALONE_ENDED.load(Ordering::SeqCst)
}

static STANDALONE_ENDED: AtomicUsize = AtomicUsize::new(0);

/// Counts one standalone session while it lives, including through a panic.
struct StandaloneRun;

impl StandaloneRun {
    fn start() -> Self {
        STANDALONE_RUNNING.fetch_add(1, Ordering::SeqCst);
        StandaloneRun
    }
}

impl Drop for StandaloneRun {
    fn drop(&mut self) {
        STANDALONE_RUNNING.fetch_sub(1, Ordering::SeqCst);
        STANDALONE_ENDED.fetch_add(1, Ordering::SeqCst);
    }
}

/// Run a single scheduled turn in a new, durable session owned by this connection.
pub fn run_new_session(
    target: &crate::model::NewSession,
    prompt: &str,
    attachments: &[Attachment],
    title: Option<&str>,
    check_ownership: impl Fn() -> Result<()>,
    record_thread: impl FnOnce(&str, &str) -> Result<()>,
) -> (crate::model::ScheduleState, Option<&'static str>) {
    run_new_session_for(&crate::wsl::active(), target, prompt, attachments, title, check_ownership, record_thread)
}

#[allow(clippy::too_many_arguments)]
pub fn run_new_session_for(
    backend: &crate::wsl::CodexBackend,
    target: &crate::model::NewSession,
    prompt: &str,
    attachments: &[Attachment],
    title: Option<&str>,
    check_ownership: impl Fn() -> Result<()>,
    record_thread: impl FnOnce(&str, &str) -> Result<()>,
) -> (crate::model::ScheduleState, Option<&'static str>) {
    use crate::model::ScheduleState as State;
    let fail = |detail| (State::Failed, Some(detail));
    let unknown = |detail| (State::Unknown, Some(detail));
    // Counted until this function returns (the child is stopped right after).
    let _running = StandaloneRun::start();
    if !crate::wsl::wait_ready(backend) {
        return fail(WSL_NO_ANSWER);
    }
    // A session with no project: the checks run in the base folder, and its own
    // folder is made only right before the session starts (none left by a refusal).
    if target.no_project
        && (validate_projectless_root_for(backend, &target.cwd).is_err()
            || !crate::wsl::create_dir_all(backend, &target.cwd))
    {
        return fail("The folder for sessions with no project is not usable.");
    }
    let cwd = normalized_workspace(&target.cwd);
    if validate_workspace_for(backend, &cwd).is_err() {
        return fail("The selected workspace no longer exists.");
    }
    let connection = new_session_connection(backend, &cwd, |app| {
        let account_ok = app.account_type()? == "chatgpt";
        let plan = if account_ok { checked_mode(app, target.mode)? } else { None };
        let project = if target.no_project {
            None
        } else {
            let projects: Vec<Project> = app.list_pages("project/list", json!({}))?;
            project_for_workspace(&projects, &cwd).map(|p| p.id.clone())
        };
        Ok((account_ok, plan, project))
    });
    let Ok((mut app, (account_ok, plan, project))) = connection else {
        return fail("Could not confirm the Codex login, projects or selected session mode.");
    };
    if !account_ok {
        return (State::Refused, Some(LOGIN_REQUIRED));
    }
    // Checked again here: the folder may have been removed from Codex's projects since. A
    // WSL chat's folder has no project to name; that it still exists was checked above.
    let chat_folder = backend.is_wsl()
        && target.project_id.as_deref().is_some_and(|id| id.starts_with(CHAT_FOLDER_ID));
    if project.is_none() && !target.no_project && !chat_folder {
        return (State::Refused, Some(NOT_A_PROJECT));
    }
    let mut params = json!({
        "cwd": cwd,
        "ephemeral": false,
        "approvalPolicy": "never",
        "sandbox": target.sandbox.as_str(),
        "modelProvider": "openai",
    });
    // None: no project, as in Codex's own no-project chats.
    if let Some(project) = project {
        params["projectId"] = json!(project);
    }
    if let Some(model) = target.model.as_deref().filter(|s| !s.is_empty()) {
        params["model"] = json!(model);
    }
    if check_ownership().is_err() {
        return unknown(
            "The scheduled run could no longer be confirmed before starting a session.",
        );
    }
    let mut made = None;
    if target.no_project {
        let text = title.filter(|t| !t.trim().is_empty()).unwrap_or(prompt);
        match make_projectless_folder(&target.cwd, chrono::Local::now().date_naive(), text, backend) {
            Ok(dir) => {
                params["cwd"] = json!(dir);
                made = Some(dir);
            }
            Err(_) => return fail("Could not create the new session's folder."),
        }
    }
    let thread = match app.request_outcome("thread/start", params, QUEUE_TIMEOUT) {
        Ok(thread) => thread,
        Err(QueueError::TimedOut(_)) => {
            return unknown("Could not confirm new session creation. Check Codex.")
        }
        Err(_) => {
            // Refused: no session uses the folder just made (removed only if empty).
            if let Some(dir) = made {
                let _ = std::fs::remove_dir(crate::wsl::display_path(&dir, backend));
            }
            return fail("Codex rejected new session creation.");
        }
    };
    let Some(thread_id) = thread.pointer("/thread/id").and_then(Value::as_str) else {
        return unknown("Codex did not return the new session identifier.");
    };
    if record_thread(thread_id, TRANSPORT_STANDALONE).is_err() {
        return unknown("Could not record the new session locally.");
    }
    if thread["modelProvider"] != "openai" {
        return (
            State::Refused,
            Some("Codex did not confirm the first-party model provider."),
        );
    }

    // Best-effort persist explicit model / reasoning effort onto the thread settings
    // so the chosen model and effort stick when reopened in Codex Desktop.
    let explicit_model = target.model.as_deref().filter(|s| !s.is_empty());
    let explicit_effort = target.reasoning_effort.as_deref().filter(|s| !s.is_empty());
    if explicit_model.is_some() || explicit_effort.is_some() {
        let mut settings = json!({ "threadId": thread_id });
        if let Some(m) = explicit_model {
            settings["model"] = json!(m);
        }
        if let Some(e) = explicit_effort {
            settings["effort"] = json!(e);
        }
        let _ = app.request("thread/settings/update", settings, Duration::from_secs(10));
    }

    let mut title_to_retry = None;
    if let Some(name) = title {
        if app
            .request(
                "thread/name/set",
                json!({"threadId": thread_id, "name": name}),
                Duration::from_secs(10),
            )
            .is_err()
        {
            title_to_retry = Some(name);
        }
    }

    let text = crate::attach::compose(prompt, attachments);
    let images: Vec<(&str, &[u8])> = attachments
        .iter()
        .filter_map(Attachment::as_image)
        .collect();
    let mut turn_params = json!({
        "threadId": thread_id,
        "input": queue_input(&text, &images),
        "clientUserMessageId": uuid::Uuid::new_v4().to_string(),
    });
    if let Some(preset) = plan {
        let Some(mode) = plan_collaboration_mode(target, &preset, &thread) else {
            return fail("Codex did not return a model for Plan mode.");
        };
        turn_params["collaborationMode"] = mode;
    } else {
        if let Some(m) = explicit_model {
            turn_params["model"] = json!(m);
        }
        if let Some(e) = explicit_effort {
            turn_params["effort"] = json!(e);
        }
    }

    if target.mode == crate::model::SessionMode::Goal {
        match app.request_outcome(
            "thread/goal/set",
            json!({
                "threadId": thread_id,
                "origin": "user",
                "objective": goal_objective(prompt),
                "tokenBudget": null,
            }),
            QUEUE_TIMEOUT,
        ) {
            Ok(_) => {}
            Err(QueueError::TimedOut(_)) => {
                return unknown("Could not confirm that Codex set the goal.")
            }
            Err(_) => return fail("Codex rejected the scheduled goal."),
        }
    }
    if check_ownership().is_err() {
        return unknown(
            "The scheduled run could no longer be confirmed before the first turn.",
        );
    }
    // auto-resume's app-server runs the turn itself and stops it when auto-resume lets
    // go of it, so it gets a long time.
    let deadline = Instant::now() + STANDALONE_TURN_TIMEOUT;
    let turn = match app.request_outcome("turn/start", turn_params, QUEUE_TIMEOUT) {
        Ok(turn) => turn,
        Err(QueueError::TimedOut(_)) => {
            return unknown("Could not confirm that the first turn started. Check Codex.")
        }
        Err(_) => return fail("Codex rejected the scheduled first turn."),
    };
    let Some(turn_id) = turn.pointer("/turn/id").and_then(Value::as_str) else {
        return unknown("Codex did not return the first turn identifier.");
    };
    let Some(done) = app.wait_for_turn(thread_id, turn_id, deadline) else {
        if Instant::now() >= deadline {
            return unknown(
                "The first turn was still running after 12 hours and was stopped. Check Codex.",
            );
        }
        return unknown("First-turn completion could not be confirmed. Check Codex.");
    };
    if matches!(done.status.as_str(), "failed" | "interrupted") {
        return fail(turn_failure(&done.status, done.error.as_deref()));
    }
    if done.status != "completed" {
        return unknown("Codex reported an unfamiliar first-turn status.");
    }
    if let Some(name) = title_to_retry {
        if app
            .request(
                "thread/name/set",
                json!({"threadId": thread_id, "name": name}),
                QUEUE_TIMEOUT,
            )
            .is_err()
        {
            return (
                State::Completed,
                Some("The first turn completed, but Codex did not confirm the custom title."),
            );
        }
    }
    (State::Completed, None)
}

/// Pick up a new session whose first turn was cut off because the process running
/// it on its own app-server stopped (quit, update or crash). Codex saves that turn as
/// `interrupted` and never resumes it by itself, so this resumes the thread on a
/// fresh app-server and sends one follow-up turn: no input (what Codex Desktop does
/// after it restarts) or "Continue where you left off.".
pub fn continue_new_session(
    target: &crate::model::NewSession,
    thread_id: &str,
    follow_up: crate::store::FollowUp,
    check_ownership: impl Fn() -> Result<()>,
) -> (crate::model::ScheduleState, Option<&'static str>) {
    continue_new_session_for(&crate::wsl::active(), target, thread_id, follow_up, check_ownership)
}

pub fn continue_new_session_for(
    backend: &crate::wsl::CodexBackend,
    target: &crate::model::NewSession,
    thread_id: &str,
    follow_up: crate::store::FollowUp,
    check_ownership: impl Fn() -> Result<()>,
) -> (crate::model::ScheduleState, Option<&'static str>) {
    use crate::model::ScheduleState as State;
    let _running = StandaloneRun::start();
    if !crate::wsl::wait_ready(backend) {
        return (State::Unknown, Some(WSL_NO_ANSWER));
    }
    // A no-project session's own folder was made at its run; the thread keeps it, so
    // the resume leaves the folder out and the app-server starts in the base folder.
    let cwd = normalized_workspace(&target.cwd);
    if validate_workspace_for(backend, &cwd).is_err() {
        return (State::Failed, Some("The selected workspace no longer exists."));
    }
    let Ok(mut app) = AppServer::start_in_for(true, Some(&cwd), backend.clone()) else {
        return (
            State::Unknown,
            Some("auto-resume restarted during the first turn and could not reopen the session. Check Codex."),
        );
    };
    let resumed = app.request_outcome(
        "thread/resume",
        {
            let mut params = json!({
                "threadId": thread_id,
                "cwd": cwd,
                "approvalPolicy": "never",
                "sandbox": target.sandbox.as_str(),
                "modelProvider": "openai",
            });
            if target.no_project {
                params.as_object_mut().map(|p| p.remove("cwd"));
            }
            params
        },
        QUEUE_TIMEOUT,
    );
    let Ok(thread) = resumed else {
        return (
            State::Unknown,
            Some("auto-resume restarted during the first turn and could not reopen the session. Check Codex."),
        );
    };
    // Only the scheduled first turn may be there: more turns mean the session was
    // already picked up in Codex, and auto-resume leaves it alone.
    let turns = thread.pointer("/thread/turns").and_then(Value::as_array).cloned().unwrap_or_default();
    let status = match turns.as_slice() {
        [] => {
            return (
                State::Failed,
                Some("auto-resume stopped before the first turn started; the scheduled prompt was not sent."),
            )
        }
        [first] => first["status"].as_str().unwrap_or_default().to_owned(),
        _ => {
            return (
                State::Completed,
                Some("auto-resume restarted during the first turn; the session was continued in Codex."),
            )
        }
    };
    match status.as_str() {
        // It finished before auto-resume stopped; only the result went unrecorded.
        "completed" => return (State::Completed, None),
        "failed" => {
            let code = turns.first().and_then(turn_error_code);
            return (State::Failed, Some(turn_failure(&status, code.as_deref())));
        }
        "interrupted" => {}
        // Still running somewhere else (another auto-resume process or Codex): never
        // start a second turn alongside it.
        "inProgress" => {
            return (State::Unknown, Some("The first turn is still running elsewhere. Check Codex."))
        }
        _ => return (State::Unknown, Some("Codex reported an unfamiliar first-turn status.")),
    }
    match app.account_type() {
        Ok(account) if account == "chatgpt" => {}
        Ok(_) => return (State::Refused, Some(LOGIN_REQUIRED)),
        Err(_) => {
            return (
                State::Unknown,
                Some("auto-resume restarted during the first turn and could not confirm the Codex login. Check Codex."),
            );
        }
    }
    if thread["modelProvider"] != "openai" {
        return (
            State::Refused,
            Some("Codex did not confirm the first-party model provider."),
        );
    }
    let input = match follow_up {
        crate::store::FollowUp::Empty => json!([]),
        crate::store::FollowUp::Continue => {
            json!([{"type": "text", "text": "Continue where you left off.", "text_elements": []}])
        }
    };
    if check_ownership().is_err() {
        return (
            State::Unknown,
            Some("The scheduled run could no longer be confirmed before continuing it."),
        );
    }
    let deadline = Instant::now() + STANDALONE_TURN_TIMEOUT;
    let mut turn_params = json!({"threadId": thread_id, "input": input});
    // Keep the session's collaboration mode (Plan) for the follow-up, as its first
    // turn had it; the thread's model and effort carry over on their own. Never
    // silently downgrade a Plan session to Default if `thread/resume` omits it.
    if let Some(mode) = thread.get("collaborationMode").filter(|m| m.is_object()) {
        turn_params["collaborationMode"] = mode.clone();
    } else if target.mode == crate::model::SessionMode::Plan {
        let plan = app
            .plan_preset()
            .ok()
            .and_then(|preset| plan_collaboration_mode(target, &preset, &thread));
        let Some(mode) = plan else {
            return (
                State::Unknown,
                Some("Could not confirm Plan mode before continuing the session. Check Codex."),
            );
        };
        turn_params["collaborationMode"] = mode;
    }
    let turn = match app.request_outcome("turn/start", turn_params, QUEUE_TIMEOUT) {
        Ok(turn) => turn,
        Err(QueueError::TimedOut(_)) => {
            return (State::Unknown, Some("Could not confirm that the follow-up turn started. Check Codex."))
        }
        Err(_) => return (State::Failed, Some("Codex rejected the follow-up turn after auto-resume restarted.")),
    };
    let Some(turn_id) = turn.pointer("/turn/id").and_then(Value::as_str) else {
        return (State::Unknown, Some("Codex did not return the follow-up turn identifier."));
    };
    match app.wait_for_turn(thread_id, turn_id, deadline) {
        Some(done) if done.status == "completed" => (
            State::Completed,
            Some(match follow_up {
                crate::store::FollowUp::Empty => {
                    "auto-resume restarted during the first turn; Codex followed up where it stopped."
                }
                crate::store::FollowUp::Continue => {
                    "auto-resume restarted during the first turn; it continued where it left off."
                }
            }),
        ),
        Some(done) if matches!(done.status.as_str(), "failed" | "interrupted") => {
            (State::Failed, Some(turn_failure(&done.status, done.error.as_deref())))
        }
        Some(_) => (State::Unknown, Some("Codex reported an unfamiliar follow-up turn status.")),
        None => (State::Unknown, Some("Follow-up turn completion could not be confirmed. Check Codex.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_starting_with_a_hyphen_is_not_read_as_an_option() {
        let args = queue_args("t1", "- fix the tests");
        assert_eq!(args, ["queue", "--thread", "t1", "--message=- fix the tests"]);
    }

    #[test]
    fn only_a_codex_can_be_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("notepad.exe");
        std::fs::write(&other, "").unwrap();
        for bad in ["codex.exe", dir.path().join("codex.exe").to_str().unwrap(), other.to_str().unwrap()] {
            assert_eq!(choose(bad).unwrap_err().to_string(), "i18n:cli.not_codex", "{bad}");
        }
        // Named like it, but not a program that knows `codex queue`.
        let fake = dir.path().join("codex-x64.exe");
        std::fs::write(&fake, "").unwrap();
        assert_eq!(choose(fake.to_str().unwrap()).unwrap_err().to_string(), "i18n:cli.no_queue");
    }

    #[cfg(unix)]
    #[test]
    fn codex_can_find_node_beside_it_or_in_homebrew() {
        let path = child_path(Path::new("/n/bin/codex"), Some("/usr/bin:/bin".into())).unwrap();
        assert_eq!(path, "/usr/bin:/bin:/n/bin:/opt/homebrew/bin:/usr/local/bin");
    }

    #[test]
    fn a_wsl_chats_folder_is_offered_once_and_only_a_real_one() {
        let chat = |cwd: &str| ThreadSummary::from_list_entry(&json!({ "id": cwd, "cwd": cwd })).unwrap();
        let chats = [
            chat("/home/a/app"), chat("/home/a/app/"), chat("/home/a/known"), chat("/home/a"),
            chat("/home/a/Documents/Codex/2026-12-26/x"), chat(r"C:\work\win"), chat("/mnt/d/Lib"),
        ];
        let known = [Project { id: "p".into(), name: "k".into(), roots: vec![ProjectRoot { path: "/home/a/known".into() }] }];
        let got = chat_folders(&chats, &known, Some("/home/a/Documents/Codex"), Some("/home/a"));
        let got: Vec<_> = got.iter().map(|p| (p.name.as_str(), p.id.as_str())).collect();
        assert_eq!(got, [("app", "folder:/home/a/app"), ("Lib", "folder:/mnt/d/Lib")]);
    }

    #[test]
    fn no_project_folder_names_follow_codex() {
        assert_eq!(projectless_folder_name("Please use grill-me, then report!"), "please-use-grill-me-then-report");
        assert_eq!(projectless_folder_name("  日报 {2026}  "), "日报-2026");
        assert_eq!(projectless_folder_name("!!!"), "session");
        assert_eq!(projectless_folder_name("Con"), "con-session");
        assert_eq!(projectless_folder_name("COM1"), "com1-session");
        assert_eq!(projectless_folder_name("Console"), "console");
        assert_eq!(projectless_folder_name(&"a".repeat(80)).len(), 48);
    }

    #[test]
    fn no_project_folders_are_never_reused() {
        let root = std::env::temp_dir().join(format!("ar-np-{}", uuid::Uuid::new_v4()));
        let root_s = root.to_string_lossy().into_owned();
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let native = crate::wsl::CodexBackend::Native;
        let a = make_projectless_folder(&root_s, day, "Daily notes", &native).unwrap();
        let b = make_projectless_folder(&root_s, day, "Daily notes", &native).unwrap();
        assert!(a.ends_with("daily-notes") && b.ends_with("daily-notes-2"), "{a} {b}");
        assert!(Path::new(&a).starts_with(root.join("2026-12-12")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The standalone counts are process-wide: tests that move them take turns.
    static STANDALONE_COUNTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn every_ended_session_is_counted_even_a_short_one() {
        let _turn = STANDALONE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
        let before = standalone_sessions_ended();
        drop(StandaloneRun::start());
        // Other tests may end runs too: the count only grows.
        assert!(standalone_sessions_ended() > before);
    }

    #[test]
    fn thread_list_title_falls_back_to_preview() {
        for (row, expected) in [
            (json!({"name": "Chosen", "preview": "First message"}), Some("Chosen")),
            (json!({"name": null, "preview": "First message"}), Some("First message")),
            (json!({"name": " \t", "preview": " one\r\n  two\tthree "}), Some("one two three")),
            (json!({"preview": "  First message  "}), Some("First message")),
            (json!({"name": " ", "preview": "\n "}), None),
            (json!({}), None),
        ] {
            let mut row = row;
            row["id"] = json!("chat");
            let thread = ThreadSummary::from_list_entry(&row).unwrap();
            assert_eq!(thread.display_title(), expected);
        }
    }

    #[test]
    fn parses_queue_item_id_when_present() {
        assert_eq!(
            parse_item_id("Queued message 00000000-0000-4000-8000-000000000001 for thread x").as_deref(),
            Some("00000000-0000-4000-8000-000000000001")
        );
        assert_eq!(parse_item_id("ok"), None);
    }

    #[test]
    fn detects_queue_help_vs_root_help() {
        assert!(is_queue_help(
            "Queue a message for an existing session\n\nUsage: codex queue [OPTIONS] --thread <THREAD> --message <TEXT>"
        ));
        assert!(!is_queue_help(
            "Codex CLI\n\nUsage: codex [OPTIONS] [PROMPT]\n       codex [OPTIONS] <COMMAND> [ARGS]"
        ));
    }

    #[cfg(windows)]
    #[test]
    fn timeout_kills_a_hung_command_windows() {
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "6", "127.0.0.1"]);
        let started = Instant::now();
        assert!(run_with_timeout(cmd, Duration::from_millis(250)).unwrap().is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(windows)]
    #[test]
    fn completed_command_returns_output_windows() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo hi"]);
        let out = run_with_timeout(cmd, Duration::from_secs(5)).unwrap().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    }

    #[test]
    fn new_sessions_only_match_codex_project_folders() {
        let project = |id: &str, roots: &[&str]| Project {
            id: id.into(),
            name: id.into(),
            roots: roots.iter().map(|r| ProjectRoot { path: (*r).into() }).collect(),
        };
        let projects = [project("a", &["/work/app"]), project("b", &["/work/lib", "/work/docs/"]), project("c", &[r"C:\Work\Win"])];
        let id = |cwd| project_for_workspace(&projects, cwd).map(|p| p.id.as_str());
        assert_eq!(id("/work/app"), Some("a"));
        assert_eq!(id("/work/app/"), Some("a"));
        assert_eq!(id("/work/docs"), Some("b"));
        assert_eq!(id("/work/app/src"), None, "a subfolder is not the project");
        assert_eq!(id("/work/other"), None);
        assert_eq!(id("/work/App"), None, "a Linux path keeps its case, in WSL too");
        assert_eq!(id(r"c:\work\win"), if cfg!(windows) { Some("c") } else { None });
    }

    #[test]
    fn plan_collaboration_mode_prefers_explicit_then_preset_then_thread() {
        use crate::model::{NewSession, SessionMode, SessionSandbox};
        let mut target = NewSession {
            cwd: "/w".into(),
            no_project: false,
            project_id: None,
            project_name: None,
            title: None,
            sandbox: SessionSandbox::WorkspaceWrite,
            mode: SessionMode::Plan,
            model: Some("gpt-5.6-luna".into()),
            reasoning_effort: Some("high".into()),
        };
        let preset = json!({"model": "gpt-preset", "reasoning_effort": "medium"});
        let thread = json!({"model": "gpt-thread", "reasoningEffort": "low"});
        let explicit = plan_collaboration_mode(&target, &preset, &thread).unwrap();
        assert_eq!(explicit["mode"], "plan");
        assert_eq!(explicit["settings"]["model"], "gpt-5.6-luna");
        assert_eq!(explicit["settings"]["reasoning_effort"], "high");

        target.model = None;
        target.reasoning_effort = None;
        let from_preset = plan_collaboration_mode(&target, &preset, &thread).unwrap();
        assert_eq!(from_preset["settings"]["model"], "gpt-preset");
        assert_eq!(from_preset["settings"]["reasoning_effort"], "medium");

        let from_thread = plan_collaboration_mode(&target, &json!({}), &thread).unwrap();
        assert_eq!(from_thread["settings"]["model"], "gpt-thread");
        assert_eq!(from_thread["settings"]["reasoning_effort"], "low");

        assert!(plan_collaboration_mode(&target, &json!({}), &json!({})).is_none());
    }

    #[test]
    fn standalone_count_falls_back_even_after_a_panic() {
        let _turn = STANDALONE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
        let before = standalone_sessions_running();
        {
            let _a = StandaloneRun::start();
            assert_eq!(standalone_sessions_running(), before + 1);
        }
        let r = std::panic::catch_unwind(|| {
            let _b = StandaloneRun::start();
            panic!("worker failed");
        });
        assert!(r.is_err());
        assert_eq!(standalone_sessions_running(), before);
    }

    #[test]
    fn a_failed_turn_says_why() {
        let why = |turn: Value| {
            let mut buf = Vec::new();
            record_turn_completed(&mut buf, &json!({"method": "turn/completed", "params": {"threadId": "t", "turn": turn}}));
            turn_failure(&buf[0].status, buf[0].error.as_deref())
        };
        let failed = |info: Value| why(json!({"id": "1", "status": "failed", "error": {"message": "private", "codexErrorInfo": info}}));
        assert_eq!(failed(json!("usageLimitExceeded")), "The Codex usage limit was reached.");
        assert_eq!(
            failed(json!({"responseStreamDisconnected": {"httpStatusCode": 502}})),
            "The connection to Codex's servers failed."
        );
        // A code this build doesn't know, or none.
        assert!(failed(json!("somethingNew")).starts_with("The turn failed."));
        assert!(failed(Value::Null).starts_with("The turn failed."));
        assert_eq!(
            why(json!({"id": "1", "status": "interrupted", "error": null})),
            "The turn was interrupted before it finished."
        );
    }

    #[test]
    fn buffered_turn_completions_preserve_target_across_other_threads() {
        let mut buf = Vec::new();
        record_turn_completed(
            &mut buf,
            &json!({"method": "turn/completed", "params": {"threadId": "t-ours", "turn": {"id": "turn-1", "status": "completed"}}}),
        );
        record_turn_completed(
            &mut buf,
            &json!({"method": "turn/completed", "params": {"threadId": "t-other", "turn": {"id": "turn-9", "status": "interrupted"}}}),
        );
        let ours = take_finished_turn(&mut buf, "t-ours", "turn-1").expect("our turn must not be overwritten");
        assert_eq!(ours.status, "completed");
        assert!(take_finished_turn(&mut buf, "t-ours", "turn-1").is_none());
        let other = take_finished_turn(&mut buf, "t-other", "turn-9").expect("other turn stays buffered");
        assert_eq!(other.status, "interrupted");
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_a_hung_command() {
        let mut cmd = Command::new("sleep");
        cmd.arg("5");
        let started = Instant::now();
        assert!(run_with_timeout(cmd, Duration::from_millis(200)).unwrap().is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn a_quick_command_is_not_held_up() {
        // The best of several, so that a busy computer doesn't fail it.
        let best = (0..10)
            .map(|_| {
                let began = Instant::now();
                run_with_timeout(Command::new("echo"), Duration::from_secs(5)).unwrap().unwrap();
                began.elapsed()
            })
            .min()
            .unwrap();
        assert!(best < Duration::from_millis(60), "{best:?}");
    }

    #[cfg(unix)]
    #[test]
    fn completed_command_returns_output() {
        let mut cmd = Command::new("echo");
        cmd.arg("hi");
        let out = run_with_timeout(cmd, Duration::from_secs(5)).unwrap().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    }
}


#[cfg(test)]
mod attachment_payload_tests {
    use super::queue_input;

    #[test]
    fn image_payload_is_a_data_url_beside_the_text() {
        let v = queue_input("Review.", &[("image/png", b"f")]);
        assert_eq!(v[0]["type"], "text");
        assert_eq!(v[0]["text"], "Review.");
        assert_eq!(v[1]["type"], "image");
        assert_eq!(v[1]["url"], "data:image/png;base64,Zg==");
    }
}

#[cfg(test)]
mod skills_tests {

    #[test]
    fn skills_list_keeps_enabled_skills_once_and_drops_repo_skills_without_a_folder() {
        let v = serde_json::json!({ "data": [
            { "cwd": "/w", "errors": [], "skills": [
                { "name": "wait-what", "description": "Long.", "shortDescription": "Short.",
                  "path": "/h/.agents/skills/wait-what/SKILL.md", "scope": "user", "enabled": true },
                { "name": "inspire", "description": "D", "path": "/h/.agents/skills/inspire/SKILL.md",
                  "scope": "user", "enabled": true, "interface": { "displayName": "INSPIRE", "shortDescription": "HEP" } },
                { "name": "off", "description": "D", "path": "/h/off/SKILL.md", "scope": "user", "enabled": false },
                { "name": "local", "description": "D", "path": "/w/.agents/skills/local/SKILL.md", "scope": "repo", "enabled": true }
            ]},
            { "cwd": "/v", "errors": [], "skills": [
                { "name": "wait-what", "description": "Long.", "path": "/h/.agents/skills/wait-what/SKILL.md",
                  "scope": "user", "enabled": true }
            ]}
        ]});
        let with_cwd = super::parse_skills(&v, false).unwrap();
        let names: Vec<_> = with_cwd.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["wait-what", "inspire", "local"]);
        assert_eq!(with_cwd[0].description, "Short.");
        assert_eq!(with_cwd[1].display_name.as_deref(), Some("INSPIRE"));
        assert_eq!(with_cwd[1].description, "HEP");
        let without = super::parse_skills(&v, true).unwrap();
        assert!(without.iter().all(|s| s.scope != "repo"));
        assert!(super::parse_skills(&serde_json::json!({}), false).is_err());
    }

    #[test]
    fn mcp_servers_filters_internal_plumbing_and_sorts_user_servers_first() {
        let page1 = serde_json::json!({
            "data": [
                { "name": "codex_app", "pluginId": "codex-app-tools@openai-bundled", "authStatus": "unsupported", "runtimeStatus": null, "tools": {}, "resources": [] },
                { "name": "cua_repl", "pluginId": "unified-computer-use@openai-bundled", "authStatus": "unsupported", "runtimeStatus": null, "tools": { "js": {} }, "resources": [] },
                { "name": "node_repl", "pluginId": null, "authStatus": "unsupported", "runtimeStatus": null, "tools": { "js": {} }, "resources": [] },
                {
                    "name": "codex_apps",
                    "pluginId": null,
                    "authStatus": "bearerToken",
                    "runtimeStatus": null,
                    "tools": { "zeta": {}, "alpha": {} },
                    "resources": [
                        { "name": "plugin_connector_1p_abc", "uri": "plugin://plugin_connector_1p_abc" },
                        { "name": "Workspace Docs", "uri": "docs://workspace" }
                    ]
                }
            ]
        });
        let page2 = serde_json::json!({
            "data": [
                {
                    "name": "llm_for_zotero",
                    "pluginId": null,
                    "authStatus": "bearerToken",
                    "runtimeStatus": null,
                    "tools": { "paper_read": {}, "library_search": {} },
                    "resources": []
                },
                {
                    "name": "llm_for_zotero",
                    "pluginId": null,
                    "authStatus": "bearerToken",
                    "runtimeStatus": null,
                    "tools": { "paper_read": {} },
                    "resources": []
                }
            ]
        });
        let parsed = super::parse_mcp_servers(&[page1, page2]).unwrap();
        let names: Vec<_> = parsed.iter().map(|s| (s.name.as_str(), s.builtin)).collect();
        assert_eq!(names, [("llm_for_zotero", false), ("codex_apps", true)]);
        assert_eq!(parsed[0].tools, ["library_search", "paper_read"]);
        assert_eq!(parsed[1].tools, ["alpha", "zeta"]);
        assert_eq!(parsed[1].resources.len(), 1);
        assert_eq!(parsed[1].resources[0].name, "Workspace Docs");
        assert!(super::parse_mcp_servers(&[serde_json::json!({})]).is_err());
    }

    #[test]
    fn model_list_parses_visible_models_and_efforts() {
        let page = serde_json::json!({
            "data": [
                {
                    "id": "gpt-5.6-luna",
                    "model": "gpt-5.6-luna",
                    "displayName": "GPT-5.6 Luna",
                    "description": "Flagship",
                    "hidden": false,
                    "isDefault": true,
                    "defaultReasoningEffort": "medium",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low", "description": "Fast" },
                        { "reasoningEffort": "medium", "description": "Balanced" },
                        { "reasoningEffort": "high", "description": "Thorough" }
                    ]
                },
                {
                    "id": "secret-hidden",
                    "model": "secret-hidden",
                    "displayName": "Hidden",
                    "description": "",
                    "hidden": true,
                    "isDefault": false,
                    "defaultReasoningEffort": "low",
                    "supportedReasoningEfforts": []
                }
            ]
        });
        let models = super::parse_models(&[page]).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].model, "gpt-5.6-luna");
        assert_eq!(models[0].display_name, "GPT-5.6 Luna");
        assert!(models[0].is_default);
        assert_eq!(models[0].default_reasoning_effort, "medium");
        let efforts: Vec<_> = models[0]
            .supported_reasoning_efforts
            .iter()
            .map(|e| e.value.as_str())
            .collect();
        assert_eq!(efforts, ["low", "medium", "high"]);
        assert!(super::parse_models(&[serde_json::json!({})]).is_err());

        let cfg = serde_json::json!({
            "config": { "model": "gpt-5.6-luna", "model_reasoning_effort": "high" }
        });
        let (cm, ce) = super::parse_config_model_defaults(&cfg);
        assert_eq!(cm.as_deref(), Some("gpt-5.6-luna"));
        assert_eq!(ce.as_deref(), Some("high"));
        assert_eq!(
            super::merge_model_defaults(cm, ce, &models),
            (Some("gpt-5.6-luna".into()), Some("high".into()))
        );
        // When config omits effort, fall back to the matched model's catalog default.
        assert_eq!(
            super::merge_model_defaults(Some("gpt-5.6-luna".into()), None, &models),
            (Some("gpt-5.6-luna".into()), Some("medium".into()))
        );
        // When config omits both, fall back to the catalog's default model and effort.
        assert_eq!(
            super::merge_model_defaults(None, None, &models),
            (Some("gpt-5.6-luna".into()), Some("medium".into()))
        );
    }
}
