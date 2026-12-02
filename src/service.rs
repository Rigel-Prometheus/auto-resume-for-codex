//! UI-facing service layer: active-session detection and schedule creation.
//! The Tauri quick-action button calls these functions; the CLI keeps its own
//! argument parsing for now.

use crate::codex::{self, AppServer};
use crate::header::{self, Route};
use crate::platform;
use crate::model::{FireKind, Schedule, ScheduleState};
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

/// Additive protocol for clients that cannot know every attachment kind yet.
/// Existing clients may ignore the new fields; attached schedules remain listed.
pub const SCHEDULE_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AttachmentView {
    /// `file`, `image`, or a newer kind this build does not understand.
    pub kind: String,
    pub name: String,
    /// Present for file references; absent for embedded images and unknown kinds.
    pub path: Option<String>,
}

impl From<&crate::attach::Attachment> for AttachmentView {
    fn from(a: &crate::attach::Attachment) -> Self {
        Self {
            kind: a.kind().to_string(),
            name: a.name().to_string(),
            path: a.as_file().map(|(_, path)| path.to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleView {
    pub api_version: u32,
    pub id: String,
    pub thread_id: String,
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
        api_version: SCHEDULE_PROTOCOL_VERSION,
        id: s.id.clone(),
        thread_id: s.thread_id.clone(),
        message: s.message.clone(),
        fire_kind: s.fire_kind.as_str().to_string(),
        fire_at: s.fire_at,
        state: s.state.as_str().to_string(),
        keep_awake: s.keep_awake,
        created_at: s.created_at,
        attachments: attachments.iter().map(AttachmentView::from).collect(),
    }
}

#[derive(Debug, Deserialize)]
pub struct NewSchedule {
    pub thread_id: String,
    pub message: String,
    /// `after_reset`, `now`, or `at`
    pub timing: String,
    /// Local `YYYY-MM-DD HH:MM` or RFC3339; used when timing == "at".
    pub at: Option<String>,
    pub keep_awake: bool,
}

/// An attachment reference used by the edit protocol. Keeping this separate from
/// `AttachmentView` makes it explicit that an old client can only preserve, not
/// silently replace, attachments.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct AttachmentRef {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
}

impl From<&AttachmentView> for AttachmentRef {
    fn from(a: &AttachmentView) -> Self {
        Self { kind: a.kind.clone(), name: a.name.clone(), path: a.path.clone() }
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateSchedule {
    pub id: String,
    pub thread_id: String,
    pub message: String,
    pub timing: String,
    pub at: Option<String>,
    pub keep_awake: bool,
    /// Omitted by older clients. If the schedule has attachments, omission is
    /// rejected instead of preserving them silently.
    #[serde(default)]
    pub attachments: Option<Vec<AttachmentRef>>,
}

#[derive(Debug, Serialize)]
pub struct CreatedSchedule {
    pub id: String,
    pub fire_at: Option<DateTime<Utc>>,
    pub kind: String,
}

fn validate_thread_and_message(thread_id: &str, message: &str) -> Result<()> {
    Uuid::parse_str(thread_id).map_err(|_| anyhow::anyhow!("thread must be a UUID"))?;
    if message.trim().is_empty() {
        bail!("message must not be empty");
    }
    if message.chars().count() > codex::MAX_MESSAGE_CHARS {
        bail!("message is too long");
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

/// Keep old clients safe: an attached schedule may be edited only by a client
/// that can echo the existing attachment metadata. The edit protocol does not
/// yet support replacing attachments.
fn check_attachment_edit(
    current: &[crate::attach::Attachment],
    requested: Option<&[AttachmentRef]>,
) -> Result<()> {
    if current.is_empty() {
        if requested.is_some_and(|a| !a.is_empty()) {
            bail!("adding attachments through this edit path is not supported; recreate the schedule");
        }
        return Ok(());
    }
    let current_refs: Vec<AttachmentRef> =
        current.iter().map(AttachmentView::from).map(|a| AttachmentRef::from(&a)).collect();
    match requested {
        None => bail!(
            "this schedule has attachments and this client cannot preserve them safely; update with an attachment-aware client or cancel and recreate it"
        ),
        Some(refs) if refs != current_refs => bail!(
            "editing attachments is not supported yet; cancel and recreate the schedule"
        ),
        Some(_) => Ok(()),
    }
}

pub fn update_schedule(req: &UpdateSchedule) -> Result<ScheduleView> {
    validate_thread_and_message(&req.thread_id, &req.message)?;
    Uuid::parse_str(&req.id).map_err(|_| anyhow::anyhow!("schedule must be a UUID"))?;
    let (kind, fire_at) = parse_timing(&req.timing, req.at.as_deref())?;
    let store = Store::open()?;
    let current = store.attachments(&req.id)?;
    check_attachment_edit(&current, req.attachments.as_deref())?;
    if !store.update_pending(
        &req.id,
        &req.thread_id,
        &req.message,
        kind,
        fire_at,
        req.keep_awake,
    )? {
        bail!("only pending or waiting-for-reset schedules can be edited");
    }
    let updated = store
        .list()?
        .into_iter()
        .find(|s| s.id == req.id)
        .context("updated schedule disappeared")?;
    Ok(view(&updated, &current))
}

pub fn cancel_schedule(id: &str) -> Result<()> {
    if !Store::open()?.cancel(id)? {
        bail!("only pending or waiting-for-reset schedules can be canceled");
    }
    Ok(())
}

pub fn create_schedule(req: &NewSchedule) -> Result<CreatedSchedule> {
    validate_thread_and_message(&req.thread_id, &req.message)?;
    let (kind, fire_at) = parse_timing(&req.timing, req.at.as_deref())?;
    let now = Utc::now();
    let schedule = Schedule {
        id: Uuid::new_v4().to_string(),
        thread_id: req.thread_id.clone(),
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
    Store::open()?.add(&schedule)?;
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

    fn file() -> Attachment {
        Attachment::File { name: "a.txt".into(), path: "/x/a.txt".into() }
    }

    #[test]
    fn old_clients_cannot_edit_attached_schedules_silently() {
        assert!(check_attachment_edit(&[file()], None).is_err());
        let refs = vec![AttachmentRef {
            kind: "file".into(),
            name: "a.txt".into(),
            path: Some("/x/a.txt".into()),
        }];
        assert!(check_attachment_edit(&[file()], Some(&refs)).is_ok());
        assert!(check_attachment_edit(&[file()], Some(&[])).is_err());
    }

    #[test]
    fn attachments_cannot_be_added_through_an_old_edit_path() {
        assert!(check_attachment_edit(&[], Some(&[])).is_ok());
        let refs = vec![AttachmentRef {
            kind: "file".into(),
            name: "a.txt".into(),
            path: Some("/x/a.txt".into()),
        }];
        assert!(check_attachment_edit(&[], Some(&refs)).is_err());
    }
}
