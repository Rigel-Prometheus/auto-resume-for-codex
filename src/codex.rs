use crate::gate::RateLimits;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// Conservative argv limit; Windows command lines are ~32K characters.
pub const MAX_MESSAGE_CHARS: usize = 20_000;

/// How long `codex queue` may take before the insertion is treated as unknown.
pub const QUEUE_TIMEOUT: Duration = Duration::from_secs(60);

/// Resolve the Codex CLI: `AUTO_RESUME_CODEX` if set, otherwise `codex` on `PATH`.
///
/// Script shims (`codex.cmd`, `codex.bat`, `codex.ps1`, as created by npm on
/// Windows) are refused: they route arguments through a shell, which cannot pass
/// a multi-line message safely. A real `codex.exe` (or `codex` on macOS) is needed.
pub fn resolve_codex() -> Result<PathBuf> {
    if let Some(v) = std::env::var_os("AUTO_RESUME_CODEX") {
        let p = PathBuf::from(v);
        if is_script_shim(&p) {
            bail!(
                "AUTO_RESUME_CODEX points to a script shim ({}). Point it to a real codex executable \
                 (codex.exe on Windows); shims cannot pass a multi-line message safely",
                p.display()
            );
        }
        return Ok(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_in_path(&path, cfg!(windows))
}

fn is_script_shim(p: &Path) -> bool {
    p.extension()
        .and_then(OsStr::to_str)
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "cmd" | "bat" | "ps1"))
        .unwrap_or(false)
}

fn find_in_path(path: &OsStr, windows: bool) -> Result<PathBuf> {
    let exe = if windows { "codex.exe" } else { "codex" };
    let mut shim: Option<PathBuf> = None;
    for dir in std::env::split_paths(path) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Ok(candidate);
        }
        if windows && shim.is_none() {
            shim = ["codex.cmd", "codex.bat", "codex.ps1"]
                .iter()
                .map(|n| dir.join(n))
                .find(|c| c.is_file());
        }
    }
    match shim {
        Some(s) => bail!(
            "found only a script shim at {} (e.g. from npm), which cannot pass a multi-line message \
             safely. Set AUTO_RESUME_CODEX to the full path of a real codex.exe",
            s.display()
        ),
        None => bail!("`{exe}` not found on PATH; install the Codex CLI or set AUTO_RESUME_CODEX"),
    }
}

fn codex_command() -> Result<Command> {
    let mut c = Command::new(resolve_codex()?);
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

/// Process presence, not window presence.
pub fn app_running() -> bool {
    if cfg!(target_os = "macos") {
        Command::new("pgrep")
            .args(["-x", "ChatGPT"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else if cfg!(target_os = "windows") {
        windows_app_process_names().iter().any(|name| {
            Command::new("tasklist")
                .args(["/FI", &format!("IMAGENAME eq {name}"), "/NH"])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .to_ascii_lowercase()
                        .contains(&name.to_ascii_lowercase())
                })
                .unwrap_or(false)
        })
    } else {
        false
    }
}

/// Process image names that identify the Codex desktop app on Windows.
/// [VERIFY] `ChatGPT.exe` is unconfirmed on Windows; the tester reports the real
/// name. `AUTO_RESUME_APP_PROCESS` (comma-separated) overrides the default.
/// `codex.exe` must never be listed: that is the CLI, including our own children.
pub fn windows_app_process_names() -> Vec<String> {
    match std::env::var("AUTO_RESUME_APP_PROCESS") {
        Ok(v) if !v.trim().is_empty() => v
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => vec!["ChatGPT.exe".to_string()],
    }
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
    pub preview: Option<String>,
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

/// The only delivery path: the documented `codex queue` command.
/// No `--resume`, `--remote`, or `-c`; the prompt is ordinary user input.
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

/// Read-only app-server client. Used only for `account/read` and
/// `account/rateLimits/read`; it never resumes or starts a turn.
pub struct AppServer {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    next_id: u64,
}

impl AppServer {
    pub fn start() -> Result<Self> {
        let mut child = codex_command()?
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("spawn `codex app-server`")?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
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
            stdin,
            rx,
            next_id: 1,
        };
        let init = json!({
            "clientInfo": {
                "name": "auto-resume",
                "title": "auto-resume",
                "version": env!("CARGO_PKG_VERSION")
            }
        });
        s.request("initialize", init, Duration::from_secs(30))
            .context("initialize app-server")?;
        s.send(json!({"method":"initialized","params":{}}))?;
        Ok(s)
    }

    fn send(&mut self, v: Value) -> Result<()> {
        let line = serde_json::to_string(&v)?;
        self.stdin.write_all(line.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        let deadline = Instant::now() + timeout;
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                bail!("app-server request timed out ({method})");
            }
            let v = self
                .rx
                .recv_timeout(remain)
                .map_err(|e| anyhow!("app-server read failed: {e}"))?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = v.get("error") {
                    bail!(
                        "app-server error: {}",
                        err.get("message").and_then(Value::as_str).unwrap_or("unknown")
                    );
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            // Read-only client: no server requests are expected; ignore events.
        }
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
                preview: t.get("preview").and_then(Value::as_str).map(str::to_owned),
            });
        }
        Ok(out)
    }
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
        let _ = self.child.kill();
        let _ = self.child.wait();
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
    fn refuses_script_shims() {
        assert!(is_script_shim(Path::new(r"C:\npm\codex.cmd")));
        assert!(is_script_shim(Path::new("codex.BAT")));
        assert!(is_script_shim(Path::new("codex.ps1")));
        assert!(!is_script_shim(Path::new("codex.exe")));
        assert!(!is_script_shim(Path::new("/opt/homebrew/bin/codex")));
    }

    #[test]
    fn windows_lookup_finds_exe_and_rejects_shim_only() {
        let shim_dir = tempfile::tempdir().unwrap();
        std::fs::write(shim_dir.path().join("codex.cmd"), "").unwrap();
        let path = std::env::join_paths([shim_dir.path()]).unwrap();
        let err = find_in_path(&path, true).unwrap_err().to_string();
        assert!(err.contains("script shim"), "{err}");

        let exe_dir = tempfile::tempdir().unwrap();
        std::fs::write(exe_dir.path().join("codex.exe"), "").unwrap();
        let path = std::env::join_paths([shim_dir.path(), exe_dir.path()]).unwrap();
        assert_eq!(find_in_path(&path, true).unwrap(), exe_dir.path().join("codex.exe"));
    }

    #[test]
    fn unix_lookup_finds_codex() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("codex"), "").unwrap();
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(find_in_path(&path, false).unwrap(), dir.path().join("codex"));
        let empty = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([empty.path()]).unwrap();
        assert!(find_in_path(&path, false).is_err());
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
