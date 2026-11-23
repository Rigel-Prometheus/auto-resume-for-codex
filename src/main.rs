use anyhow::{bail, Context, Result};
use auto_resume::{codex, paths, scheduler, store};
use chrono::{DateTime, Duration, Local, NaiveDateTime, TimeZone, Utc};
use clap::{Parser, Subcommand};
use auto_resume::model::{FireKind, Schedule, ScheduleState};
use store::Store;
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "auto-resume",
    version,
    about = "Reset-aware prompt scheduler that works with the Codex CLI (queue-only)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Queue a prompt at a reset or absolute time.
    Schedule {
        /// Codex thread UUID (not a name; names can collide).
        #[arg(long)]
        thread: String,
        /// Prompt to queue (ordinary user input).
        #[arg(long)]
        message: String,
        /// Local time "YYYY-MM-DD HH:MM" or RFC3339.
        #[arg(long)]
        at: Option<String>,
        /// Queue this many minutes from now.
        #[arg(long)]
        in_min: Option<i64>,
        /// Queue after the next usage reset (default).
        #[arg(long)]
        after_reset: bool,
        /// Hold a keep-awake assertion while `run` is waiting, so an idle
        /// machine does not sleep before the fire time, and for a few minutes
        /// after queueing so Codex can pick the item up (no admin; cannot wake a
        /// machine that is already asleep). macOS: caffeinate. Windows: a Power
        /// Request (PowerRequestSystemRequired).
        #[arg(long)]
        keep_awake: bool,
    },
    /// List schedules.
    List,
    /// Show recent insertion records.
    Log {
        /// How many of the most recent records to show.
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// Cancel a schedule that hasn't been queued yet.
    Cancel {
        /// Schedule ID, or a unique prefix of it (as shown by `list`).
        id: String,
    },
    /// Run the scheduler (once or in a loop).
    Run {
        /// Process due schedules once and exit. Doesn't hold the keep-awake assertion.
        #[arg(long)]
        once: bool,
        /// Seconds between checks when running as a loop.
        #[arg(long, default_value_t = 30)]
        interval_secs: u64,
        /// Show what would be queued without calling `codex queue` or changing schedules.
        #[arg(long)]
        dry_run: bool,
    },
    /// Global settings.
    Config {
        #[command(subcommand)]
        action: Option<ConfigCmd>,
    },
    /// Read-only environment check: CLI, auth mode, app state, limits.
    Doctor,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// List all settings.
    List,
    /// Get one setting.
    Get { key: String },
    /// Set one setting.
    Set { key: String, value: String },
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Schedule {
            thread,
            message,
            at,
            in_min,
            after_reset,
            keep_awake,
        } => schedule(thread, message, at, in_min, after_reset, keep_awake),
        Cmd::List => list(),
        Cmd::Log { limit } => show_log(limit),
        Cmd::Cancel { id } => cancel(&id),
        Cmd::Run {
            once,
            interval_secs,
            dry_run,
        } => {
            if once {
                let n = scheduler::tick_once(dry_run)?;
                println!("processed {n} schedule(s)");
                Ok(())
            } else {
                scheduler::run_loop(interval_secs, dry_run)
            }
        }
        Cmd::Config { action } => config(action),
        Cmd::Doctor => doctor(),
    }
}

fn schedule(
    thread: String,
    message: String,
    at: Option<String>,
    in_min: Option<i64>,
    after_reset: bool,
    keep_awake: bool,
) -> Result<()> {
    Uuid::parse_str(&thread).map_err(|_| {
        anyhow::anyhow!("--thread must be a Codex thread UUID; names can collide and are not accepted")
    })?;
    if message.trim().is_empty() {
        bail!("--message must not be empty");
    }
    if message.chars().count() > codex::MAX_MESSAGE_CHARS {
        bail!(
            "message is {} characters; the queue argv limit is {}",
            message.chars().count(),
            codex::MAX_MESSAGE_CHARS
        );
    }
    if at.is_some() && in_min.is_some() {
        bail!("use either --at or --in-min, not both");
    }
    if after_reset && (at.is_some() || in_min.is_some()) {
        bail!("use --after-reset alone, without --at or --in-min");
    }

    let (fire_kind, fire_at) = if let Some(s) = at {
        (FireKind::Absolute, Some(parse_when(&s)?))
    } else if let Some(m) = in_min {
        (FireKind::Absolute, Some(Utc::now() + Duration::minutes(m)))
    } else {
        (FireKind::AfterReset, None)
    };

    let now = Utc::now();
    let s = Schedule {
        id: Uuid::new_v4().to_string(),
        thread_id: thread,
        message,
        fire_kind,
        fire_at,
        stagger_at: None,
        state: ScheduleState::Pending,
        attempts: 0,
        last_error: None,
        queue_item_id: None,
        wake_at: None,
        wake_registered: false,
        keep_awake,
        created_at: now,
        updated_at: now,
    };
    Store::open()?.add(&s)?;

    println!("scheduled {} for thread {}", s.id, s.thread_id);
    match fire_at {
        Some(t) => println!("  queue at: {}", t.with_timezone(&Local)),
        None => println!("  queue at: next usage reset + 2 min (resolved by `run`)"),
    }
    println!("  delivery: codex queue (Codex controls approvals/questions)");
    println!(
        "  keep Codex open; write a prompt that needs no questions or permissions."
    );
    if keep_awake {
        println!(
            "  keep awake: yes (while `run` waits, plus 5 min after queueing; cannot wake a sleeping machine)"
        );
    }
    Ok(())
}

fn parse_when(s: &str) -> Result<DateTime<Utc>> {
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
    bail!("cannot parse time `{s}` (use RFC3339 or `YYYY-MM-DD HH:MM`)")
}

fn list() -> Result<()> {
    let store = Store::open()?;
    let schedules = store.list()?;
    if schedules.is_empty() {
        println!("no schedules");
        return Ok(());
    }
    println!(
        "{:<10} {:<13} {:<17} {:<17} {:<11} {:<4} {}",
        "ID", "STATE", "FIRE AT", "STAGGER", "KIND", "WAKE", "THREAD"
    );
    for s in schedules {
        let fire = s
            .fire_at
            .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "after reset".to_string());
        let stagger = s
            .stagger_at
            .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:<10} {:<13} {:<17} {:<17} {:<11} {:<4} {}",
            short(&s.id),
            s.state.as_str(),
            fire,
            stagger,
            s.fire_kind.as_str(),
            if s.keep_awake { "yes" } else { "no" },
            s.thread_id
        );
        if let Some(e) = s.last_error {
            println!("           last error: {e}");
        }
    }
    Ok(())
}

fn show_log(limit: i64) -> Result<()> {
    let runs = Store::open()?.runs(limit)?;
    if runs.is_empty() {
        println!("no runs");
        return Ok(());
    }
    for r in runs {
        println!(
            "{}  {}  {}  queue={}",
            r.started_at.with_timezone(&Local).format("%Y-%m-%d %H:%M"),
            short(&r.schedule_id),
            r.outcome,
            r.queue_item_id.as_deref().map(short).unwrap_or_else(|| "-".into())
        );
        if let Some(d) = r.detail {
            println!("    {d}");
        }
    }
    Ok(())
}

fn cancel(id: &str) -> Result<()> {
    let store = Store::open()?;
    let matches: Vec<_> = store
        .list()?
        .into_iter()
        .filter(|s| s.id == id || s.id.starts_with(id))
        .collect();
    match matches.len() {
        0 => bail!("no schedule matches `{id}`"),
        1 => {
            let s = &matches[0];
            if store.cancel(&s.id)? {
                println!("canceled {}", s.id);
                Ok(())
            } else {
                bail!("schedule {} is {}, not cancellable", s.id, s.state.as_str())
            }
        }
        _ => bail!("`{id}` is ambiguous; use more characters"),
    }
}

fn config(action: Option<ConfigCmd>) -> Result<()> {
    let store = Store::open()?;
    let supported = "stagger-minutes (0-60; default 2; 0 disables)";
    match action.unwrap_or(ConfigCmd::List) {
        ConfigCmd::List => {
            println!("stagger-minutes = {}", store.stagger_minutes()?);
            println!("supported keys: {supported}");
            Ok(())
        }
        ConfigCmd::Get { key } => {
            let k = normalize_key(&key);
            if k != "stagger_minutes" {
                bail!("unknown setting `{key}`; supported: {supported}");
            }
            println!("{}", store.stagger_minutes()?);
            Ok(())
        }
        ConfigCmd::Set { key, value } => {
            let k = normalize_key(&key);
            if k != "stagger_minutes" {
                bail!("unknown setting `{key}`; supported: {supported}");
            }
            let n: i64 = value
                .parse()
                .map_err(|_| anyhow::anyhow!("stagger-minutes must be an integer 0-60"))?;
            if !(0..=60).contains(&n) {
                bail!("stagger-minutes must be 0-60 (0 disables)");
            }
            store.set_stagger_minutes(n)?;
            println!("stagger-minutes = {n}");
            if n == 0 {
                eprintln!(
                    "warning: staggering is off. Schedules due together will be inserted back to back; \
                     parallel turns can use up the window at once, and prompts queued after it runs out \
                     may fail. After-reset schedules still re-check the limits before each insertion."
                );
            }
            Ok(())
        }
    }
}

fn normalize_key(key: &str) -> String {
    key.trim().replace('-', "_").to_ascii_lowercase()
}

fn doctor() -> Result<()> {
    println!("auto-resume {}", env!("CARGO_PKG_VERSION"));
    println!("data dir: {}", paths::data_dir()?.display());
    match codex::resolve_codex() {
        Ok(p) => println!("codex: {}", p.display()),
        Err(e) => println!("codex: ERROR {e:#}"),
    }
    match codex::codex_version() {
        Ok(v) => println!("codex version: {v}"),
        Err(e) => println!("codex version: ERROR {e}"),
    }
    match codex::supports_queue() {
        Ok(true) => println!("codex queue: supported"),
        Ok(false) => println!(
            "codex queue: NOT SUPPORTED (update the Codex CLI, or set AUTO_RESUME_CODEX to a codex executable that supports `codex queue`)"
        ),
        Err(e) => println!("codex queue: ERROR {e}"),
    }
    println!("app running: {}", codex::app_running());

    let mut app = codex::AppServer::start().context("start app-server (read-only)")?;
    let account = app.account_type()?;
    println!("account type: {account}");
    if account != "chatgpt" {
        println!("WARNING: not a ChatGPT subscription login; the scheduler will refuse to queue.");
    }
    match app.limits() {
        Ok(l) => {
            println!(
                "limits: primary {:.0}% (reset {}), secondary {:.0}% (reset {}), can_fire={}",
                l.primary.used_percent,
                DateTime::<Utc>::from_timestamp(l.primary.resets_at, 0)
                    .map(|t| t.with_timezone(&Local).to_string())
                    .unwrap_or_default(),
                l.secondary.used_percent,
                DateTime::<Utc>::from_timestamp(l.secondary.resets_at, 0)
                    .map(|t| t.with_timezone(&Local).to_string())
                    .unwrap_or_default(),
                l.can_fire()
            );
        }
        Err(e) => println!("limits: ERROR {e}"),
    }
    Ok(())
}

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc3339() {
        let t = parse_when("2026-11-22T09:30:00-07:00").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-11-22T16:30:00+00:00");
    }

    #[test]
    fn parses_local_minute() {
        let t = parse_when("2026-11-22 09:30").unwrap();
        assert_eq!(
            t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string(),
            "2026-11-22 09:30"
        );
    }

    #[test]
    fn rejects_bad_time() {
        assert!(parse_when("tomorrow please").is_err());
    }
}
