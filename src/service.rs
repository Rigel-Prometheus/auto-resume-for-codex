//! UI-facing service layer: active-session detection and schedule creation.
//! The Tauri quick-action button calls these functions; the CLI keeps its own
//! argument parsing for now.

use crate::codex::{self, AppServer};
use crate::detection::{focused_codex_title, match_title_with_schedules, TitleProbe};
use crate::model::{FireKind, Schedule, ScheduleState};
use crate::store::Store;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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
    pub title: Option<String>,
    pub title_error: Option<String>,
    pub tier: Option<String>,
    pub confidence: Option<f32>,
    pub resolved: Option<ThreadOption>,
    pub ambiguous: bool,
    pub candidates: Vec<ThreadOption>,
    pub threads: Vec<ThreadOption>,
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

/// Read the active Codex chat (or the full picker list when the title is unavailable).
pub fn detect_active() -> Result<DetectPayload> {
    let mut app = AppServer::start().context("start read-only app-server")?;
    let threads = app.thread_list(None)?;
    let schedules = Store::open()
        .and_then(|s| s.scheduled_threads())
        .unwrap_or_default();

    let mut all: Vec<ThreadOption> = threads.iter().map(|t| option(t, &schedules)).collect();
    all.sort_by_key(|t| std::cmp::Reverse(t.updated_at));

    match focused_codex_title() {
        TitleProbe::Available(title) => {
            let m = match_title_with_schedules(&title, &threads, &schedules);
            let candidates = m
                .candidates
                .iter()
                .filter_map(|c| threads.iter().find(|t| t.id == c.id))
                .map(|t| option(t, &schedules))
                .collect();
            let resolved = m
                .resolved
                .as_ref()
                .and_then(|c| threads.iter().find(|t| t.id == c.id))
                .map(|t| option(t, &schedules));
            Ok(DetectPayload {
                title: Some(title),
                title_error: None,
                tier: Some(m.tier),
                confidence: Some(m.confidence),
                resolved,
                ambiguous: m.ambiguous,
                candidates,
                threads: all,
            })
        }
        TitleProbe::Unavailable(e) => Ok(DetectPayload {
            title: None,
            title_error: Some(e),
            tier: None,
            confidence: None,
            resolved: None,
            ambiguous: false,
            candidates: Vec::new(),
            threads: all,
        }),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleView {
    pub id: String,
    pub thread_id: String,
    pub message: String,
    pub fire_kind: String,
    pub fire_at: Option<DateTime<Utc>>,
    pub state: String,
    pub keep_awake: bool,
    pub created_at: DateTime<Utc>,
}

fn view(s: &Schedule) -> ScheduleView {
    ScheduleView {
        id: s.id.clone(),
        thread_id: s.thread_id.clone(),
        message: s.message.clone(),
        fire_kind: s.fire_kind.as_str().to_string(),
        fire_at: s.fire_at,
        state: s.state.as_str().to_string(),
        keep_awake: s.keep_awake,
        created_at: s.created_at,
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

#[derive(Debug, Deserialize)]
pub struct UpdateSchedule {
    pub id: String,
    pub thread_id: String,
    pub message: String,
    pub timing: String,
    pub at: Option<String>,
    pub keep_awake: bool,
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
    Ok(Store::open()?.list()?.iter().map(view).collect())
}

pub fn update_schedule(req: &UpdateSchedule) -> Result<ScheduleView> {
    validate_thread_and_message(&req.thread_id, &req.message)?;
    Uuid::parse_str(&req.id).map_err(|_| anyhow::anyhow!("schedule must be a UUID"))?;
    let (kind, fire_at) = parse_timing(&req.timing, req.at.as_deref())?;
    let store = Store::open()?;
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
    Ok(view(&updated))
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
