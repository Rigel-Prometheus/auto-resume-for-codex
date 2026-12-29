use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FireKind {
    AfterReset,
    Absolute,
}

impl FireKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AfterReset => "after_reset",
            Self::Absolute => "absolute",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "after_reset" => Self::AfterReset,
            "absolute" => Self::Absolute,
            _ => return None,
        })
    }
    pub fn requires_gate(self) -> bool {
        matches!(self, Self::AfterReset)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    Pending,
    WaitingReset,
    Queueing,
    Queued,
    Running,
    Completed,
    Canceled,
    Failed,
    Refused,
    Unknown,
}

impl ScheduleState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::WaitingReset => "waiting_reset",
            Self::Queueing => "queueing",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Canceled => "canceled",
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::Unknown => "unknown",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => Self::Pending,
            "waiting_reset" => Self::WaitingReset,
            "queueing" => Self::Queueing,
            "queued" => Self::Queued,
            "running" => Self::Running,
            "completed" => Self::Completed,
            "canceled" => Self::Canceled,
            "failed" => Self::Failed,
            "refused" => Self::Refused,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionSandbox {
    #[default]
    WorkspaceWrite,
    ReadOnly,
}

impl SessionSandbox {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceWrite => "workspace-write",
            Self::ReadOnly => "read-only",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    #[default]
    Default,
    Plan,
    Goal,
}

impl SessionMode {
    fn is_default(&self) -> bool {
        *self == Self::Default
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSession {
    /// The project's folder; for a session with no project, the base folder its own
    /// folder is made in when it runs (`<base>/<date>/<name>`, as Codex does).
    pub cwd: String,
    /// Starts with no project, like Codex's own no-project chats.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_project: bool,
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub sandbox: SessionSandbox,
    #[serde(default, skip_serializing_if = "SessionMode::is_default")]
    pub mode: SessionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl NewSession {
    pub fn from_saved_json(json: &str) -> serde_json::Result<Self> {
        let value: serde_json::Value = serde_json::from_str(json)?;
        let legacy_goal = value["goal"].is_object();
        let mut session: Self = serde_json::from_value(value)?;
        if legacy_goal && session.mode == SessionMode::Default {
            session.mode = SessionMode::Goal;
        }
        Ok(session)
    }

    pub fn title_at(&self, local_date: chrono::NaiveDate) -> Option<String> {
        self.title
            .as_ref()
            .map(|title| title.replace("{date}", &local_date.to_string()))
    }

    /// One line for the CLI: fixed values as stored; anything left to Codex is
    /// marked as decided when the session starts.
    pub fn settings_line(&self) -> String {
        const AT_START: &str = "Codex default (at start)";
        let mode = match self.mode {
            SessionMode::Default => "default",
            SessionMode::Plan => "plan",
            SessionMode::Goal => "goal",
        };
        format!(
            "model: {} · effort: {} · mode: {mode} · sandbox: {}",
            self.model.as_deref().unwrap_or(AT_START),
            self.reasoning_effort.as_deref().unwrap_or(AT_START),
            self.sandbox.as_str(),
        )
    }

    pub fn workspace_label(&self) -> Option<String> {
        if self.no_project {
            return None;
        }
        self.project_name.clone().or_else(|| {
            // Keep result labels short and portable, including legacy Windows paths.
            self.cwd
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .filter(|name| !name.is_empty())
                .or_else(|| (self.cwd == "/").then_some("/"))
                .map(str::to_owned)
        })
    }
}

/// Run outcome: a queued prompt that hasn't started, however often Codex was asked.
pub const NOT_STARTED: &str = "not_started";

/// Not a run outcome: a waiting schedule that can't be sent because Codex can't be asked
/// (offline, signed out, no CLI). It is still tried; see `Store::set_blocked`.
pub const BLOCKED: &str = "blocked";

/// What the panel's yellow note shows: a finished new session, a prompt that wasn't sent
/// or may not have been, one that hasn't started (`NOT_STARTED`), or one still waiting
/// for Codex to answer (`BLOCKED`).
#[derive(Debug, Clone, Serialize)]
pub struct RecentSessionRun {
    pub id: String,
    pub outcome: String,
    pub finished_at: DateTime<Utc>,
    pub title: Option<String>,
    /// The existing chat it was for; `None` for a new session.
    pub thread_id: Option<String>,
    /// What it was asked, to name one that has no title.
    pub message: String,
    pub workspace: Option<String>,
    pub transport: Option<String>,
    /// It ran in a WSL distro's Codex: Codex Desktop lists it only after a restart.
    pub wsl: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Schedule {
    pub id: String,
    /// The Codex CLI that owns this schedule's thread (native or WSL distro).
    pub backend: crate::wsl::CodexBackend,
    pub thread_id: String,
    pub new_session: Option<NewSession>,
    pub message: String,
    pub fire_kind: FireKind,
    pub fire_at: Option<DateTime<Utc>>,
    /// Assigned slot when several schedules are due together (stagger).
    pub stagger_at: Option<DateTime<Utc>>,
    pub state: ScheduleState,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub queue_item_id: Option<String>,
    /// Reserved for a future privileged OS wake event (not used yet).
    pub wake_at: Option<DateTime<Utc>>,
    /// Reserved for a future privileged OS wake event (not used yet).
    pub wake_registered: bool,
    /// Hold a no-admin keep-awake assertion while `run` waits for this schedule.
    pub keep_awake: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub schedule_id: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub outcome: String,
    pub detail: Option<String>,
    pub created_thread_id: Option<String>,
    pub session_transport: Option<String>,
    pub queue_item_id: Option<String>,
}

#[cfg(test)]
mod session_mode_tests {
    use super::*;

    #[test]
    fn old_goal_policy_keeps_goal_mode_without_a_budget() {
        let policy = r#"{"cwd":"/fixture","goal":{"objective":"legacy","token_budget":400}}"#;
        let target = NewSession::from_saved_json(policy).unwrap();
        assert_eq!(target.mode, SessionMode::Goal);
        assert_eq!(target.model, None);
        assert_eq!(target.reasoning_effort, None);
        let written = serde_json::to_value(target).unwrap();
        assert_eq!(written["mode"], "goal");
        assert!(written.get("goal").is_none());
        assert!(written.get("model").is_none());
        assert!(written.get("reasoning_effort").is_none());
    }

    #[test]
    fn settings_line_marks_codex_defaults() {
        let mut target = NewSession { cwd: "/w".into(), ..Default::default() };
        assert_eq!(
            target.settings_line(),
            "model: Codex default (at start) · effort: Codex default (at start) · mode: default · sandbox: workspace-write"
        );
        target.model = Some("gpt-5.6-luna".into());
        target.reasoning_effort = Some("high".into());
        assert!(target.settings_line().starts_with("model: gpt-5.6-luna · effort: high"));
    }

    #[test]
    fn model_and_reasoning_effort_round_trip() {
        let target = NewSession {
            cwd: "/workspace/demo".into(),
            no_project: false,
            project_id: Some("p1".into()),
            project_name: Some("demo".into()),
            title: Some("Daily {date}".into()),
            sandbox: SessionSandbox::ReadOnly,
            mode: SessionMode::Plan,
            model: Some("gpt-5.6-luna".into()),
            reasoning_effort: Some("low".into()),
        };
        let raw = serde_json::to_string(&target).unwrap();
        let back = NewSession::from_saved_json(&raw).unwrap();
        assert_eq!(back, target);
        assert!(!raw.contains("no_project"), "older versions read what they wrote");
    }

    #[test]
    fn a_session_with_no_project_round_trips_and_has_no_workspace_label() {
        let target = NewSession { cwd: "/home/me/Documents/Codex".into(), no_project: true, ..Default::default() };
        let back = NewSession::from_saved_json(&serde_json::to_string(&target).unwrap()).unwrap();
        assert!(back.no_project);
        assert_eq!(back.workspace_label(), None);
        assert!(!NewSession::from_saved_json(r#"{"cwd":"/w","project_id":null,"title":null}"#).unwrap().no_project);
    }
}
