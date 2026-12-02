//! UI-facing service layer: active-session detection and schedule creation.
//! The Tauri quick-action button calls these functions; the CLI keeps its own
//! argument parsing for now.

use crate::codex::{self, AppServer};
use crate::header::{self, Route};
use crate::model::{FireKind, NewSession, Schedule, ScheduleState};
use crate::platform;
use crate::store::Store;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

/// Which warm app-server a read uses. Chat detection and the reset-time read run at
/// the same moment (both on panel open) and the reset read is a slower network
/// call, so each has its own server rather than queueing behind one lock.
#[derive(Clone, Copy)]
enum Warm {
    Threads,
    Limits,
}

/// Reuse a warm read-only `codex app-server` across GUI panel opens so we don't
/// pay a 1.5–2.5 s process spawn + handshake penalty every time the panel opens.
/// The server exits when this app does (its stdin closes).
fn with_read_app_server<T>(slot: Warm, mut f: impl FnMut(&mut AppServer) -> Result<T>) -> Result<T> {
    static THREADS: OnceLock<Mutex<Option<AppServer>>> = OnceLock::new();
    static LIMITS: OnceLock<Mutex<Option<AppServer>>> = OnceLock::new();
    let lock = match slot {
        Warm::Threads => &THREADS,
        Warm::Limits => &LIMITS,
    }
    .get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(app) = guard.as_mut() {
        if let Ok(v) = f(app) {
            return Ok(v);
        }
        // Broken pipe / crashed server: drop and reconnect cleanly once.
        *guard = None;
    }
    let mut fresh = AppServer::start().context("start read-only app-server")?;
    let out = f(&mut fresh)?;
    *guard = Some(fresh);
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadOption {
    pub id: String,
    pub name: String,
    pub source: Option<String>,
    pub cwd: Option<String>,
    pub updated_at: Option<i64>,
    pub scheduled: bool,
    pub scheduled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectPayload {
    /// Which route identified the chat: "title", "header" or "none".
    pub route: String,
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
    /// A user detection profile that was rejected (the built-in one is used).
    pub profile_error: Option<String>,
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
pub fn reset_info() -> Result<ResetInfo> {
    let l = with_read_app_server(Warm::Limits, |app| app.limits())?;
    Ok(ResetInfo {
        reset_at: l.gate_at(crate::scheduler::RESET_MARGIN_MIN),
        limited: !l.can_fire(),
    })
}

fn option(t: &crate::codex::ThreadSummary, schedules: &std::collections::HashMap<String, Option<DateTime<Utc>>>) -> ThreadOption {
    ThreadOption {
        id: t.id.clone(),
        name: t.name.clone().unwrap_or_else(|| "<unnamed>".into()),
        source: t.thread_source.clone().or_else(|| t.source.clone()),
        cwd: t.cwd.clone(),
        updated_at: t.recency_at.or(t.updated_at),
        scheduled: schedules.contains_key(&t.id),
        scheduled_at: schedules.get(&t.id).copied().flatten(),
    }
}

/// Detect the open Codex chat: the window title where it names the
/// chat, then the chat header read through accessibility. Falls back to the full
/// picker list when neither resolves.
///
/// On platforms where the header route is primary (Windows), runs `thread/list`
/// (reusing a warm read-only app-server) and the UIA header read in parallel so
/// panel opening drops from 3–5 s to well under a second.
pub fn detect_active() -> Result<DetectPayload> {
    let (profile, profile_error) = header::load_profile(None);
    let p = platform::current();

    let (threads_res, prefetched_ui) = if !p.title_names_chat() {
        let query = profile.query();
        std::thread::scope(|s| {
            let ui_job = s.spawn(|| p.focused_window_ui(&query));
            let threads = with_read_app_server(Warm::Threads, |app| app.thread_list(None));
            (threads, Some(ui_job.join().unwrap_or_else(|_| {
                platform::UiProbe::Unavailable("UI header reader panicked".into())
            })))
        })
    } else {
        (with_read_app_server(Warm::Threads, |app| app.thread_list(None)), None)
    };
    let threads = threads_res?;
    let schedules = Store::open()
        .and_then(|s| s.scheduled_threads())
        .unwrap_or_default();

    let mut all: Vec<ThreadOption> = threads.iter().map(|t| option(t, &schedules)).collect();
    all.sort_by_key(|t| std::cmp::Reverse(t.updated_at));

    let d = match prefetched_ui {
        Some(ui) => header::route(
            &profile,
            false,
            || platform::TitleProbe::Unavailable(String::new()),
            |_| ui,
            &threads,
            &schedules,
        ),
        None => header::detect(p, &profile, &threads, &schedules),
    };
    let find = |id: &str| threads.iter().find(|t| t.id == id).map(|t| option(t, &schedules));
    let m = d.result.as_ref();
    let resolved = m.and_then(|m| m.resolved.as_ref()).and_then(|r| find(&r.id));
    // Explain only when nothing was found at all.
    let title_error = if resolved.is_none() && m.map_or(true, |m| m.candidates.is_empty()) {
        d.header_error.clone().or(d.title_error.clone())
    } else {
        None
    };
    Ok(DetectPayload {
        route: match d.route {
            Route::Title => "title",
            Route::Header => "header",
            Route::None => "none",
        }
        .into(),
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
        profile_error,
    })
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AttachmentView {
    /// Its place in the schedule; an edit refers to it to keep it.
    pub position: usize,
    /// `file`, `image`, or a newer kind this build does not understand.
    pub kind: String,
    pub name: String,
    /// Present for file references; absent for embedded images and unknown kinds.
    pub path: Option<String>,
    pub mcp: Option<crate::attach::McpReference>,
    /// A file reference whose file no longer exists.
    pub missing: bool,
    /// An embedded image's size in bytes (0 once it has been sent or canceled).
    pub bytes: usize,
}

fn attachment_view(position: usize, a: &crate::attach::Attachment) -> AttachmentView {
    use crate::attach::Attachment;
    AttachmentView {
        position,
        kind: a.kind().to_string(),
        name: a.name().to_string(),
        path: match a {
            Attachment::Skill { path, .. } => Some(path.clone()),
            _ => a.as_file().map(|(_, path)| path.to_string()),
        },
        mcp: match a {
            Attachment::Mcp(reference) => Some(reference.clone()),
            _ => None,
        },
        missing: matches!(a, Attachment::File { path, .. } if !std::path::Path::new(path).exists()),
        bytes: match a {
            Attachment::Image { data, .. } => data.len(),
            _ => 0,
        },
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleView {
    pub id: String,
    pub thread_id: String,
    pub new_session: Option<NewSession>,
    pub last_error: Option<String>,
    pub message: String,
    pub fire_kind: String,
    pub fire_at: Option<DateTime<Utc>>,
    pub state: String,
    pub keep_awake: bool,
    pub created_at: DateTime<Utc>,
    pub attachments: Vec<AttachmentView>,
}

fn view(s: &Schedule, attachments: &[crate::attach::Attachment]) -> ScheduleView {
    ScheduleView {
        id: s.id.clone(),
        thread_id: s.thread_id.clone(),
        new_session: s.new_session.clone(),
        last_error: s.last_error.clone(),
        message: s.message.clone(),
        fire_kind: s.fire_kind.as_str().to_string(),
        fire_at: s.fire_at,
        state: s.state.as_str().to_string(),
        keep_awake: s.keep_awake,
        created_at: s.created_at,
        attachments: attachments.iter().enumerate().map(|(i, a)| attachment_view(i, a)).collect(),
    }
}

#[derive(Debug, Deserialize)]
pub struct NewSchedule {
    #[serde(default)]
    pub thread_id: String,
    pub new_session: Option<NewSession>,
    pub message: String,
    /// `after_reset`, `now`, or `at`
    pub timing: String,
    /// Local `YYYY-MM-DD HH:MM` or RFC3339; used when timing == "at".
    pub at: Option<String>,
    pub keep_awake: bool,
    /// Files and images to send with it (`keep` is not valid here).
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
}

/// An attachment as the panel sends it when saving a schedule.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttachmentInput {
    /// A file Codex reads when the prompt runs (must exist now).
    File {
        path: String,
    },
    Skill {
        name: String,
        path: String,
    },
    Mcp {
        reference: crate::attach::McpReference,
    },
    /// An image to embed: pasted, or read from disk by `inspect_attachments`.
    Image { name: String, data_url: String },
    /// When editing: keep the schedule's existing attachment at this position.
    Keep { position: usize },
}

/// Turn the panel's attachment list into stored attachments. `current` is the
/// schedule's present list (empty when creating), which `keep` refers to.
fn resolve_attachments(
    current: &[crate::attach::Attachment],
    inputs: &[AttachmentInput],
) -> Result<Vec<crate::attach::Attachment>> {
    use crate::attach::{self, Attachment};
    let mut out = Vec::with_capacity(inputs.len());
    for input in inputs {
        out.push(match input {
            AttachmentInput::File { path } => attach::file(std::path::Path::new(path))?,
            AttachmentInput::Skill { name, path } => Attachment::Skill {
                name: name.clone(),
                path: path.clone(),
            },
            AttachmentInput::Mcp { reference } => Attachment::Mcp(reference.clone()),
            AttachmentInput::Image { name, data_url } => attach::image_from_data_url(name, data_url)?,
            AttachmentInput::Keep { position } => {
                let a = current.get(*position).context("that attachment no longer exists")?;
                if matches!(a, Attachment::Image { data, .. } if data.is_empty()) {
                    bail!("that image is no longer kept; attach it again");
                }
                a.clone()
            }
        });
    }
    Ok(out)
}

/// The message as it will be sent must fit `codex queue` when it goes that way
/// (no images); with images it goes through the app-server, and Codex must offer that.
fn check_sendable(
    thread_id: &str,
    target: Option<&NewSession>,
    message: &str,
    attachments: &[crate::attach::Attachment],
) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    for a in attachments {
        if let crate::attach::Attachment::Skill { name, .. } = a {
            if name.is_empty()
                || codex::skill_ranges(message, name).next().is_none()
                || !names.insert(name)
            {
                bail!("Each selected skill needs one matching marker and a unique name.");
            }
        }
    }
    codex::verify_mcp(
        target.is_none().then_some(thread_id),
        target.map(|n| n.cwd.as_str()),
        attachments,
    )?;
    if let Some(target) = target {
        codex::check_new_session_directives(target)?;
        return codex::verify_skills(&target.cwd, attachments);
    }
    if !names.is_empty() {
        codex::verify_skills(&codex::thread_cwd(thread_id)?, attachments)?;
    }
    if codex::uses_rich_queue(attachments) {
        let supported = codex::ensure_image_queue_supported(thread_id);
        if !names.is_empty() && supported.is_err() {
            bail!("Codex could not confirm native skill queue support for this session.");
        }
        supported?;
    } else if crate::attach::compose(message, attachments).chars().count() > codex::MAX_MESSAGE_CHARS {
        bail!("the message with its file list is too long");
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct UpdateSchedule {
    pub id: String,
    #[serde(default)]
    pub thread_id: String,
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
}

#[derive(Debug, Serialize)]
pub struct CreatedSchedule {
    pub id: String,
    pub fire_at: Option<DateTime<Utc>>,
    pub kind: String,
}

fn validate_target(
    thread_id: &str,
    target: Option<&NewSession>,
    kind: FireKind,
    message: &str,
) -> Result<()> {
    if let Some(target) = target {
        if !thread_id.is_empty() {
            bail!("Choose either an existing thread or a new session.");
        }
        validate_directives(target)?;
        codex::validate_workspace(&target.cwd)?;
        if target.every_reset && kind != FireKind::AfterReset {
            bail!("Every reset requires an after-reset schedule.");
        }
        if target
            .title
            .as_ref()
            .is_some_and(|title| title.trim().is_empty())
        {
            bail!("The session title must contain text.");
        }
    } else {
        Uuid::parse_str(thread_id).map_err(|_| anyhow::anyhow!("thread must be a UUID"))?;
    }
    if message.trim().is_empty() {
        bail!("message must not be empty");
    }
    if message.chars().count() > codex::MAX_MESSAGE_CHARS {
        bail!("message is too long");
    }
    Ok(())
}

fn validate_directives(target: &NewSession) -> Result<()> {
    if let Some(goal) = &target.goal {
        if target.mode == crate::model::SessionMode::Plan {
            bail!("Plan and Goal cannot be combined in one schedule.");
        }
        if goal.objective.trim().is_empty() {
            bail!("The goal needs an objective.");
        }
        if goal.token_budget.is_some_and(|budget| budget <= 0) {
            bail!("The goal token budget must be positive.");
        }
    }
    Ok(())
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

pub fn list_schedules() -> Result<Vec<ScheduleView>> {
    let store = Store::open()?;
    let mut out = Vec::new();
    for s in store.list()? {
        let attachments = store.attachments(&s.id)?;
        out.push(view(&s, &attachments));
    }
    Ok(out)
}

pub fn update_schedule(req: &UpdateSchedule) -> Result<ScheduleView> {
    Uuid::parse_str(&req.id).map_err(|_| anyhow::anyhow!("schedule must be a UUID"))?;
    let (kind, fire_at) = parse_timing(&req.timing, req.at.as_deref())?;
    let store = Store::open()?;
    let current = store.attachments(&req.id)?;
    let next = match &req.attachments {
        Some(inputs) => resolve_attachments(&current, inputs)?,
        None if current.is_empty() => Vec::new(),
        None => bail!(
            "this schedule has attachments and this client can't keep them; update auto-resume, or cancel and recreate it"
        ),
    };
    let schedule = prepared_schedule(
        req.id.clone(),
        req.thread_id.clone(),
        req.new_session.clone(),
        &req.message,
        kind,
        fire_at,
        req.keep_awake,
        &next,
    )?;
    if !store.save_pending(&schedule, &next)? {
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
    let p = std::path::Path::new(path);
    let bytes = std::fs::metadata(p).with_context(|| format!("file not found: {path}"))?.len();
    let as_image = attach::image(p).ok();
    let (a, large_image) = match as_image {
        Some((a, as_file)) => (a, as_file),
        None => (attach::file(p)?, false),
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
    let (kind, fire_at) = parse_timing(&req.timing, req.at.as_deref())?;
    if req.attachments.iter().any(|a| matches!(a, AttachmentInput::Keep { .. })) {
        bail!("a new schedule has no attachments to keep");
    }
    let attachments = resolve_attachments(&[], &req.attachments)?;
    create_prepared(req, kind, fire_at, &attachments)
}

pub fn create_prepared(
    req: &NewSchedule,
    kind: FireKind,
    fire_at: Option<DateTime<Utc>>,
    attachments: &[crate::attach::Attachment],
) -> Result<CreatedSchedule> {
    let schedule = prepared_schedule(
        Uuid::new_v4().to_string(),
        req.thread_id.clone(),
        req.new_session.clone(),
        &req.message,
        kind,
        fire_at,
        req.keep_awake,
        attachments,
    )?;
    Store::open()?.add_with(&schedule, attachments)?;
    Ok(CreatedSchedule {
        id: schedule.id,
        fire_at,
        kind: kind.as_str().to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
fn prepared_schedule(
    id: String,
    thread_id: String,
    new_session: Option<NewSession>,
    message: &str,
    kind: FireKind,
    fire_at: Option<DateTime<Utc>>,
    keep_awake: bool,
    attachments: &[crate::attach::Attachment],
) -> Result<Schedule> {
    validate_target(&thread_id, new_session.as_ref(), kind, message)?;
    check_sendable(&thread_id, new_session.as_ref(), message, attachments)?;
    let now = Utc::now();
    Ok(Schedule {
        id,
        thread_id,
        new_session,
        reset_epoch: None,
        last_reset_epoch: None,
        message: message.to_owned(),
        fire_kind: kind,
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
        let got = resolve_attachments(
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
        assert!(resolve_attachments(&current, &[AttachmentInput::Keep { position: 9 }]).is_err());
        assert!(resolve_attachments(&current, &[AttachmentInput::Keep { position: 2 }]).is_err());
        let gone = AttachmentInput::File { path: dir.path().join("gone.txt").to_string_lossy().into() };
        assert!(resolve_attachments(&[], &[gone]).is_err());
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
        let v = attachment_view(3, &Attachment::File { name: "a".into(), path: "/no/such/file".into() });
        assert_eq!((v.position, v.kind.as_str(), v.missing), (3, "file", true));
        let v = attachment_view(0, &Attachment::Image { name: "i".into(), mime: "image/png".into(), data: vec![1, 2] });
        assert_eq!((v.kind.as_str(), v.bytes, v.path.is_none()), ("image", 2, true));
    }
}

#[cfg(test)]
mod directive_tests {
    use super::*;
    use crate::model::{Goal, SessionMode};

    #[test]
    fn plan_and_goal_conflict_before_any_codex_call() {
        let target = NewSession {
            mode: SessionMode::Plan,
            goal: Some(Goal {
                objective: "Finish a task".into(),
                token_budget: Some(400),
            }),
            ..NewSession::default()
        };
        assert!(validate_directives(&target)
            .unwrap_err()
            .to_string()
            .contains("Plan and Goal"));
    }
}
