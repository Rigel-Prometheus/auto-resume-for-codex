use anyhow::{bail, Context, Result};
use auto_resume::model::{FireKind, Goal, NewSession, SessionMode, SessionSandbox};
use auto_resume::{attach, codex, header, paths, platform, scheduler, service, store};
use chrono::{DateTime, Duration, Local, NaiveDateTime, TimeZone, Utc};
use clap::{Parser, Subcommand};
use store::Store;

#[derive(Parser)]
#[command(
    name = "auto-resume",
    version,
    about = "Reset-aware scheduler for existing and new Codex sessions"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Schedule a prompt at a reset or absolute time.
    Schedule(ScheduleArgs),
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
    /// Remove "Open at login" (and, with --all, your schedules and settings).
    /// The program files stay: delete them afterwards (on Windows, an installed
    /// copy's uninstaller in Settings > Apps does all of it).
    Uninstall {
        /// Also delete the data folder: schedules, settings and logs. Quit the
        /// desktop app first.
        #[arg(long)]
        all: bool,
    },
    /// Show which Codex chat is open and how it was found (read-only). Use after a
    /// Codex update to check detection, or to test a detection profile.
    Detect {
        /// Try this detection profile instead of the installed one.
        #[arg(long)]
        profile: Option<std::path::PathBuf>,
        /// List the header candidates by role and position (their text is not shown).
        #[arg(long)]
        explain: bool,
        /// Print the built-in detection profile, to start a custom one.
        #[arg(long)]
        print_default_profile: bool,
    },
}

#[derive(clap::Args)]
struct ScheduleArgs {
    /// Codex thread UUID.
    #[arg(
        long,
        required_unless_present = "new_session",
        conflicts_with = "new_session"
    )]
    thread: Option<String>,
    /// Create a persistent session and run its first turn at the scheduled time.
    #[arg(long, requires = "cd")]
    new_session: bool,
    /// Working directory for the new session.
    #[arg(long, requires = "new_session")]
    cd: Option<std::path::PathBuf>,
    #[arg(long, requires = "new_session")]
    project_id: Option<String>,
    /// Optional title, with {date} expanded at trigger time.
    #[arg(long, requires = "new_session")]
    title: Option<String>,
    /// Permissions for the unattended first turn (default: workspace-write).
    #[arg(long, value_parser = ["workspace-write","read-only"], requires = "new_session")]
    sandbox: Option<String>,
    #[arg(long, value_parser = ["once","every-reset"], requires = "new_session")]
    repeat: Option<String>,
    /// Collaboration mode for the scheduled first turn.
    #[arg(long, value_parser = ["plan","default"], requires = "new_session")]
    mode: Option<String>,
    /// Persist a user goal in the new session and run the first turn.
    #[arg(long, requires = "new_session")]
    goal: Option<String>,
    /// Positive token budget for the persisted goal.
    #[arg(long, requires = "goal", value_parser = clap::value_parser!(i64).range(1..))]
    goal_token_budget: Option<i64>,
    /// Attach an enabled Codex skill by name (repeatable).
    #[arg(long = "skill", value_name = "NAME")]
    skills: Vec<String>,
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
    /// Attach a file (repeatable). Codex reads it from disk when the prompt
    /// runs, as with a file attached in the Codex app.
    #[arg(long = "file", value_name = "PATH")]
    files: Vec<std::path::PathBuf>,
    /// Attach an image: PNG, JPEG, GIF or WebP (repeatable). Embedded in the
    /// message; needs Codex's experimental queue API. Images over 5 MB are
    /// attached as files instead.
    #[arg(long = "image", value_name = "PATH")]
    images: Vec<std::path::PathBuf>,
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
        Cmd::Schedule(args) => schedule(args),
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
        Cmd::Uninstall { all } => uninstall(all),
        Cmd::Detect {
            profile,
            explain,
            print_default_profile,
        } => detect(profile, explain, print_default_profile),
    }
}

fn schedule(args: ScheduleArgs) -> Result<()> {
    let ScheduleArgs {
        thread,
        new_session,
        cd,
        project_id,
        title,
        sandbox,
        repeat,
        mode,
        goal,
        goal_token_budget,
        skills,
        mut message,
        at,
        in_min,
        after_reset,
        keep_awake,
        files,
        images,
    } = args;
    let thread = thread.unwrap_or_default();
    let target = if new_session {
        let cwd = std::path::absolute(cd.context("--cd is required")?)?
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("--cd must be Unicode"))?;
        Some(NewSession {
            cwd,
            project_id,
            title,
            sandbox: if sandbox.as_deref() == Some("read-only") {
                SessionSandbox::ReadOnly
            } else {
                SessionSandbox::WorkspaceWrite
            },
            every_reset: repeat.as_deref() == Some("every-reset"),
            mode: if mode.as_deref() == Some("plan") {
                SessionMode::Plan
            } else {
                SessionMode::Default
            },
            goal: goal.map(|objective| Goal {
                objective,
                token_budget: goal_token_budget,
            }),
        })
    } else {
        None
    };
    if at.is_some() && in_min.is_some() {
        bail!("use either --at or --in-min, not both");
    }
    if after_reset && (at.is_some() || in_min.is_some()) {
        bail!("use --after-reset alone, without --at or --in-min");
    }

    let (fire_kind, fire_at) = if let Some(s) = at {
        (FireKind::Absolute, Some(parse_when(&s)?))
    } else if let Some(m) = in_min {
        let delay = Duration::try_minutes(m).context("--in-min is out of range")?;
        let fire_at = Utc::now()
            .checked_add_signed(delay)
            .context("--in-min is out of range")?;
        (FireKind::Absolute, Some(fire_at))
    } else {
        (FireKind::AfterReset, None)
    };

    // Attachments are checked now: files must exist, images must be images.
    let mut attachments = Vec::new();
    for f in &files {
        attachments.push(attach::file(f)?);
    }
    for i in &images {
        let (a, as_file) = attach::image(i)?;
        if as_file {
            println!(
                "note: {} is over {} MB; attached as a file instead",
                a.name(),
                attach::MAX_IMAGE_BYTES / (1024 * 1024)
            );
        }
        attachments.push(a);
    }
    if !skills.is_empty() {
        let cwd = match &target {
            Some(target) => target.cwd.clone(),
            None => codex::thread_cwd(&thread)?,
        };
        let catalog = codex::list_skills(&cwd)?;
        for name in skills {
            if attachments.iter().any(|a| matches!(a, attach::Attachment::Skill { name: existing, .. } if *existing == name)) {
                continue;
            }
            let mut found = catalog.iter().filter(|skill| skill.name == name);
            let skill = found.next().with_context(|| {
                format!("No enabled skill named {name} in the target workspace")
            })?;
            if found.next().is_some() {
                bail!("Several skills are named {name}; select the intended skill in the desktop editor");
            }
            if codex::skill_ranges(&message, &name).next().is_none() {
                message.push_str(&format!(" ${name}"));
            }
            attachments.push(attach::Attachment::Skill {
                name,
                path: skill.path.clone(),
            });
        }
    }
    let req = service::NewSchedule {
        thread_id: thread,
        new_session: target,
        message,
        timing: String::new(),
        at: None,
        keep_awake,
        attachments: Vec::new(),
    };
    let created = service::create_prepared(&req, fire_kind, fire_at, &attachments)?;
    if let Some(target) = &req.new_session {
        println!(
            "scheduled {} for a new Codex session ({})",
            created.id,
            target.sandbox.as_str()
        );
    } else {
        println!("scheduled {} for thread {}", created.id, req.thread_id);
    }
    for a in &attachments {
        match a {
            attach::Attachment::Skill { name, .. } => println!("  skill: {name}"),
            attach::Attachment::Mcp(reference) => println!("  MCP reference: {}", reference.name()),
            attach::Attachment::File { path, .. } => println!("  file: {path} (read when the prompt runs)"),
            attach::Attachment::Image { name, data, .. } => {
                println!("  image: {name} ({} KB, embedded)", data.len().div_ceil(1024))
            }
            attach::Attachment::Unknown { kind, name } => {
                println!("  {kind}: {name} (unsupported by this build)")
            }
        }
    }
    match fire_at {
        Some(t) => println!("  queue at: {}", t.with_timezone(&Local)),
        None => println!("  queue at: next usage reset + 2 min (resolved by `run`)"),
    }
    if req.new_session.is_some() {
        println!(
            "  delivery: start a new session and run its first turn without interactive approvals"
        );
    } else {
        let route = if codex::uses_rich_queue(&attachments) {
            "thread/queue/add"
        } else {
            "codex queue"
        };
        println!("  delivery: {route} (Codex controls approvals/questions)");
        println!("  keep Codex open; write a prompt that needs no questions or permissions.");
    }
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
            s.new_session
                .as_ref()
                .map(|n| if n.every_reset {
                    "new session (every reset)"
                } else {
                    "new session"
                })
                .unwrap_or(&s.thread_id)
        );
        for a in store.attachments(&s.id)? {
            match a {
                attach::Attachment::Skill { name, .. } => println!("           skill: {name}"),
                attach::Attachment::Mcp(reference) => {
                    println!("           MCP reference: {}", reference.name())
                }
                attach::Attachment::File { path, .. } => println!("           file: {path}"),
                attach::Attachment::Image { name, data, .. } if data.is_empty() => {
                    println!("           image: {name} (sent or canceled; not kept)")
                }
                attach::Attachment::Image { name, .. } => println!("           image: {name}"),
                attach::Attachment::Unknown { kind, name } => {
                    println!("           {kind}: {name} (unsupported)")
                }
            }
        }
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
        if let Some(thread) = r.created_thread_id {
            println!("    new Codex session: {thread}");
        }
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

fn uninstall(all: bool) -> Result<()> {
    // Checked before changing anything. A custom AUTO_RESUME_HOME is the user's
    // own choice of folder, possibly shared: never deleted here.
    if all && std::env::var_os("AUTO_RESUME_HOME").is_some() {
        bail!("AUTO_RESUME_HOME is set: delete that folder yourself if you want it gone");
    }
    let p = platform::current();
    if p.login_item_enabled() {
        // The path only matters when turning it on.
        p.set_login_item(false, std::path::Path::new(""))?;
        println!("removed: Open at login");
    } else {
        println!("Open at login: not set");
    }
    // The platform's folder, not created if it doesn't exist.
    let data = match std::env::var_os("AUTO_RESUME_HOME") {
        Some(v) => std::path::PathBuf::from(v),
        None => p.data_dir()?,
    };
    if all {
        if data.exists() {
            std::fs::remove_dir_all(&data).with_context(|| {
                format!("delete {} (is the desktop app still running?)", data.display())
            })?;
            println!("deleted: schedules, settings and logs ({})", data.display());
        }
    } else if data.exists() {
        println!("kept: schedules, settings and logs ({}); `uninstall --all` deletes them", data.display());
    }
    if cfg!(windows) {
        println!("To finish: uninstall from Settings > Apps (installed copy), or delete the program folder (portable).");
    } else {
        println!("Move the app to the Trash to finish.");
    }
    Ok(())
}

fn doctor() -> Result<()> {
    println!("auto-resume {}", auto_resume::version_label());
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
    match header::profile_path() {
        Ok(path) if path.is_file() => match header::load_profile(None) {
            (_, None) => println!("detection profile: custom ({})", path.display()),
            (_, Some(e)) => println!("detection profile: {e}; using the built-in one"),
        },
        _ => println!("detection profile: built-in (check with `auto-resume detect`)"),
    }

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

fn detect(profile: Option<std::path::PathBuf>, explain: bool, print_default: bool) -> Result<()> {
    if print_default {
        print!("{}", header::default_profile_toml());
        return Ok(());
    }
    let (compiled, error) = header::load_profile(profile.as_deref());
    if let Some(e) = &error {
        if profile.is_some() {
            bail!("{e}");
        }
        println!("WARNING: {e}");
    }
    println!("profile: {}", compiled.source);
    let mut app = codex::AppServer::start().context("start app-server (read-only)")?;
    let threads = app.thread_list(None)?;
    let schedules = Store::open()
        .and_then(|s| s.scheduled_threads())
        .unwrap_or_default();
    let p = platform::current();
    let d = header::detect(p, &compiled, &threads, &schedules);
    if !p.title_names_chat() {
        println!("window title: not used on this platform (it doesn't name the chat)");
    } else if let Some(e) = &d.title_error {
        println!("window title: unavailable ({e})");
    }
    match (d.header_visited, d.header_millis) {
        (Some(v), Some(ms)) => println!("header: read {v} elements in {ms} ms"),
        _ if d.route == header::Route::Title => println!("header: not needed"),
        _ => {}
    }
    if let Some(e) = &d.header_error {
        println!("header: {e}");
    }
    if let Some(h) = &d.header {
        println!(
            "header source: {} ({} candidate text(s)){}{}",
            serde_json::to_string(&h.source)?.trim_matches('"'),
            h.candidates,
            if h.corroborated { ", backed by a title" } else { "" },
            if h.conflict { ", CONFLICT with a title" } else { "" }
        );
    }
    let route = serde_json::to_string(&d.route)?;
    println!("route: {}", route.trim_matches('"'));
    match d.result.as_ref() {
        Some(m) => {
            println!("tier: {} (confidence {:.2})", m.tier, m.confidence);
            match (&m.resolved, m.ambiguous) {
                (Some(r), _) => println!("open chat: {} ({})", r.name, r.id),
                (None, true) => println!("open chat: ambiguous ({} candidates; the panel shows a picker)", m.candidates.len()),
                (None, false) => println!("open chat: not resolved (the panel shows a picker)"),
            }
        }
        None => println!("open chat: not found (the panel shows a picker)"),
    }
    if explain {
        // The title resolved, so the header wasn't read: check the fallback alone.
        let d = if d.header.is_none() && d.header_error.is_none() {
            let h = header::route(
                &compiled,
                false,
                || platform::TitleProbe::Unavailable(String::new()),
                |q| p.focused_window_ui(q),
                &threads,
                &schedules,
            );
            let r = h.result.as_ref();
            println!(
                "header route alone: {}",
                match (r.and_then(|m| m.resolved.as_ref()), r) {
                    (Some(c), Some(m)) => format!("{} ({}, tier {}, {:.2})", c.name, c.id, m.tier, m.confidence),
                    _ => h.header_error.clone().unwrap_or_else(|| "not resolved".into()),
                }
            );
            h
        } else {
            d
        };
        println!("header candidates (text not shown):");
        for r in &d.explain {
            println!(
                "  #{:<5} {:<9} y={:<6.0} h={:<5.0} toolbar={:<5} candidate={:<5} matches_a_chat={}",
                r.order, r.role, r.y, r.height, r.in_toolbar, r.candidate, r.matched_chat
            );
        }
        if d.explain.is_empty() {
            println!("  (none read)");
        }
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
