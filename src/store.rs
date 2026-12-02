use crate::attach::Attachment;
use crate::model::{FireKind, NewSession, RecentSessionRun, Run, Schedule, ScheduleState};
use crate::paths;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct ClaimedSession {
    pub attachments: Vec<Attachment>,
    pub title: Option<String>,
}

pub struct Store {
    conn: Connection,
    path: PathBuf,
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
        // Deleted image blobs should not linger in freed database pages. This is
        // best-effort (a WAL/backup can still hold older copies).
        conn.pragma_update(None, "secure_delete", "ON").ok();
        // Two processes (e.g. a `run` loop and a `run --once`) may share the
        // database; wait for a lock instead of failing immediately.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let store = Self {
            conn,
            path: path.to_owned(),
        };
        store.init()?;
        Ok(store)
    }

    pub fn reopen(&self) -> Result<Self> {
        Self::open_at(&self.path)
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
            CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            -- Files and images sent with a schedule (see attach.rs). An image's data is
            -- dropped once the schedule is sent or canceled; the row records what was attached.
            CREATE TABLE IF NOT EXISTS attachments (
                schedule_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                path TEXT,
                mime TEXT,
                data BLOB,
                PRIMARY KEY (schedule_id, position)
            );
            "#,
        )?;
        self.migrate()?;
        Ok(())
    }

    /// Add columns introduced after the first schema. Each step is idempotent.
    fn migrate(&self) -> Result<()> {
        // Lookups by schedule use the primary key's index. An earlier build made
        // a separate index on schedule_id that duplicated it unused.
        self.conn.execute("DROP INDEX IF EXISTS attachments_schedule", [])?;
        let has_keep_awake: bool = self
            .conn
            .prepare("SELECT 1 FROM pragma_table_info('schedules') WHERE name='keep_awake'")?
            .exists([])?;
        self.conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES ('stagger_minutes', '2')",
            [],
        )?;
        let has_stagger_at: bool = self
            .conn
            .prepare("SELECT 1 FROM pragma_table_info('schedules') WHERE name='stagger_at'")?
            .exists([])?;
        if !has_stagger_at {
            self.conn.execute_batch(
                "ALTER TABLE schedules ADD COLUMN stagger_at INTEGER;",
            )?;
        }
        if !has_keep_awake {
            // Early builds stored the keep-awake opt-in in `wake_registered`, which is
            // reserved for a future OS wake event. Move it to its own column.
            self.conn.execute_batch(
                "BEGIN;
                 ALTER TABLE schedules ADD COLUMN keep_awake INTEGER NOT NULL DEFAULT 0;
                 UPDATE schedules SET keep_awake = wake_registered, wake_registered = 0;
                 COMMIT;",
            )?;
        }
        // Serialize column checks with the ALTERs when multiple schedulers open this DB.
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        for (table, column, declaration) in [
            ("schedules", "new_session_json", "TEXT"),
            ("schedules", "reset_epoch", "INTEGER"),
            ("schedules", "last_reset_epoch", "INTEGER"),
            ("runs", "created_thread_id", "TEXT"),
            ("runs", "session_title", "TEXT"),
            ("runs", "session_workspace", "TEXT"),
            ("runs", "session_transport", "TEXT"),
            ("runs", "dismissed_in_panel", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            let exists = tx
                .prepare(&format!(
                    "SELECT 1 FROM pragma_table_info('{table}') WHERE name=?1"
                ))?
                .exists([column])?;
            if !exists {
                tx.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {declaration};"
                ))?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn add(&self, s: &Schedule) -> Result<()> {
        self.conn.execute(
            "INSERT INTO schedules (id, thread_id, message, fire_kind, fire_at, state, attempts,
             last_error, queue_item_id, wake_at, wake_registered, created_at, updated_at, keep_awake, stagger_at, new_session_json, reset_epoch, last_reset_epoch)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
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
                s.keep_awake as i64,
                s.stagger_at.map(ts),
                s.new_session.as_ref().map(serde_json::to_string).transpose()?,
                s.reset_epoch,
                s.last_reset_epoch,
            ],
        )?;
        Ok(())
    }

    fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
        Ok(Schedule {
            id: r.get(0)?,
            thread_id: r.get(1)?,
            new_session: r
                .get::<_, Option<String>>(15)?
                .map(|json| {
                    NewSession::from_saved_json(&json).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            15,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })
                })
                .transpose()?,
            reset_epoch: r.get(16)?,
            last_reset_epoch: r.get(17)?,
            message: r.get(2)?,
            fire_kind: FireKind::parse(&r.get::<_, String>(3)?).unwrap_or(FireKind::AfterReset),
            fire_at: r.get::<_, Option<i64>>(4)?.map(dt),
            stagger_at: r.get::<_, Option<i64>>(14)?.map(dt),
            state: ScheduleState::parse(&r.get::<_, String>(5)?).unwrap_or(ScheduleState::Unknown),
            attempts: r.get(6)?,
            last_error: r.get(7)?,
            queue_item_id: r.get(8)?,
            wake_at: r.get::<_, Option<i64>>(9)?.map(dt),
            wake_registered: r.get::<_, i64>(10)? != 0,
            created_at: dt(r.get(11)?),
            updated_at: dt(r.get(12)?),
            keep_awake: r.get::<_, i64>(13)? != 0,
        })
    }

    /// Add a schedule and its attachments in one transaction, so the scheduler never
    /// sees the schedule without them.
    pub fn add_with(&self, s: &Schedule, attachments: &[Attachment]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        self.add(s)?;
        self.insert_attachments(&s.id, attachments)?;
        tx.commit()?;
        Ok(())
    }

    fn insert_attachments(&self, schedule_id: &str, attachments: &[Attachment]) -> Result<()> {
        let id = schedule_id;
        for (i, a) in attachments.iter().enumerate() {
            match a {
                Attachment::File { name, path } => self.conn.execute(
                    "INSERT INTO attachments (schedule_id, position, kind, name, path) VALUES (?1,?2,'file',?3,?4)",
                    params![id, i as i64, name, path],
                )?,
                Attachment::Mcp(reference) => self.conn.execute(
                    "INSERT INTO attachments (schedule_id, position, kind, name, path) VALUES (?1,?2,'mcp',?3,?4)",
                    params![id, i as i64, reference.name(), serde_json::to_string(reference)?],
                )?,
                Attachment::Skill { name, path } => self.conn.execute(
                    "INSERT INTO attachments (schedule_id, position, kind, name, path) VALUES (?1,?2,'skill',?3,?4)",
                    params![id, i as i64, name, path],
                )?,
                Attachment::Image { name, mime, data } => self.conn.execute(
                    "INSERT INTO attachments (schedule_id, position, kind, name, mime, data) VALUES (?1,?2,'image',?3,?4,?5)",
                    params![id, i as i64, name, mime, data],
                )?,
                Attachment::Unknown { kind, name } => self.conn.execute(
                    "INSERT INTO attachments (schedule_id, position, kind, name) VALUES (?1,?2,?3,?4)",
                    params![id, i as i64, kind, name],
                )?,
            };
        }
        Ok(())
    }

    /// `update_pending`, and replace the schedule's attachments, in one transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn update_pending_with(
        &self,
        id: &str,
        thread_id: &str,
        message: &str,
        fire_kind: FireKind,
        fire_at: Option<DateTime<Utc>>,
        keep_awake: bool,
        attachments: &[Attachment],
    ) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        if !self.update_pending(id, thread_id, message, fire_kind, fire_at, keep_awake)? {
            return Ok(false);
        }
        self.conn.execute("DELETE FROM attachments WHERE schedule_id=?1", params![id])?;
        self.insert_attachments(id, attachments)?;
        tx.commit()?;
        Ok(true)
    }

    /// A schedule's attachments in order. An image whose data was dropped (sent or
    /// canceled) comes back with empty `data`.
    pub fn save_pending(&self, s: &Schedule, attachments: &[Attachment]) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        if !self.update_pending(
            &s.id,
            &s.thread_id,
            &s.message,
            s.fire_kind,
            s.fire_at,
            s.keep_awake,
        )? {
            return Ok(false);
        }
        let repeat = s.new_session.as_ref().is_some_and(|n| n.every_reset);
        let policy = s
            .new_session
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        tx.execute(
            "UPDATE schedules SET
                fire_at=CASE WHEN fire_kind='after_reset' AND
                    COALESCE(json_extract(new_session_json,'$.every_reset'),0) != ?3 THEN NULL ELSE fire_at END,
                reset_epoch=CASE WHEN ?3 THEN reset_epoch ELSE NULL END,
                new_session_json=?2 WHERE id=?1",
            params![s.id, policy, repeat as i64],
        )?;
        tx.execute("DELETE FROM attachments WHERE schedule_id=?1", [&s.id])?;
        self.insert_attachments(&s.id, attachments)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn attachments(&self, id: &str) -> Result<Vec<Attachment>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, name, path, mime, data FROM attachments WHERE schedule_id=?1 ORDER BY position",
        )?;
        let rows = stmt.query_map(params![id], |r| {
            let kind: String = r.get(0)?;
            let name: String = r.get(1)?;
            Ok(match kind.as_str() {
                "image" => Attachment::Image {
                    name,
                    mime: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    data: r.get::<_, Option<Vec<u8>>>(4)?.unwrap_or_default(),
                },
                "mcp" => {
                    let data: String = r.get(2)?;
                    Attachment::Mcp(serde_json::from_str(&data).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })?)
                }
                "skill" => Attachment::Skill {
                    name,
                    path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                },
                "file" => Attachment::File {
                    name,
                    path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                },
                // A newer writer added an attachment type this build doesn't know.
                // Preserve it rather than misreading it as a file.
                _ => Attachment::Unknown { kind, name },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Drop one schedule's image data (sent, failed, unknown, refused or
    /// canceled). The row and its metadata stay so `list` can still show what was
    /// attached; the blob is not needed after delivery.
    fn drop_image_data(&self, schedule_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE attachments SET data=NULL WHERE schedule_id=?1 AND data IS NOT NULL",
            params![schedule_id],
        )?;
        Ok(())
    }

    const COLS: &'static str = "id, thread_id, message, fire_kind, fire_at, state, attempts, last_error, queue_item_id, wake_at, wake_registered, created_at, updated_at, keep_awake, stagger_at, new_session_json, reset_epoch, last_reset_epoch";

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

    pub fn set_fire_at(&self, schedule: &Schedule, fire_at: DateTime<Utc>) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE schedules SET fire_at=?2, stagger_at=NULL, state='waiting_reset', updated_at=?3
             WHERE id=?1 AND state IN ('pending','waiting_reset') AND fire_kind='after_reset'
               AND fire_at IS ?4 AND COALESCE(json_extract(new_session_json,'$.every_reset'),0)=0",
            params![
                schedule.id,
                ts(fire_at),
                Utc::now().timestamp(),
                schedule.fire_at.map(ts)
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn set_reset_gate(&self, id: &str, epoch: i64, at: DateTime<Utc>) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE schedules SET reset_epoch=?2, fire_at=?3, stagger_at=NULL, state='waiting_reset', updated_at=?4
             WHERE id=?1 AND state IN ('pending','waiting_reset') AND json_extract(new_session_json,'$.every_reset') = 1
               AND (reset_epoch IS NULL OR reset_epoch < ?2) AND (last_reset_epoch IS NULL OR last_reset_epoch < ?2)",
            params![id, epoch, ts(at), Utc::now().timestamp()],
        )?;
        Ok(n == 1)
    }

    pub fn claim_new(&self, schedule: &Schedule, run_id: &str) -> Result<Option<ClaimedSession>> {
        let tx = rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let now = Utc::now().timestamp();
        let target = schedule
            .new_session
            .as_ref()
            .context("new session target required")?;
        let policy = tx
            .query_row(
                "SELECT new_session_json FROM schedules WHERE id=?1",
                [&schedule.id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let Some(policy) = policy else {
            return Ok(None);
        };
        // Compare the decoded policies, including historical Goal fields. Keep the
        // exact SQLite value in the claim predicate so equivalent old JSON is valid.
        if &NewSession::from_saved_json(&policy)? != target {
            return Ok(None);
        }
        let changed = tx.execute(
            "UPDATE schedules SET state='running', attempts=attempts+1, updated_at=?2,
                    last_reset_epoch=COALESCE(reset_epoch, last_reset_epoch)
             WHERE id=?1 AND state IN ('pending','waiting_reset') AND fire_at IS NOT NULL
               AND fire_at<=?2 AND (stagger_at IS NULL OR stagger_at<=?2)
               AND (COALESCE(json_extract(new_session_json,'$.every_reset'),0)=0 OR reset_epoch IS NOT NULL)
               AND reset_epoch IS ?3 AND (reset_epoch IS NULL OR last_reset_epoch IS NULL OR reset_epoch>last_reset_epoch)
               AND new_session_json=?4 AND message=?5 AND fire_at IS ?6",
            params![schedule.id, now, schedule.reset_epoch, policy, schedule.message, schedule.fire_at.map(ts)],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }
        let attachments = self.attachments(&schedule.id)?;
        let title = target.title_at(dt(now).with_timezone(&chrono::Local).date_naive());
        tx.execute(
            "INSERT INTO runs(id,schedule_id,started_at,outcome,session_title,session_workspace)
             VALUES(?1,?2,?3,'running',?4,?5)",
            params![run_id, schedule.id, now, title, target.workspace_label()],
        )?;
        tx.commit()?;
        Ok(Some(ClaimedSession { attachments, title }))
    }

    pub fn check_run_ownership(&self, run_id: &str) -> Result<()> {
        let running = self
            .conn
            .prepare("SELECT 1 FROM runs WHERE id=?1 AND outcome='running'")?
            .exists([run_id])?;
        if !running {
            anyhow::bail!("The scheduled run no longer owns the attempt.");
        }
        Ok(())
    }

    pub fn record_new_thread(&self, run_id: &str, thread_id: &str, transport: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE runs SET created_thread_id=?2, session_transport=?3 WHERE id=?1 AND outcome='running'",
            params![run_id, thread_id, transport],
        )?;
        if changed != 1 {
            anyhow::bail!("The scheduled run no longer owns the attempt.");
        }
        Ok(())
    }

    pub fn finish_new(
        &self,
        schedule: &Schedule,
        run_id: &str,
        state: ScheduleState,
        detail: Option<&str>,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let now = Utc::now().timestamp();
        let changed = tx.execute(
            "UPDATE runs SET outcome=?2, detail=?3, finished_at=?4 WHERE id=?1 AND outcome='running'",
            params![run_id, state.as_str(), detail, now],
        )?;
        if changed == 1 {
            let repeat = schedule.new_session.as_ref().is_some_and(|s| s.every_reset);
            if repeat && state == ScheduleState::Completed {
                tx.execute(
                    "UPDATE schedules SET state='pending', reset_epoch=NULL, fire_at=NULL, stagger_at=NULL,
                        last_error=NULL, updated_at=?2 WHERE id=?1 AND state='running'",
                    params![schedule.id, now],
                )?;
            } else {
                tx.execute(
                    "UPDATE schedules SET state=?2,last_error=?3,updated_at=?4 WHERE id=?1 AND state='running'",
                    params![schedule.id, state.as_str(), detail, now],
                )?;
                if !repeat {
                    self.drop_image_data(&schedule.id)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn recover_new_runs(&self, older_than_secs: i64) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let now = Utc::now().timestamp();
        let cutoff = now - older_than_secs;
        let detail =
            "The scheduler stopped during the new session. Check Codex before scheduling it again.";
        let changed = tx.execute(
            "UPDATE schedules SET state='unknown',last_error=?3,updated_at=?2
             WHERE state='running' AND updated_at<?1",
            params![cutoff, now, detail],
        )?;
        tx.execute(
            "UPDATE runs SET outcome='unknown',detail=?3,finished_at=?2
             WHERE outcome='running' AND started_at<?1",
            params![cutoff, now, detail],
        )?;
        tx.execute(
            "UPDATE attachments SET data=NULL WHERE data IS NOT NULL AND schedule_id IN (
                 SELECT id FROM schedules WHERE state='unknown' AND last_error=?1
                   AND COALESCE(json_extract(new_session_json, '$.every_reset'),0)=0)",
            [detail],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    /// Atomically claim a schedule for insertion. Returns `true` only for the one
    /// caller that moved it from `pending`/`waiting_reset` to `queueing`; any other
    /// process (or a canceled schedule) gets `false` and must not queue it.
    pub fn claim_due(&self, schedule: &Schedule) -> Result<bool> {
        let now = Utc::now().timestamp();
        let changed = self.conn.execute(
            "UPDATE schedules SET state='queueing', attempts=attempts+1, updated_at=?2
             WHERE id=?1 AND new_session_json IS NULL AND state IN ('pending','waiting_reset')
               AND thread_id=?3 AND message=?4 AND fire_kind=?5 AND fire_at IS ?6
               AND fire_at<=?2 AND (stagger_at IS NULL OR stagger_at<=?2)",
            params![
                schedule.id,
                now,
                schedule.thread_id,
                schedule.message,
                schedule.fire_kind.as_str(),
                schedule.fire_at.map(ts)
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn renew_queue_claim(&self, id: &str) -> Result<bool> {
        let renewed = self.conn.execute(
            "UPDATE schedules SET updated_at=?2 WHERE id=?1 AND state='queueing'",
            params![id, Utc::now().timestamp()],
        )?;
        Ok(renewed == 1)
    }

    #[cfg(test)]
    fn claim(&self, id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE schedules SET state='queueing', attempts=attempts+1, updated_at=?2
             WHERE id=?1 AND new_session_json IS NULL AND state IN ('pending','waiting_reset')",
            params![id, Utc::now().timestamp()],
        )?;
        Ok(n == 1)
    }

    /// Rows left in `queueing` longer than `older_than_secs` mean the tool stopped
    /// while `codex queue` was running. Whether the message was queued is unknown,
    /// so they become `unknown` and are never retried automatically.
    pub fn recover_interrupted(&self, older_than_secs: i64) -> Result<usize> {
        let now = Utc::now().timestamp();
        let old = now - older_than_secs;
        let ids: Vec<String> = self
            .conn
            .prepare("SELECT id FROM schedules WHERE state='queueing' AND updated_at < ?1")?
            .query_map(params![old], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let n = self.conn.execute(
            "UPDATE schedules SET state='unknown',
               last_error='interrupted while queueing; it may or may not have been queued. Not retried: check the chat in Codex.',
               updated_at=?1
             WHERE state='queueing' AND updated_at < ?2",
            params![now, old],
        )?;
        for id in ids {
            self.drop_image_data(&id)?;
        }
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
        self.drop_image_data(id)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        let v = self
            .conn
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0));
        match v {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn stagger_minutes(&self) -> Result<i64> {
        let v = self.setting("stagger_minutes")?.unwrap_or_else(|| "2".into());
        Ok(v.parse::<i64>().unwrap_or(2).clamp(0, 60))
    }

    pub fn set_stagger_minutes(&self, n: i64) -> Result<()> {
        self.set_setting("stagger_minutes", &n.clamp(0, 60).to_string())
    }

    /// The most recent stagger reference point: the latest slot already assigned
    /// to a waiting schedule, or the latest insertion within the last
    /// `window_secs`. Returns its time and chat, so a newly due schedule for a
    /// different chat is spaced after it, and one for the same chat isn't.
    pub fn stagger_anchor(&self, window_secs: i64) -> Result<Option<(DateTime<Utc>, String)>> {
        let since = Utc::now().timestamp() - window_secs;
        let row = self.conn.query_row(
            "SELECT t, target FROM (
               SELECT stagger_at AS t, CASE WHEN new_session_json IS NULL THEN thread_id ELSE id END AS target
                 FROM schedules
                 WHERE state IN ('pending','waiting_reset') AND stagger_at IS NOT NULL
                   AND stagger_at >= ?1
               UNION ALL
               SELECT updated_at AS t, thread_id FROM schedules
                 WHERE state = 'queued' AND updated_at >= ?1
               UNION ALL
               SELECT r.started_at AS t, r.schedule_id FROM runs r
                 JOIN schedules s ON s.id=r.schedule_id
                 WHERE s.new_session_json IS NOT NULL AND r.started_at >= ?1
             ) ORDER BY t DESC LIMIT 1",
            params![since],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        );
        match row {
            Ok((t, thread)) => Ok(Some((dt(t), thread))),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn set_stagger_at(&self, id: &str, at: Option<DateTime<Utc>>) -> Result<()> {
        self.conn.execute(
            "UPDATE schedules SET stagger_at=?2, updated_at=?3 WHERE id=?1 AND state IN ('pending','waiting_reset')",
            params![id, at.map(ts), Utc::now().timestamp()],
        )?;
        Ok(())
    }

    /// Modify a schedule only while it is still pending or waiting for a reset.
    /// Queued/terminal rows are never rewritten.
    pub fn update_pending(
        &self,
        id: &str,
        thread_id: &str,
        message: &str,
        fire_kind: FireKind,
        fire_at: Option<DateTime<Utc>>,
        keep_awake: bool,
    ) -> Result<bool> {
        // An after-reset schedule that stays after-reset keeps its pinned fire time:
        // right after a reset the live limits already point to the next window, so
        // letting the scheduler recompute it would push the send back by a window.
        let n = self.conn.execute(
            "UPDATE schedules
             SET thread_id=?2, message=?3, fire_kind=?4,
                 fire_at=CASE WHEN ?4='after_reset' AND fire_kind='after_reset' THEN fire_at ELSE ?5 END,
                 state='pending',
                 keep_awake=?6, stagger_at=NULL, attempts=0, last_error=NULL,
                 queue_item_id=NULL, updated_at=?7
             WHERE id=?1 AND state IN ('pending','waiting_reset')",
            params![
                id,
                thread_id,
                message,
                fire_kind.as_str(),
                fire_at.map(ts),
                keep_awake as i64,
                Utc::now().timestamp(),
            ],
        )?;
        Ok(n > 0)
    }

    pub fn cancel(&self, id: &str) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let n = tx.execute(
            "UPDATE schedules SET state='canceled', updated_at=?2 WHERE id=?1 AND
             (state IN ('pending','waiting_reset') OR
               (state IN ('running','failed','refused','unknown') AND json_extract(new_session_json,'$.every_reset')=1))",
            params![id, Utc::now().timestamp()],
        )?;
        if n > 0 {
            self.drop_image_data(id)?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    /// Until when a keep-awake assertion is needed: the latest fire time of a
    /// waiting opt-in schedule plus `wait_grace_secs`, or `queued_grace_secs` after
    /// an opt-in schedule was queued (so Codex has time to pick the item up; while
    /// the turn runs, Codex's own "keep awake while running" setting takes over).
    pub fn keep_awake_until(
        &self,
        wait_grace_secs: i64,
        queued_grace_secs: i64,
    ) -> Result<Option<DateTime<Utc>>> {
        let now = Utc::now().timestamp();
        let v: Option<i64> = self.conn.query_row(
            "SELECT MAX(t) FROM (
               SELECT updated_at + ?4 AS t FROM schedules WHERE keep_awake=1 AND state='running'
               UNION ALL
               SELECT fire_at + ?1 AS t FROM schedules
                 WHERE keep_awake = 1 AND state IN ('pending','waiting_reset','queueing')
                   AND fire_at IS NOT NULL
               UNION ALL
               SELECT updated_at + ?2 AS t FROM schedules
                 WHERE keep_awake = 1 AND state = 'queued' AND updated_at + ?2 > ?3
             )",
            params![
                wait_grace_secs,
                queued_grace_secs,
                now,
                crate::scheduler::STALE_NEW_RUN_SECS
            ],
            |r| r.get(0),
        )?;
        Ok(v.map(dt))
    }

    /// Finished new-session receipts for the panel. CLI logs retain their full history.
    pub fn recent_sessions(&self) -> Result<Vec<RecentSessionRun>> {
        let cutoff = Utc::now().timestamp() - 24 * 60 * 60;
        let mut stmt = self.conn.prepare(
            "SELECT r.id,r.outcome,r.finished_at,r.session_title,r.session_workspace,
                    r.session_transport,r.detail,r.started_at,s.new_session_json
             FROM runs r JOIN schedules s ON s.id=r.schedule_id
             WHERE (s.new_session_json IS NOT NULL OR r.session_workspace IS NOT NULL OR r.created_thread_id IS NOT NULL)
               AND r.dismissed_in_panel=0
               AND r.outcome IN ('completed','failed','refused','unknown') AND r.finished_at>=?1
             ORDER BY r.finished_at DESC,r.rowid DESC LIMIT 5",
        )?;
        let rows = stmt.query_map([cutoff], |row| {
            let mut title: Option<String> = row.get(3)?;
            let mut workspace: Option<String> = row.get(4)?;
            if workspace.is_none() {
                // Older builds did not take a snapshot. A current run with a
                // workspace and no title is genuinely untitled.
                let fallback = row.get::<_, Option<String>>(8)?
                    .and_then(|json| NewSession::from_saved_json(&json).ok());
                if let Some(target) = fallback {
                    let started = dt(row.get(7)?).with_timezone(&chrono::Local).date_naive();
                    title = title.or_else(|| target.title_at(started));
                    workspace = target.workspace_label();
                }
            }
            Ok(RecentSessionRun {
                id: row.get(0)?,
                outcome: row.get(1)?,
                finished_at: dt(row.get(2)?),
                title,
                workspace,
                transport: row.get(5)?,
                detail: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn clear_recent_sessions(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET dismissed_in_panel=1
             WHERE outcome IN ('completed','failed','refused','unknown')
               AND (session_workspace IS NOT NULL OR created_thread_id IS NOT NULL OR schedule_id IN (
                   SELECT id FROM schedules WHERE new_session_json IS NOT NULL))",
            [],
        )?;
        Ok(())
    }

    /// Recent insertion records, newest first.
    pub fn runs(&self, limit: i64) -> Result<Vec<Run>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, schedule_id, started_at, finished_at, outcome, detail, queue_item_id, created_thread_id, session_transport
             FROM runs ORDER BY started_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit.clamp(1, 500)], |r| {
            Ok(Run {
                id: r.get(0)?,
                schedule_id: r.get(1)?,
                started_at: dt(r.get(2)?),
                finished_at: r.get::<_, Option<i64>>(3)?.map(dt),
                outcome: r.get(4)?,
                detail: r.get(5)?,
                queue_item_id: r.get(6)?,
                created_thread_id: r.get(7)?,
                session_transport: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Threads with a live (pending/waiting/queueing/queued) schedule.
    pub fn scheduled_threads(&self) -> Result<HashMap<String, Option<DateTime<Utc>>>> {
        let mut stmt = self.conn.prepare(
            "SELECT thread_id, MAX(fire_at) FROM schedules
             WHERE state IN ('pending','waiting_reset','queueing','queued') AND new_session_json IS NULL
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
            "INSERT INTO runs (id, schedule_id, started_at, finished_at, outcome, detail, queue_item_id, created_thread_id, session_transport)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                r.id,
                r.schedule_id,
                ts(r.started_at),
                r.finished_at.map(ts),
                r.outcome,
                r.detail,
                r.queue_item_id,
                r.created_thread_id,
                r.session_transport,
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

    pub(super) fn sample(id: &str) -> Schedule {
        Schedule {
            id: id.into(),
            thread_id: "thread-1".into(),
            new_session: None,
            reset_epoch: None,
            last_reset_epoch: None,
            message: "hello".into(),
            fire_kind: FireKind::AfterReset,
            fire_at: None,
            stagger_at: None,
            state: ScheduleState::Pending,
            attempts: 0,
            last_error: None,
            queue_item_id: None,
            wake_at: None,
            wake_registered: false,
            keep_awake: false,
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
            created_thread_id: None,
            session_transport: None,
            outcome: "queued".into(),
            detail: None,
            queue_item_id: Some("q1".into()),
        };
        store.insert_run(&run).unwrap();
    }

    #[test]
    fn pending_update_rewrites_fields_and_stops_after_claim() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        store.add(&sample("s1")).unwrap();
        let when = Utc::now() + chrono::Duration::minutes(30);
        assert!(store
            .update_pending(
                "s1",
                "thread-2",
                "updated",
                FireKind::Absolute,
                Some(when),
                true,
            )
            .unwrap());
        let s = store.list().unwrap().remove(0);
        assert_eq!(s.thread_id, "thread-2");
        assert_eq!(s.message, "updated");
        assert_eq!(s.fire_kind, FireKind::Absolute);
        assert_eq!(s.fire_at.unwrap().timestamp(), when.timestamp());
        assert!(s.keep_awake);
        assert_eq!(s.state, ScheduleState::Pending);
        assert!(store.claim("s1").unwrap());
        assert!(!store
            .update_pending("s1", "thread-3", "late", FireKind::AfterReset, None, false)
            .unwrap());
    }

    #[test]
    fn editing_an_after_reset_schedule_keeps_its_pinned_time() {
        // Right after a reset the live limits already point to the next window, so
        // an edit that cleared fire_at would push the send back by a whole window.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        store.add(&sample("s1")).unwrap();
        let pinned = Utc::now() + chrono::Duration::minutes(1);
        store
            .set_fire_at(
                &store
                    .list()
                    .unwrap()
                    .into_iter()
                    .find(|s| s.id == "s1")
                    .unwrap(),
                pinned,
            )
            .unwrap();
        // Still after-reset, new text: the pinned time stays.
        assert!(store
            .update_pending("s1", "thread-1", "edited", FireKind::AfterReset, None, false)
            .unwrap());
        let s = store.list().unwrap().remove(0);
        assert_eq!(s.message, "edited");
        assert_eq!(s.fire_at.map(|t| t.timestamp()), Some(pinned.timestamp()));
        // Switched to a fixed time: that time replaces it.
        let at = Utc::now() + chrono::Duration::hours(3);
        assert!(store
            .update_pending("s1", "thread-1", "edited", FireKind::Absolute, Some(at), false)
            .unwrap());
        assert_eq!(store.list().unwrap()[0].fire_at.map(|t| t.timestamp()), Some(at.timestamp()));
        // Back to after-reset from a fixed time: no pinned reset yet, the scheduler sets one.
        assert!(store
            .update_pending("s1", "thread-1", "edited", FireKind::AfterReset, None, false)
            .unwrap());
        assert!(store.list().unwrap()[0].fire_at.is_none());
    }

    #[test]
    fn attachments_are_saved_with_the_schedule_and_images_dropped_when_done() {
        use crate::attach::Attachment;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        let file = Attachment::File { name: "a.txt".into(), path: "/x/a.txt".into() };
        let img = Attachment::Image { name: "s.png".into(), mime: "image/png".into(), data: vec![1, 2, 3] };
        store.add_with(&sample("s1"), &[file.clone(), img.clone()]).unwrap();
        store.add(&sample("s2")).unwrap();
        assert_eq!(store.attachments("s1").unwrap(), vec![file.clone(), img]);
        assert!(store.attachments("s2").unwrap().is_empty());
        // Sent: the image data goes, the record of what was attached stays.
        store.finish("s1", ScheduleState::Queued, None, Some("q1")).unwrap();
        let after = store.attachments("s1").unwrap();
        assert_eq!(after[0], file);
        assert!(matches!(&after[1], Attachment::Image { name, data, .. } if name == "s.png" && data.is_empty()));
        // Canceled: the same.
        let img2 = Attachment::Image { name: "t.png".into(), mime: "image/png".into(), data: vec![9] };
        store.add_with(&sample("s3"), &[img2]).unwrap();
        assert!(store.cancel("s3").unwrap());
        assert!(matches!(&store.attachments("s3").unwrap()[0], Attachment::Image { data, .. } if data.is_empty()));
    }

    #[test]
    fn editing_replaces_attachments_together_with_the_schedule() {
        use crate::attach::Attachment;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        let a = Attachment::File { name: "a.txt".into(), path: "/x/a.txt".into() };
        let b = Attachment::Image { name: "b.png".into(), mime: "image/png".into(), data: vec![7] };
        store.add_with(&sample("s1"), &[a.clone()]).unwrap();
        assert!(store
            .update_pending_with("s1", "thread-1", "edited", FireKind::AfterReset, None, false, &[b.clone(), a.clone()])
            .unwrap());
        assert_eq!(store.attachments("s1").unwrap(), vec![b, a.clone()]);
        assert_eq!(store.list().unwrap()[0].message, "edited");
        // A schedule that can no longer be edited keeps its attachments as they were.
        assert!(store.claim("s1").unwrap());
        assert!(!store
            .update_pending_with("s1", "thread-1", "late", FireKind::AfterReset, None, false, &[])
            .unwrap());
        assert_eq!(store.attachments("s1").unwrap().len(), 2);
    }

    #[test]
    fn unknown_attachment_kind_is_preserved_not_read_as_a_file() {
        use crate::attach::Attachment;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        store.add(&sample("u1")).unwrap();
        store.conn.execute(
            "INSERT INTO attachments (schedule_id, position, kind, name) VALUES ('u1', 0, 'future', 'x')",
            [],
        ).unwrap();
        let got = store.attachments("u1").unwrap();
        assert!(matches!(&got[0], Attachment::Unknown { kind, name } if kind == "future" && name == "x"));
    }

    #[test]
    fn an_old_reset_lookup_cannot_replace_a_fixed_time() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        let s = sample("edited");
        store.add(&s).unwrap();
        let stale = store.active().unwrap().pop().unwrap();
        let fixed = dt(Utc::now().timestamp() + 120);
        store
            .update_pending(
                &s.id,
                &s.thread_id,
                &s.message,
                FireKind::Absolute,
                Some(fixed),
                false,
            )
            .unwrap();
        assert!(!store
            .set_fire_at(&stale, fixed + chrono::Duration::minutes(10))
            .unwrap());
        assert_eq!(store.active().unwrap()[0].fire_at, Some(fixed));
    }

    #[test]
    fn existing_claim_rejects_a_stale_edited_target() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("schedules.sqlite");
        let store = Store::open_at(&path).unwrap();
        let mut s = sample("edited");
        s.fire_kind = FireKind::Absolute;
        s.fire_at = Some(Utc::now() - chrono::Duration::minutes(1));
        store.add(&s).unwrap();
        let stale = store.active().unwrap().pop().unwrap();
        let current = Store::open_at(&path).unwrap();
        current
            .update_pending(
                &s.id,
                "another-thread",
                "changed",
                s.fire_kind,
                s.fire_at,
                false,
            )
            .unwrap();
        assert!(!store.claim_due(&stale).unwrap());
        assert!(store
            .claim_due(&current.active().unwrap().pop().unwrap())
            .unwrap());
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

    #[test]
    fn migrates_keep_awake_out_of_wake_registered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            // Old schema: no keep_awake column; opt-in stored in wake_registered.
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE schedules (id TEXT PRIMARY KEY, thread_id TEXT NOT NULL,
                   message TEXT NOT NULL, fire_kind TEXT NOT NULL, fire_at INTEGER,
                   state TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT,
                   queue_item_id TEXT, wake_at INTEGER,
                   wake_registered INTEGER NOT NULL DEFAULT 0,
                   created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 INSERT INTO schedules VALUES ('old','t','m','absolute',NULL,'pending',0,NULL,NULL,NULL,1,0,0);",
            )
            .unwrap();
        }
        let store = Store::open_at(&path).unwrap();
        let s = &store.list().unwrap()[0];
        assert!(s.keep_awake);
        assert!(!s.wake_registered);
        // Reopening is a no-op.
        drop(store);
        assert!(Store::open_at(&path).unwrap().list().unwrap()[0].keep_awake);
    }

    #[test]
    fn keep_awake_window_covers_waiting_and_recently_queued() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        assert_eq!(store.keep_awake_until(600, 300).unwrap(), None);

        let fire = Utc::now() + chrono::Duration::minutes(30);
        let mut waiting = sample("waiting");
        waiting.keep_awake = true;
        waiting.fire_at = Some(fire);
        store.add(&waiting).unwrap();
        let mut plain = sample("plain"); // not opted in: ignored
        plain.fire_at = Some(fire + chrono::Duration::hours(5));
        store.add(&plain).unwrap();
        let until = store.keep_awake_until(600, 300).unwrap().unwrap();
        assert_eq!(until.timestamp(), fire.timestamp() + 600);

        // Once queued, the window shrinks to the short post-queue grace.
        store.finish("waiting", ScheduleState::Queued, None, Some("q")).unwrap();
        let until = store.keep_awake_until(600, 300).unwrap().unwrap();
        let expected = Utc::now().timestamp() + 300;
        assert!((until.timestamp() - expected).abs() <= 2);

        // Long after queueing: nothing to hold.
        let mut old = sample("old");
        old.keep_awake = true;
        old.state = ScheduleState::Queued;
        old.updated_at = Utc::now() - chrono::Duration::hours(1);
        let dir2 = tempfile::tempdir().unwrap();
        let store2 = Store::open_at(&dir2.path().join("db.sqlite")).unwrap();
        store2.add(&old).unwrap();
        assert_eq!(store2.keep_awake_until(600, 300).unwrap(), None);
    }

    #[test]
    fn stagger_anchor_is_latest_slot_or_recent_insertion() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("db.sqlite")).unwrap();
        assert!(store.stagger_anchor(120).unwrap().is_none());

        let mut queued = sample("q");
        queued.thread_id = "A".into();
        store.add(&queued).unwrap();
        store.finish("q", ScheduleState::Queued, None, None).unwrap();
        assert_eq!(store.stagger_anchor(120).unwrap().unwrap().1, "A");

        let mut waiting = sample("w");
        waiting.thread_id = "B".into();
        store.add(&waiting).unwrap();
        store
            .set_stagger_at("w", Some(Utc::now() + chrono::Duration::minutes(2)))
            .unwrap();
        assert_eq!(store.stagger_anchor(120).unwrap().unwrap().1, "B");

        // An insertion older than the window doesn't count.
        let dir2 = tempfile::tempdir().unwrap();
        let store2 = Store::open_at(&dir2.path().join("db.sqlite")).unwrap();
        let mut old = sample("old");
        old.state = ScheduleState::Queued;
        old.updated_at = Utc::now() - chrono::Duration::minutes(10);
        store2.add(&old).unwrap();
        assert!(store2.stagger_anchor(120).unwrap().is_none());
    }
}

#[cfg(test)]
mod recurrence_tests {
    use super::*;
    use crate::model::NewSession;
    use chrono::Duration;

    #[test]
    fn historical_goal_can_run_and_its_receipt_can_be_dismissed() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open_at(&tmp.path().join("schedules.sqlite")).unwrap();
        let now = Utc::now() - Duration::minutes(1);
        let mut s = super::tests::sample("legacy");
        s.thread_id.clear();
        s.fire_kind = FireKind::Absolute;
        s.fire_at = Some(now);
        store.add(&s).unwrap();
        store.conn.execute("UPDATE schedules SET new_session_json=?1 WHERE id='legacy'", [
            r#"{"cwd":"C:/fixture","goal":{"objective":"old","token_budget":500},"title":"Receipt {date}"}"#,
        ]).unwrap();
        let pending = store.active().unwrap().pop().unwrap();
        assert_eq!(
            pending.new_session.as_ref().unwrap().mode,
            crate::model::SessionMode::Goal
        );
        assert!(store.claim_new(&pending, "run").unwrap().is_some());
        store
            .record_new_thread("run", "synthetic", "standalone")
            .unwrap();
        store
            .finish_new(&pending, "run", ScheduleState::Completed, None)
            .unwrap();
        let receipts = store.recent_sessions().unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].outcome, "completed");
        assert_eq!(receipts[0].workspace.as_deref(), Some("fixture"));
        assert_eq!(receipts[0].transport.as_deref(), Some("standalone"));
        store.clear_recent_sessions().unwrap();
        assert!(store.recent_sessions().unwrap().is_empty());
        assert_eq!(store.runs(10).unwrap().len(), 1);
    }

    #[test]
    fn reset_cycles_are_claimed_once_and_keep_the_template_images() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("schedules.sqlite");
        let store = Store::open_at(&path).unwrap();
        let now = Utc::now() - Duration::minutes(3);
        let schedule = Schedule {
            id: "recurring".into(),
            thread_id: String::new(),
            message: "ping".into(),
            fire_kind: FireKind::AfterReset,
            fire_at: Some(now),
            stagger_at: None,
            state: ScheduleState::Pending,
            attempts: 0,
            last_error: None,
            queue_item_id: None,
            wake_at: None,
            wake_registered: false,
            keep_awake: false,
            created_at: now,
            updated_at: now,
            new_session: Some(NewSession {
                cwd: "/workspace".into(),
                every_reset: true,
                ..NewSession::default()
            }),
            reset_epoch: Some(now.timestamp()),
            last_reset_epoch: None,
        };
        let image = Attachment::Image {
            name: "example".into(),
            mime: "image/png".into(),
            data: vec![1],
        };
        store.add_with(&schedule, &[image.clone()]).unwrap();
        let a = store.active().unwrap().pop().unwrap();
        let second = Store::open_at(&path).unwrap();
        assert_eq!(
            store.claim_new(&a, "run-a").unwrap().unwrap().attachments,
            vec![image.clone()]
        );
        assert!(second.claim_new(&a, "run-b").unwrap().is_none());
        store
            .finish_new(&a, "run-a", ScheduleState::Completed, None)
            .unwrap();
        let next = store.active().unwrap().pop().unwrap();
        assert_eq!(next.last_reset_epoch, a.reset_epoch);
        assert_eq!(next.fire_at, None);
        let mut edited = next.clone();
        edited.new_session.as_mut().unwrap().title = Some("Later title".into());
        store.save_pending(&edited, &[image.clone()]).unwrap();
        assert_eq!(store.recent_sessions().unwrap()[0].title, None);
        assert_eq!(store.attachments(&a.id).unwrap(), vec![image]);
        assert!(second.claim_new(&a, "run-b").unwrap().is_none());
        let future_epoch = now.timestamp() + 3_600;
        store.set_reset_gate(&a.id, future_epoch, now).unwrap();
        let next = store.active().unwrap().pop().unwrap();
        assert!(store.claim_new(&next, "run-b").unwrap().is_some());
        assert!(second.cancel(&a.id).unwrap());
        store
            .finish_new(&next, "run-b", ScheduleState::Completed, None)
            .unwrap();
        assert!(store.active().unwrap().is_empty());
        assert_eq!(store.list().unwrap()[0].state, ScheduleState::Canceled);
        assert_eq!(store.runs(10).unwrap().len(), 2);
    }
}
