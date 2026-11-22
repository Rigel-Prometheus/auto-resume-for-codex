use crate::codex::{self, AppServer, QueueError};
use crate::model::{Run, Schedule, ScheduleState};
use crate::store::Store;
use anyhow::Result;
use chrono::Utc;
use uuid::Uuid;

/// A row still `queueing` after this long belongs to a stopped process: well past
/// the `codex queue` timeout, so a live insertion in another process is never touched.
const STALE_QUEUEING_SECS: i64 = 300;

pub struct Scheduler {
    store: Store,
    dry_run: bool,
}

impl Scheduler {
    pub fn new(store: Store, dry_run: bool) -> Self {
        Self { store, dry_run }
    }

    pub fn tick(&mut self) -> Result<usize> {
        if !self.dry_run {
            let n = self.store.recover_interrupted(STALE_QUEUEING_SECS)?;
            if n > 0 {
                eprintln!(
                    "[unknown] {n} schedule(s) were interrupted while queueing; marked unknown, not retried"
                );
            }
        }
        let mut handled = 0;
        for schedule in self.store.active()? {
            let id = short(&schedule.id);
            match self.process(schedule) {
                Ok(true) => handled += 1,
                Ok(false) => {}
                // One schedule's error (e.g. the app-server failing to start
                // during a Codex update) must not stop the others or the loop.
                Err(e) => eprintln!("[error] {id}: {e:#}; will retry on the next tick"),
            }
        }
        Ok(handled)
    }

    /// Returns `Ok(true)` when the schedule reached delivery.
    fn process(&mut self, mut schedule: Schedule) -> Result<bool> {
        if schedule.fire_at.is_none() {
            let gate = self.gate_time()?;
            if !self.dry_run {
                self.store.set_fire_at(&schedule.id, gate)?;
            }
            println!(
                "[{}] {}: next reset gate at {}",
                if self.dry_run { "dry-run" } else { "gate" },
                short(&schedule.id),
                gate.with_timezone(&chrono::Local)
            );
            schedule.fire_at = Some(gate);
        }
        if Utc::now() < schedule.fire_at.unwrap_or_else(Utc::now) {
            return Ok(false);
        }
        if schedule.fire_kind.requires_gate() {
            let limits = self.read_limits()?;
            if !limits.can_fire() {
                let gate = limits.gate_at(2);
                if !self.dry_run {
                    self.store.set_fire_at(&schedule.id, gate)?;
                }
                println!(
                    "[{}] {}: still limited; next gate {}",
                    if self.dry_run { "dry-run" } else { "gate" },
                    short(&schedule.id),
                    gate.with_timezone(&chrono::Local)
                );
                return Ok(false);
            }
        }
        self.deliver(&schedule)?;
        Ok(true)
    }

    fn gate_time(&self) -> Result<chrono::DateTime<Utc>> {
        let mut app = AppServer::start()?;
        Ok(app.limits()?.gate_at(2))
    }

    fn read_limits(&self) -> Result<crate::gate::RateLimits> {
        let mut app = AppServer::start()?;
        app.limits()
    }

    fn deliver(&mut self, schedule: &Schedule) -> Result<()> {
        let app_running = codex::app_running();
        if self.dry_run {
            println!(
                "[dry-run] {} would queue via codex queue (app_running={app_running})",
                short(&schedule.id)
            );
            return Ok(());
        }

        // Auth guard: the queued turn runs under the app's login, but refuse an
        // API-key setup before inserting so the user is not surprised by billing.
        let mut app = AppServer::start()?;
        let account = app.account_type()?;
        drop(app);
        if account != "chatgpt" {
            self.finish(
                schedule,
                ScheduleState::Refused,
                "refused",
                Some(&format!(
                    "auth mode `{account}` is not a ChatGPT subscription login; refusing to queue"
                )),
                None,
            )?;
            return Ok(());
        }

        // Claim atomically: if another `run` process got here first (or the
        // schedule was canceled meanwhile), do nothing. This prevents a
        // duplicate insertion when two scheduler processes share the store.
        if !self.store.claim(&schedule.id)? {
            println!(
                "[skip] {}: already claimed by another run or canceled",
                short(&schedule.id)
            );
            return Ok(());
        }
        match codex::queue_message(&schedule.thread_id, &schedule.message) {
            Ok(q) => {
                let detail = format!(
                    "codex queue: {}; app_running={app_running}; runs when Codex is open{}",
                    q.stdout,
                    if app_running {
                        ""
                    } else {
                        " (Codex is closed; delivery waits for launch)"
                    }
                );
                self.store
                    .finish(&schedule.id, ScheduleState::Queued, None, q.item_id.as_deref())?;
                self.record_run(
                    schedule,
                    "queued",
                    Some(&detail),
                    q.item_id.as_deref(),
                )?;
                println!("[queued] {}: {}", short(&schedule.id), q.stdout);
            }
            Err(QueueError::TimedOut(msg)) => {
                self.finish(schedule, ScheduleState::Unknown, "unknown", Some(&msg), None)?;
                println!("[unknown] {}: {msg}", short(&schedule.id));
            }
            Err(QueueError::Failed(msg)) => {
                self.finish(schedule, ScheduleState::Failed, "failed", Some(&msg), None)?;
                println!("[failed] {}: {msg}", short(&schedule.id));
            }
        }
        Ok(())
    }

    fn finish(
        &self,
        schedule: &Schedule,
        state: ScheduleState,
        outcome: &str,
        detail: Option<&str>,
        queue_item_id: Option<&str>,
    ) -> Result<()> {
        self.store.finish(&schedule.id, state, detail, queue_item_id)?;
        self.record_run(schedule, outcome, detail, queue_item_id)
    }

    fn record_run(
        &self,
        schedule: &Schedule,
        outcome: &str,
        detail: Option<&str>,
        queue_item_id: Option<&str>,
    ) -> Result<()> {
        let run = Run {
            id: Uuid::new_v4().to_string(),
            schedule_id: schedule.id.clone(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
            outcome: outcome.to_string(),
            detail: detail.map(str::to_owned),
            queue_item_id: queue_item_id.map(str::to_owned),
        };
        self.store.insert_run(&run)
    }
}

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

pub fn tick_once(dry_run: bool) -> Result<usize> {
    let store = Store::open()?;
    let mut s = Scheduler::new(store, dry_run);
    s.tick()
}

pub fn run_loop(interval_secs: u64, dry_run: bool) -> Result<()> {
    // Wall-clock polling: monotonic timers pause across system sleep and would
    // otherwise fire late after wake. Check every second against the wall clock.
    let interval = chrono::Duration::seconds(interval_secs.max(1) as i64);
    let mut next = Utc::now() + interval;
    loop {
        if Utc::now() >= next {
            if let Err(e) = tick_once(dry_run) {
                eprintln!("[error] scheduler tick failed: {e:#}; retrying in {interval_secs} s");
            }
            next = Utc::now() + interval;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
