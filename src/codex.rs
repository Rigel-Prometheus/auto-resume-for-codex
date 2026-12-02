use crate::attach::{self, Attachment};
use crate::gate::RateLimits;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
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

fn codex_command() -> Result<Command> {
    let mut c = Command::new(platform::current().codex_executable()?);
    platform::hide_console(&mut c);
    // The queued turn and the read-only calls must use the app's login, not an
    // accidental API-key environment variable.
    c.env_remove("OPENAI_API_KEY");
    c.env_remove("CODEX_API_KEY");
    Ok(c)
}

pub fn codex_version() -> Result<String> {
    let out = codex_command()?
        .arg("--version")
        .output()
        .context("run `codex --version`")?;
    let mut s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        s = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    Ok(s.lines().last().unwrap_or("").to_string())
}

/// Check whether the resolved CLI actually supports `codex queue`.
pub fn supports_queue() -> Result<bool> {
    let mut cmd = codex_command()?;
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
    pub source: Option<String>,
    pub thread_source: Option<String>,
    pub updated_at: Option<i64>,
    pub recency_at: Option<i64>,
    pub cwd: Option<String>,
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
/// Schedules with embedded images use [`queue_rich`] instead.
pub fn queue_message(thread: &str, message: &str) -> std::result::Result<QueueOutput, QueueError> {
    if message.chars().count() > MAX_MESSAGE_CHARS {
        return Err(QueueError::Failed(format!(
            "message is {} characters; the queue argv limit is {}",
            message.chars().count(),
            MAX_MESSAGE_CHARS
        )));
    }
    let mut cmd = codex_command().map_err(|e| QueueError::Failed(format!("{e:#}")))?;
    cmd.args(["queue", "--thread", thread, "--message", message]);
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

/// Delivery for a prompt with images: the app-server's `thread/queue/add`, an
/// **experimental** Codex API (opted in per connection). It queues one ordinary
/// user message (text plus embedded images) exactly as `codex queue` queues text;
/// it never starts a turn. A timeout counts as "maybe queued", as for `codex queue`.
pub fn queue_rich(
    thread: &str,
    prompt: &str,
    attachments: &[Attachment],
) -> std::result::Result<QueueOutput, QueueError> {
    let mut app = AppServer::start_with(true).map_err(|e| QueueError::Failed(format!("{e:#}")))?;
    let params = json!({
        "threadId": thread,
        "clientUserMessageId": uuid::Uuid::new_v4().to_string(),
        "input": rich_input(prompt, attachments),
    });
    let v = app.request_outcome("thread/queue/add", params, QUEUE_TIMEOUT).map_err(|e| match e {
        QueueError::Failed(m) => QueueError::Failed(format!(
            "{m} (images and skills need Codex's experimental thread/queue/add; update the Codex CLI if it is missing)"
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

pub fn uses_rich_queue(attachments: &[Attachment]) -> bool {
    attachments
        .iter()
        .any(|a| matches!(a, Attachment::Skill { .. }) || a.as_image().is_some())
}

/// Match only standalone skill markers in the user prompt.
pub fn skill_ranges<'a>(prompt: &'a str, name: &str) -> impl Iterator<Item = (usize, usize)> + 'a {
    let token = format!("${name}");
    let token_len = token.len();
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '-');
    prompt.match_indices('$').filter_map(move |(start, _)| {
        if !prompt[start..].starts_with(&token) {
            return None;
        }
        let end = start + token_len;
        let before = prompt[..start].chars().next_back();
        let after = prompt[end..].chars().next();
        (!before.is_some_and(|c| part(c) || c == '$') && !after.is_some_and(part))
            .then_some((start, end))
    })
}

pub fn rich_input(prompt: &str, attachments: &[Attachment]) -> Value {
    let (text, offset) = attach::compose_with_offset(prompt, attachments);
    let images = attachments
        .iter()
        .filter_map(Attachment::as_image)
        .collect::<Vec<_>>();
    let mut input = queue_input(&text, &images);
    let mut spans = Vec::new();
    for a in attachments {
        if let Attachment::Skill { name, path } = a {
            spans.extend(
                skill_ranges(prompt, name).map(|(start, end)| (start + offset, end + offset, name)),
            );
            input
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"skill", "name":name, "path":path}));
        }
    }
    spans.sort_by_key(|(start, _, _)| *start);
    input[0]["text_elements"] = Value::Array(spans.into_iter().map(|(start,end,name)| {
        json!({"byteRange":{"start":start,"end":end}, "placeholder":format!("${name}")})
    }).collect());
    input
}

pub fn thread_cwd(thread: &str) -> Result<String> {
    let mut app = AppServer::start()?;
    let value = app.request(
        "thread/read",
        json!({"threadId":thread, "includeTurns":false}),
        QUEUE_TIMEOUT,
    )?;
    value
        .pointer("/thread/cwd")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .context("Codex did not return the working directory")
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Skill {
    pub name: String,
    pub path: String,
    pub description: String,
    pub enabled: bool,
}

pub fn list_skills(cwd: &str) -> Result<Vec<Skill>> {
    AppServer::start_with(true)?.skills(cwd)
}

pub fn verify_skills(cwd: &str, attachments: &[Attachment]) -> Result<()> {
    if !attachments
        .iter()
        .any(|a| matches!(a, Attachment::Skill { .. }))
    {
        return Ok(());
    }
    let available = list_skills(cwd)?;
    for a in attachments {
        if let Attachment::Skill { name, path } = a {
            if !available
                .iter()
                .any(|skill| skill.name == *name && skill.path == *path)
            {
                bail!("A selected skill is unavailable in the target workspace; select it again.");
            }
        }
    }
    Ok(())
}

fn queue_input(text: &str, images: &[(&str, &[u8])]) -> Value {
    let mut input = vec![json!({ "type": "text", "text": text, "text_elements": [] })];
    for (mime, data) in images {
        input.push(json!({ "type": "image", "url": crate::attach::data_url(mime, data) }));
    }
    Value::Array(input)
}

/// Whether this Codex offers `thread/queue/add`, checked with a read-only
/// `thread/queue/list` on the given thread. Used before accepting images.
pub fn ensure_image_queue_supported(thread: &str) -> Result<()> {
    let mut app = AppServer::start_with(true)?;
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
fn run_with_timeout(mut cmd: Command, timeout: Duration) -> std::io::Result<Option<Output>> {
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
    let deadline = Instant::now() + timeout;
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
        std::thread::sleep(Duration::from_millis(100));
    }
}

type AppServerWrite = (Vec<u8>, mpsc::SyncSender<std::io::Result<()>>);

/// A connection to Codex via its public app-server stdio protocol.
pub struct AppServer {
    child: Child,
    writer: Option<mpsc::Sender<AppServerWrite>>,
    rx: Receiver<Value>,
    next_id: u64,
    finished_turn: Option<FinishedTurn>,
}

impl AppServer {
    pub fn start() -> Result<Self> {
        Self::start_with(false)
    }

    /// `experimental`: opt in to Codex's experimental app-server methods
    /// (`capabilities.experimentalApi`), needed only for `thread/queue/add`.
    fn start_with(experimental: bool) -> Result<Self> {
        Self::start_in(experimental, None)
    }

    fn start_in(experimental: bool, cwd: Option<&str>) -> Result<Self> {
        Self::connect(experimental, cwd, false)
    }

    fn connect(experimental: bool, cwd: Option<&str>, proxy: bool) -> Result<Self> {
        let mut command = codex_command()?;
        command.arg("app-server");
        if proxy {
            command.arg("proxy");
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let mut child = command.spawn().context("spawn `codex app-server`")?;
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
        std::thread::spawn(move || {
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
        });
        let mut s = Self {
            child,
            writer: Some(writer),
            rx,
            next_id: 1,
            finished_turn: None,
        };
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
        let startup_timeout = Duration::from_secs(if proxy { 3 } else { 30 });
        s.request("initialize", init, startup_timeout)
            .context("initialize app-server")?;
        s.send(
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            startup_timeout,
        )?;
        Ok(s)
    }

    fn send(&self, value: Value, timeout: Duration) -> Result<()> {
        let mut line = serde_json::to_vec(&value)?;
        line.push(b'\n');
        let (sent, result) = mpsc::sync_channel(1);
        self.writer
            .as_ref()
            .context("app-server input closed")?
            .send((line, sent))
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
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return Err(QueueError::TimedOut(format!("app-server request timed out ({method})")));
            }
            let v = match self.rx.recv_timeout(remain) {
                Ok(v) => v,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(QueueError::TimedOut(format!("app-server request timed out ({method})")))
                }
                Err(e) => {
                    return Err(QueueError::TimedOut(format!(
                        "app-server disconnected after {method}: {e}"
                    )))
                }
            };
            if is_response(&v, id) {
                if let Some(err) = v.get("error") {
                    return Err(QueueError::Failed(format!(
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
            let event = &value["params"];
            if let (Some(thread), Some(turn), Some(status)) = (
                event["threadId"].as_str(),
                event["turn"]["id"].as_str(),
                event["turn"]["status"].as_str(),
            ) {
                self.finished_turn = Some(FinishedTurn {
                    thread_id: thread.to_owned(),
                    turn_id: turn.to_owned(),
                    status: status.to_owned(),
                });
            }
        } else if value.get("method").is_some() && value.get("id").is_some() {
            let _ = self.send(json!({
                "jsonrpc":"2.0", "id":value["id"],
                "error":{"code":-32601,"message":"This unattended client cannot answer interactive requests"}
            }), Duration::from_secs(1));
        }
    }

    fn wait_for_turn(
        &mut self,
        thread: &str,
        turn: &str,
        deadline: Instant,
    ) -> Option<FinishedTurn> {
        loop {
            if let Some(event) = self.finished_turn.take() {
                if event.thread_id == thread && event.turn_id == turn {
                    return Some(event);
                }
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
            let Some(cursor) = v["nextCursor"].as_str() else {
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

    pub fn skills(&mut self, cwd: &str) -> Result<Vec<Skill>> {
        let v = self.request(
            "skills/list",
            json!({"cwds":[cwd], "forceReload":true}),
            QUEUE_TIMEOUT,
        )?;
        let entries = v
            .get("data")
            .and_then(Value::as_array)
            .context("Invalid skills list")?;
        let mut skills = Vec::new();
        for entry in entries {
            let list = entry
                .get("skills")
                .cloned()
                .context("Invalid catalog entry")?;
            skills.extend(
                serde_json::from_value::<Vec<Skill>>(list)?
                    .into_iter()
                    .filter(|s| s.enabled),
            );
        }
        Ok(skills)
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
        let v = self.request("thread/list", params, Duration::from_secs(30))?;
        let arr = v
            .get("data")
            .or_else(|| v.get("items"))
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("thread/list returned no data array"))?;
        let mut out = Vec::with_capacity(arr.len());
        for t in arr {
            let id = t
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            out.push(ThreadSummary {
                id,
                name: t.get("name").and_then(Value::as_str).map(str::to_owned),
                source: value_to_str(t.get("source")),
                thread_source: value_to_str(t.get("threadSource")),
                updated_at: t.get("updatedAt").and_then(Value::as_i64),
                recency_at: t.get("recencyAt").and_then(Value::as_i64),
                cwd: t.get("cwd").and_then(Value::as_str).map(str::to_owned),
            });
        }
        Ok(out)
    }
}

fn is_response(value: &Value, id: u64) -> bool {
    value.get("method").is_none()
        && value.get("id").and_then(Value::as_u64) == Some(id)
        && (value.get("result").is_some() || value.get("error").is_some())
}

struct FinishedTurn {
    thread_id: String,
    turn_id: String,
    status: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub roots: Vec<ProjectRoot>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ProjectRoot {
    pub path: String,
}

pub fn list_projects() -> Result<Vec<Project>> {
    AppServer::start_with(true)?.list_pages("project/list", json!({}))
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct McpServer {
    pub name: String,
    #[serde(rename(deserialize = "runtimeStatus"))]
    pub runtime_status: Option<String>,
    #[serde(rename(deserialize = "authStatus"))]
    pub auth_status: String,
    #[serde(deserialize_with = "mcp_tool_names")]
    pub tools: Vec<String>,
    pub resources: Vec<McpResource>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct McpResource {
    pub name: String,
    pub uri: String,
}

fn mcp_tool_names<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
    use serde::Deserialize;
    let tools = std::collections::BTreeMap::<String, serde::de::IgnoredAny>::deserialize(de)?;
    Ok(tools.into_keys().collect())
}

pub fn list_mcp(thread: Option<&str>, cwd: Option<&str>) -> Result<Vec<McpServer>> {
    let resolved;
    let cwd = match (cwd, thread) {
        (None, Some(thread)) => {
            resolved = thread_cwd(thread)?;
            Some(resolved.as_str())
        }
        _ => cwd,
    };
    let mut app = AppServer::start_in(true, cwd)?;
    let result = app.list_pages(
        "mcpServerStatus/list",
        json!({"detail":"full","threadId":thread}),
    );
    if result.is_err() && thread.is_some() {
        // An offline app-server may not have the thread loaded. The global inventory still
        // describes the configured servers, with no claim about session connection state.
        let mut inventory: Vec<McpServer> =
            app.list_pages("mcpServerStatus/list", json!({"detail":"full"}))?;
        for server in &mut inventory {
            server.runtime_status = None;
        }
        return Ok(inventory);
    }
    result
}

pub fn verify_mcp(
    thread: Option<&str>,
    cwd: Option<&str>,
    attachments: &[Attachment],
) -> Result<()> {
    let mut refs = attachments
        .iter()
        .filter_map(|a| match a {
            Attachment::Mcp(reference) => Some(reference),
            _ => None,
        })
        .peekable();
    if refs.peek().is_none() {
        return Ok(());
    }
    let catalog = list_mcp(thread, cwd).context("Could not confirm the MCP inventory")?;
    for reference in refs {
        let available = catalog.iter().any(|server| {
            server.name == reference.server
                && server.runtime_status.as_deref() != Some("disabled")
                && reference
                    .tool
                    .as_ref()
                    .is_none_or(|tool| server.tools.contains(tool))
                && reference
                    .resource
                    .as_ref()
                    .is_none_or(|uri| server.resources.iter().any(|r| r.uri == *uri))
        });
        if !available {
            bail!("A selected MCP reference is unavailable. Select it again in the editor.");
        }
    }
    Ok(())
}

pub fn check_new_session_directives(target: &crate::model::NewSession) -> Result<()> {
    if target.mode == crate::model::SessionMode::Default {
        return Ok(());
    }
    new_session_connection(&target.cwd, |app| checked_mode(app, target.mode)).map(|_| ())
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

pub fn validate_workspace(cwd: &str) -> Result<()> {
    let path = Path::new(cwd);
    if (cfg!(windows) && cwd.starts_with(r"\\?\")) || !path.is_absolute() || !path.is_dir() {
        bail!("Choose an existing absolute working directory.");
    }
    Ok(())
}

const NEW_TURN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const GOAL_MAX_CHARS: usize = 4000;

fn goal_objective(prompt: &str) -> String {
    prompt.trim().chars().take(GOAL_MAX_CHARS).collect()
}

fn new_session_connection<T>(
    cwd: &str,
    mut preflight: impl FnMut(&mut AppServer) -> Result<T>,
) -> Result<(AppServer, &'static str, T)> {
    // Everything here is read-only. After thread/start the caller never changes connections.
    if let Ok(mut app) = AppServer::connect(true, Some(cwd), true) {
        match preflight(&mut app) {
            Ok(settings) => return Ok((app, "proxy", settings)),
            Err(error)
                if matches!(error.downcast_ref::<QueueError>(), Some(QueueError::TimedOut(_))) => {}
            Err(error) => return Err(error),
        }
    }
    let mut app = AppServer::start_in(true, Some(cwd))?;
    let settings = preflight(&mut app)?;
    Ok((app, "standalone", settings))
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
    use crate::model::ScheduleState as State;
    let fail = |detail| (State::Failed, Some(detail));
    let unknown = |detail| (State::Unknown, Some(detail));
    let cwd = normalized_workspace(&target.cwd);
    if validate_workspace(&cwd).is_err() {
        return fail("The selected workspace no longer exists.");
    }
    if verify_skills(&cwd, attachments).is_err() {
        return fail("The selected skills are unavailable in the target workspace.");
    }
    if verify_mcp(None, Some(&cwd), attachments).is_err() {
        return fail("The selected MCP references could not be confirmed.");
    }
    let connection = new_session_connection(&cwd, |app| {
        let account_ok = app.account_type()? == "chatgpt";
        let plan = if account_ok { checked_mode(app, target.mode)? } else { None };
        Ok((account_ok, plan))
    });
    let Ok((mut app, transport, (account_ok, plan))) = connection else {
        return fail("Could not confirm the Codex login or selected session mode.");
    };
    if !account_ok {
        return (State::Refused, Some("A Codex subscription login is required."));
    }
    let mut params = json!({
        "cwd":cwd, "ephemeral":false, "approvalPolicy":"never",
        "sandbox":target.sandbox.as_str(), "modelProvider":"openai",
    });
    if let Some(project) = &target.project_id {
        params["projectId"] = json!(project);
    }
    if check_ownership().is_err() {
        return unknown(
            "The scheduled run could no longer be confirmed before starting a session.",
        );
    }
    let thread = match app.request_outcome("thread/start", params, QUEUE_TIMEOUT) {
        Ok(thread) => thread,
        Err(QueueError::TimedOut(_)) => {
            return unknown("Could not confirm new session creation. Check Codex.")
        }
        Err(_) => return fail("Codex rejected new session creation."),
    };
    let Some(thread_id) = thread.pointer("/thread/id").and_then(Value::as_str) else {
        return unknown("Codex did not return the new session identifier.");
    };
    if record_thread(thread_id, transport).is_err() {
        return unknown("Could not record the new session locally.");
    }
    if thread["modelProvider"] != "openai" {
        return (
            State::Refused,
            Some("Codex did not confirm the first-party model provider."),
        );
    }

    let mut title_to_retry = None;
    if let Some(name) = title {
        if app
            .request(
                "thread/name/set",
                json!({"threadId":thread_id, "name":name}),
                Duration::from_secs(10),
            )
            .is_err()
        {
            title_to_retry = Some(name);
        }
    }

    let mut turn_params = json!({
        "threadId":thread_id, "input":rich_input(prompt, attachments),
        "clientUserMessageId":uuid::Uuid::new_v4().to_string(),
    });
    if let Some(preset) = plan {
        let Some(model) = preset["model"]
            .as_str()
            .or_else(|| thread["model"].as_str())
        else {
            return fail("Codex did not return a model for Plan mode.");
        };
        let effort = preset
            .get("reasoning_effort")
            .filter(|value| !value.is_null())
            .unwrap_or(&thread["reasoningEffort"]);
        turn_params["collaborationMode"] = json!({
            "mode":"plan", "settings":{
                "model":model, "reasoning_effort":effort, "developer_instructions":null
            }
        });
    }
    if target.mode == crate::model::SessionMode::Goal {
        match app.request_outcome(
            "thread/goal/set",
            json!({
                "threadId":thread_id, "origin":"user", "objective":goal_objective(prompt),
                "tokenBudget":null,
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
        return unknown("The scheduled run could no longer be confirmed before the first turn.");
    }
    let deadline = Instant::now() + NEW_TURN_TIMEOUT;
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
        return unknown("First-turn completion could not be confirmed. Check Codex.");
    };
    if matches!(done.status.as_str(), "failed" | "interrupted") {
        return fail("The scheduled first turn failed or was interrupted.");
    }
    if done.status != "completed" {
        return unknown("Codex reported an unfamiliar first-turn status.");
    }
    if let Some(name) = title_to_retry {
        if app
            .request(
                "thread/name/set",
                json!({"threadId":thread_id, "name":name}),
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

fn value_to_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Object(_)) => v.and_then(|x| serde_json::to_string(x).ok()),
        _ => None,
    }
}

impl Drop for AppServer {
    fn drop(&mut self) {
        // Dropping the only sender closes the writer's stdin once queued writes
        // drain. A proxy disposes only its own connection, never the daemon.
        self.writer.take();
        let deadline = Instant::now() + Duration::from_secs(3);
        while let Ok(None) = self.child.try_wait() {
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_queue_item_id_when_present() {
        assert_eq!(
            parse_item_id("Queued message 00000000-0000-4000-8000-000000000001 for thread x").as_deref(),
            Some("00000000-0000-4000-8000-000000000001")
        );
        assert_eq!(parse_item_id("ok"), None);
    }

    #[test]
    fn goal_objective_trims_and_keeps_whole_unicode_characters() {
        let text = format!("  {} tail  ", "\u{4f60}".repeat(4000));
        assert_eq!(goal_objective(&text), "\u{4f60}".repeat(4000));
        assert_eq!(goal_objective("  short goal  "), "short goal");
    }

    #[cfg(windows)]
    #[test]
    fn windows_workspace_only_removes_verbatim_drive_and_unc_prefixes() {
        assert_eq!(normalized_workspace(r"\\?\C:\Project"), r"C:\Project");
        assert_eq!(
            normalized_workspace(r"\\?\UNC\server\share\Project"),
            r"\\server\share\Project"
        );
        assert_eq!(normalized_workspace(r"c:\Project\"), r"c:\Project\");
    }

    #[test]
    fn an_inbound_request_is_not_a_response_even_with_the_same_id() {
        assert!(!is_response(
            &json!({"id":7,"method":"item/tool/requestUserInput","params":{}}),
            7
        ));
        assert!(is_response(&json!({"id":7,"result":null}), 7));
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
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 5",
        ]);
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
mod skill_input_tests {
    use super::*;
    use crate::attach::Attachment;

    #[test]
    fn skill_offsets_follow_the_final_utf8_message() {
        let prompt = "\u{4f60} $demo and $demolition";
        let attachments = [
            Attachment::File {
                name: "notes".into(),
                path: "/work/$demo".into(),
            },
            Attachment::Skill {
                name: "demo".into(),
                path: "/skills/demo/SKILL.md".into(),
            },
            Attachment::Mcp(attach::McpReference {
                server: "test".into(),
                tool: Some("lookup".into()),
                resource: None,
            }),
        ];
        let input = rich_input(prompt, &attachments);
        let text = input[0]["text"].as_str().unwrap();
        let spans = input[0]["text_elements"].as_array().unwrap();
        assert_eq!(spans.len(), 1);
        let start = spans[0]["byteRange"]["start"].as_u64().unwrap() as usize;
        let end = spans[0]["byteRange"]["end"].as_u64().unwrap() as usize;
        assert_eq!(start, text.find(prompt).unwrap() + 4);
        assert_eq!(&text[start..end], "$demo");
        assert_eq!(input[1]["type"], "skill");
        assert!(text.contains("MCP references selected by the user"));
        assert!(text.ends_with(r#"Server "test", tool "lookup""#));
    }
}
