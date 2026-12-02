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
}

impl SessionMode {
    fn is_default(&self) -> bool {
        *self == Self::Default
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub objective: String,
    pub token_budget: Option<i64>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSession {
    pub cwd: String,
    pub project_id: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub sandbox: SessionSandbox,
    #[serde(default)]
    pub every_reset: bool,
    #[serde(default, skip_serializing_if = "SessionMode::is_default")]
    pub mode: SessionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<Goal>,
}

#[derive(Debug, Clone)]
pub struct Schedule {
    pub id: String,
    pub thread_id: String,
    pub new_session: Option<NewSession>,
    pub reset_epoch: Option<i64>,
    pub last_reset_epoch: Option<i64>,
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
    pub queue_item_id: Option<String>,
}
