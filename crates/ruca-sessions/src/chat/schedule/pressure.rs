//! Sample only the provider workers this scheduler started. Counts never leave the process.
mod children;
use super::*;
use std::collections::{BTreeMap, HashSet};

const ACTIVE: u64 = 5_000;
const IDLE: u64 = 30_000;
const RECENT: u64 = 10 * 60_000;
const MAX_PROCESSES: usize = 65_536;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Level {
    #[default]
    Unknown,
    Ok,
    Elevated,
    Critical,
}
#[derive(Default)]
struct Growth {
    previous: Option<(u64, BTreeMap<Uuid, u32>)>,
    streaks: BTreeMap<Uuid, (u64, u32)>,
}
impl Growth {
    fn sample(&mut self, at: u64, counts: Option<BTreeMap<Uuid, u32>>) -> (Level, bool) {
        let Some(counts) = counts else {
            return (Level::Unknown, !self.streaks.is_empty());
        };
        let Some((before, previous)) = self.previous.replace((at, counts.clone())) else {
            return (
                if counts.get(&Uuid::nil()).copied().unwrap_or(0) >= 1500 {
                    Level::Elevated
                } else {
                    Level::Ok
                },
                false,
            );
        };
        let elapsed = at.saturating_sub(before);
        let mut critical = false;
        self.streaks.retain(|id, _| counts.contains_key(id));
        for (id, count) in &counts {
            let growth = previous
                .get(id)
                .and_then(|old| count.checked_sub(*old))
                .unwrap_or(0);
            if elapsed == 0 || u64::from(growth) * 1000 < 40u64.saturating_mul(elapsed) {
                self.streaks.remove(id);
                continue;
            }
            let streak = self.streaks.entry(*id).or_insert((before, 0));
            streak.1 = streak.1.saturating_add(1);
            critical |= streak.1 >= 3 && at.saturating_sub(streak.0) >= 10_000;
        }
        let rising = !self.streaks.is_empty();
        (
            if critical {
                Level::Critical
            } else if rising || counts.get(&Uuid::nil()).copied().unwrap_or(0) >= 1500 {
                Level::Elevated
            } else {
                Level::Ok
            },
            rising,
        )
    }
}

fn count_tree(
    roots: &[(Uuid, u32)],
    mut children: impl FnMut(u32) -> io::Result<Vec<u32>>,
) -> io::Result<BTreeMap<Uuid, u32>> {
    if roots.len() > MAX_PROCESSES {
        return Err(invalid(
            "Scheduler root inventory exceeds its sampling limit",
        ));
    }
    let mut counts = BTreeMap::new();
    let mut seen: HashSet<_> = roots.iter().map(|(_, pid)| *pid).collect();
    for (sid, pid) in roots {
        let mut stack = vec![*pid];
        let mut total = 0u32;
        while let Some(parent) = stack.pop() {
            for child in children(parent)? {
                if child != 0 && seen.insert(child) {
                    if seen.len() > MAX_PROCESSES {
                        return Err(invalid(
                            "Scheduler worker inventory exceeds its sampling limit",
                        ));
                    }
                    stack.push(child);
                    total += 1;
                }
            }
        }
        counts.insert(*sid, total);
    }
    counts.insert(Uuid::nil(), seen.len() as u32);
    Ok(counts)
}

pub(crate) struct Monitor {
    start: Instant,
    next: u64,
    last_work: u64,
    workers: BTreeMap<Uuid, crate::WorkerProcess>,
    growth: Growth,
    pending: Option<Level>,
    last_critical: bool,
}
impl Default for Monitor {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            next: ACTIVE,
            last_work: 0,
            workers: BTreeMap::new(),
            growth: Growth::default(),
            pending: None,
            last_critical: false,
        }
    }
}
impl Monitor {
    pub(crate) fn started(&mut self, sid: Uuid, worker: crate::WorkerProcess) {
        self.last_work = self.start.elapsed().as_millis() as u64;
        // A dispatcher can resume from an idle interval between retries.
        self.next = self.next.min(self.last_work.saturating_add(ACTIVE));
        self.workers.insert(sid, worker);
    }
    fn sample(&mut self, observe: bool) -> Option<Level> {
        let at = self.start.elapsed().as_millis() as u64;
        if at < self.next {
            return None;
        }
        if observe && at.saturating_sub(self.last_work) >= RECENT && self.growth.streaks.is_empty()
        {
            self.next = at.saturating_add(IDLE);
            return None;
        }
        let rows = self.inventory();
        self.advance(at, rows)
    }
    fn inventory(&mut self) -> Option<BTreeMap<Uuid, u32>> {
        self.workers.retain(|_, w| w.live.strong_count() > 0);
        let roots: Vec<_> = self.workers.iter().map(|(s, w)| (*s, w.pid)).collect();
        if roots.is_empty() {
            Some(BTreeMap::new())
        } else {
            children::sample(&roots).ok().map(|mut counts| {
                // A PID that exited during enumeration can be recycled. Its original reaper identifies this specific worker.
                counts.retain(|id, _| {
                    id.is_nil()
                        || self
                            .workers
                            .get(id)
                            .is_some_and(|w| w.live.strong_count() > 0)
                });
                let total: u32 = counts
                    .iter()
                    .filter(|(id, _)| !id.is_nil())
                    .map(|(_, c)| c + 1)
                    .sum();
                counts.insert(Uuid::nil(), total);
                counts
            })
        }
    }
    fn advance(&mut self, at: u64, counts: Option<BTreeMap<Uuid, u32>>) -> Option<Level> {
        if at < self.next {
            return None;
        }
        let (level, rising) = self.growth.sample(at, counts);
        self.next = at.saturating_add(
            if rising || level == Level::Critical || at.saturating_sub(self.last_work) < RECENT {
                ACTIVE
            } else {
                IDLE
            },
        );
        Some(level)
    }
}

impl Chats {
    /// Configure this dispatcher's observation policy before starting its loop.
    pub fn observe_scheduler_pressure(&mut self, observe: bool) {
        self.observe_pressure = observe;
    }
    /// For an event-driven host with no scheduler loop. Poll the same Chats
    /// that admitted the worker. None means wait for another launch. A
    /// critical lease still needs the final sample after the last child exits.
    pub fn poll_scheduler_pressure(&self) -> io::Result<Option<std::time::Duration>> {
        self.sample_scheduler_pressure()?;
        let run = self.scheduler_run.borrow();
        let Some(lease) = run.as_ref() else {
            return Ok(None);
        };
        let monitor = &lease.monitor;
        if monitor.workers.is_empty() && !monitor.last_critical && monitor.pending.is_none() {
            return Ok(None);
        }
        let elapsed = monitor.start.elapsed().as_millis() as u64;
        Ok(Some(std::time::Duration::from_millis(
            monitor.next.saturating_sub(elapsed).max(1),
        )))
    }
    pub(in crate::chat) fn sample_scheduler_pressure(&self) -> io::Result<()> {
        let mut run = self.scheduler_run.borrow_mut();
        if let Some(lease) = run.as_mut() {
            let level = lease
                .monitor
                .pending
                .or_else(|| lease.monitor.sample(self.observe_pressure));
            if let Some(level) = level {
                // Preserve a transition if a concurrent writer outlasts SQLite's busy timeout.
                lease.monitor.pending = Some(level);
                self.apply_sample(lease, level)?;
                lease.monitor.pending = None;
            }
        }
        Ok(())
    }
    fn apply_sample(&self, lease: &mut super::guard::Lease, level: Level) -> io::Result<()> {
        let critical = level == Level::Critical;
        if critical != lease.monitor.last_critical {
            if self.observe_pressure {
                if critical {
                    eprintln!("ruca-session scheduler observed sustained provider process growth");
                }
            } else {
                self.record_pressure(lease.token, level)?;
            }
            lease.monitor.last_critical = critical;
        }
        Ok(())
    }
    fn record_pressure(&self, token: Uuid, level: Level) -> io::Result<()> {
        let critical = level == Level::Critical;
        self.db.execute("INSERT INTO scheduler_pressure(token,critical,since_ms)
            SELECT token,?2,CASE WHEN ?2 THEN ?3 END FROM scheduler_runs WHERE token=?1
            ON CONFLICT(token) DO UPDATE SET critical=excluded.critical,
            since_ms=CASE WHEN excluded.critical AND NOT scheduler_pressure.critical
                THEN COALESCE(scheduler_pressure.since_ms,excluded.since_ms) ELSE scheduler_pressure.since_ms END
            WHERE scheduler_pressure.critical!=excluded.critical",
            params![token.to_string(),critical,now()]).map_err(db_err)?;
        Ok(())
    }
}

pub(crate) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS scheduler_pressure(token TEXT PRIMARY KEY,critical INTEGER NOT NULL,since_ms INTEGER);
        CREATE TRIGGER IF NOT EXISTS release_scheduler_pressure AFTER DELETE ON scheduler_runs
        BEGIN DELETE FROM scheduler_pressure WHERE token=OLD.token; END;
        CREATE VIEW IF NOT EXISTS scheduler_blocked AS SELECT id FROM scheduler_pause
        UNION ALL SELECT 1 FROM scheduler_pressure WHERE critical OR since_ms IS NOT NULL;").map_err(db_err)
}

#[cfg(test)]
#[test]
fn scheduler_pressure_host_poll_finishes_a_pending_transition_before_parking() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let store = crate::Store::at(&home.path().join("profile"))?;
    let chats = store.chats()?;
    let other = store.chats()?;
    assert!(chats.poll_scheduler_pressure()?.is_none());
    let tx = rusqlite::Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let mut lease = chats.prepare_scheduler_lease(&tx)?.unwrap();
    tx.commit().map_err(db_err)?;
    // Simulate a pending SQLite write from a critical sample just as the
    // last worker exits. Another connection has no ownership of this lease.
    lease.monitor.pending = Some(Level::Critical);
    lease.monitor.next = 60_000;
    *chats.scheduler_run.borrow_mut() = Some(lease);
    assert!(chats.poll_scheduler_pressure()?.is_some());
    let (pause, critical) = other.scheduler_snapshot(false)?;
    assert!(critical && pause.is_some());
    assert!(other.poll_scheduler_pressure()?.is_none());
    assert_eq!(other.scheduler_snapshot(false)?, (pause, true));
    chats
        .scheduler_run
        .borrow_mut()
        .as_mut()
        .unwrap()
        .monitor
        .next = 0;
    assert!(chats.poll_scheduler_pressure()?.is_none());
    assert_eq!(other.scheduler_snapshot(false)?, (pause, false));
    assert_eq!(other.scheduler_snapshot(true)?, (pause, false));
    assert_eq!(other.scheduler_snapshot(false)?, (None, false));
    Ok(())
}

#[cfg(test)]
mod tests;
