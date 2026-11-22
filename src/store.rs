use crate::model::{FireKind, Run, Schedule, ScheduleState};
use crate::paths;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::path::Path;

pub struct Store {
    conn: Connection,
}

fn ts(dt: DateTime<Utc>) -> i64 {
    dt.timestamp()
}
fn dt(ts: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(ts, 0).unwrap_or_else(Utc::now)
}

impl Store {
    pub fn open() -> Result<Self> {
        Self::open_at(&paths::db_path()?)
    }

    pub fn open_at(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(path)
            .with_context(|| format!("open schedule database {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        // Two processes (e.g. a `run` loop and a `run --once`) may share the
        // database; wait for a lock instead of failing immediately.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let store = Self { conn };
        store.init()?;
        Ok(store)
    }

    fn init(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS schedules (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                message TEXT NOT NULL,
                fire_kind TEXT NOT NULL,
                fire_at INTEGER,
                state TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                queue_item_id TEXT,
                wake_at INTEGER,
                wake_registered INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                schedule_id TEXT NOT NULL,
                started_at INTEGER NOT NULL,
                finished_at INTEGER,
                outcome TEXT NOT NULL,
                detail TEXT,
                queue_item_id TEXT
            );
            CREATE INDEX IF NOT EXISTS runs_schedule ON runs(schedule_id, started_at);
            "#,
        )?;
        Ok(())
    }

    pub fn add(&self, s: &Schedule) -> Result<()> {
        self.conn.execute(
            "INSERT INTO schedules (id, thread_id, message, fire_kind, fire_at, state, attempts,
             last_error, queue_item_id, wake_at, wake_registered, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                s.id,
                s.thread_id,
                s.message,
                s.fire_kind.as_str(),
                s.fire_at.map(ts),
                s.state.as_str(),
                s.attempts,
                s.last_error,
                s.queue_item_id,
                s.wake_at.map(ts),
                s.wake_registered as i64,
                ts(s.created_at),
                ts(s.updated_at),
            ],
        )?;
        Ok(())
    }

    fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
        Ok(Schedule {
            id: r.get(0)?,
            thread_id: r.get(1)?,
            message: r.get(2)?,
            fire_kind: FireKind::parse(&r.get::<_, String>(3)?).unwrap_or(FireKind::AfterReset),
            fire_at: r.get::<_, Option<i64>>(4)?.map(dt),
            state: ScheduleState::parse(&r.get::<_, String>(5)?).unwrap_or(ScheduleState::Unknown),
            attempts: r.get(6)?,
            last_error: r.get(7)?,
            queue_item_id: r.get(8)?,
            wake_at: r.get::<_, Option<i64>>(9)?.map(dt),
            wake_registered: r.get::<_, i64>(10)? != 0,
            created_at: dt(r.get(11)?),
            updated_at: dt(r.get(12)?),
        })
    }

    const COLS: &'static str = "id, thread_id, message, fire_kind, fire_at, state, attempts, last_error, queue_item_id, wake_at, wake_registered, created_at, updated_at";

    pub fn list(&self) -> Result<Vec<Schedule>> {
        let sql = format!("SELECT {} FROM schedules ORDER BY created_at DESC", Self::COLS);
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], Self::row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn active(&self) -> Result<Vec<Schedule>> {
        let sql = format!(
            "SELECT {} FROM schedules WHERE state IN ('pending','waiting_reset') ORDER BY created_at",
            Self::COLS
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], Self::row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_fire_at(&self, id: &str, fire_at: DateTime<Utc>) -> Result<()> {
        self.conn.execute(
            "UPDATE schedules SET fire_at=?2, state='waiting_reset', updated_at=?3 WHERE id=?1",
            params![id, ts(fire_at), Utc::now().timestamp()],
        )?;
        Ok(())
    }

    /// Atomically claim a schedule for insertion. Returns `true` only for the one
    /// caller that moved it from `pending`/`waiting_reset` to `queueing`; any other
    /// process (or a canceled schedule) gets `false` and must not queue it.
    pub fn claim(&self, id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE schedules SET state='queueing', attempts=attempts+1, updated_at=?2
             WHERE id=?1 AND state IN ('pending','waiting_reset')",
            params![id, Utc::now().timestamp()],
        )?;
        Ok(n == 1)
    }

    /// Rows left in `queueing` longer than `older_than_secs` mean the tool stopped
    /// while `codex queue` was running. Whether the message was queued is unknown,
    /// so they become `unknown` and are never retried automatically.
    pub fn recover_interrupted(&self, older_than_secs: i64) -> Result<usize> {
        let now = Utc::now().timestamp();
        let n = self.conn.execute(
            "UPDATE schedules SET state='unknown',
               last_error='interrupted while queueing; it may or may not have been queued. Not retried: check the chat in Codex.',
               updated_at=?1
             WHERE state='queueing' AND updated_at < ?2",
            params![now, now - older_than_secs],
        )?;
        Ok(n)
    }

    pub fn finish(
        &self,
        id: &str,
        state: ScheduleState,
        error: Option<&str>,
        queue_item_id: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE schedules SET state=?2, last_error=?3, queue_item_id=?4, updated_at=?5 WHERE id=?1",
            params![id, state.as_str(), error, queue_item_id, Utc::now().timestamp()],
        )?;
        Ok(())
    }

    pub fn cancel(&self, id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE schedules SET state='canceled', updated_at=?2 WHERE id=?1 AND state IN ('pending','waiting_reset')",
            params![id, Utc::now().timestamp()],
        )?;
        Ok(n > 0)
    }

    /// Threads with a live (pending/waiting/queueing/queued) schedule.
    pub fn scheduled_threads(&self) -> Result<HashMap<String, Option<DateTime<Utc>>>> {
        let mut stmt = self.conn.prepare(
            "SELECT thread_id, MAX(fire_at) FROM schedules
             WHERE state IN ('pending','waiting_reset','queueing','queued')
             GROUP BY thread_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?.map(dt),
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
    }

    pub fn insert_run(&self, r: &Run) -> Result<()> {
        self.conn.execute(
            "INSERT INTO runs (id, schedule_id, started_at, finished_at, outcome, detail, queue_item_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                r.id,
                r.schedule_id,
                ts(r.started_at),
                r.finished_at.map(ts),
                r.outcome,
                r.detail,
                r.queue_item_id,
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FireKind, ScheduleState};
    use chrono::Utc;

    fn sample(id: &str) -> Schedule {
        Schedule {
            id: id.into(),
            thread_id: "thread-1".into(),
            message: "hello".into(),
            fire_kind: FireKind::AfterReset,
            fire_at: None,
            state: ScheduleState::Pending,
            attempts: 0,
            last_error: None,
            queue_item_id: None,
            wake_at: None,
            wake_registered: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn round_trips_schedule_and_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        store.add(&sample("s1")).unwrap();
        let got = store.list().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].thread_id, "thread-1");
        assert_eq!(got[0].fire_kind, FireKind::AfterReset);
        store
            .finish("s1", ScheduleState::Queued, None, Some("q1"))
            .unwrap();
        assert_eq!(store.list().unwrap()[0].queue_item_id.as_deref(), Some("q1"));
        let run = Run {
            id: "r1".into(),
            schedule_id: "s1".into(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
            outcome: "queued".into(),
            detail: None,
            queue_item_id: Some("q1".into()),
        };
        store.insert_run(&run).unwrap();
    }

    #[test]
    fn only_one_claim_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let a = Store::open_at(&path).unwrap();
        let b = Store::open_at(&path).unwrap();
        a.add(&sample("s1")).unwrap();
        assert!(a.claim("s1").unwrap());
        assert!(!b.claim("s1").unwrap(), "a second process must not claim it");
        assert!(!a.cancel("s1").unwrap(), "a claimed schedule is not cancellable");
    }

    #[test]
    fn canceled_schedule_cannot_be_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        store.add(&sample("s1")).unwrap();
        assert!(store.cancel("s1").unwrap());
        assert!(!store.claim("s1").unwrap());
    }

    #[test]
    fn recovers_only_stale_queueing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        let mut stale = sample("stale");
        stale.state = ScheduleState::Queueing;
        stale.updated_at = Utc::now() - chrono::Duration::minutes(10);
        store.add(&stale).unwrap();
        let mut live = sample("live");
        live.state = ScheduleState::Queueing;
        store.add(&live).unwrap();

        assert_eq!(store.recover_interrupted(300).unwrap(), 1);
        let states: HashMap<_, _> = store
            .list()
            .unwrap()
            .into_iter()
            .map(|s| (s.id, s.state))
            .collect();
        assert_eq!(states["stale"], ScheduleState::Unknown);
        assert_eq!(states["live"], ScheduleState::Queueing);
    }
}
