//! What an automation did not do, for the app to say: no turn ended there that would tell it.
use super::*;

/// For how long a run may wait for the one before it without a word.
const HELD_MS: u64 = 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// The run got neither a turn nor a terminal. `again`: nor did the one before it.
    NotStarted { again: bool },
    /// The next run is due since then, and waits for this one.
    StillWorks { since_ms: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    pub schedule: Uuid,
    pub name: String,
    /// The automation's folder. A run that makes its own worktree may not have got one.
    pub workspace: PathBuf,
    /// The newest run, which it is about.
    pub run: Uuid,
    pub what: What,
}

impl Chats {
    /// The automations whose newest run was claimed after `since` and could not start, and those
    /// that are due for long because their last run still works.
    pub fn schedule_troubles(&self, since: u64) -> io::Result<Vec<Trouble>> {
        let at = now();
        let stopped = self.scheduler_status()?.is_some();
        let unstarted = |run: &Run| {
            matches!(run.state.as_str(), "failed" | "interrupted")
                && run.turn.is_none()
                && run.session.is_none()
                && run.error.as_deref() != Some(setup::STOPPED)
        };
        let trouble = |job: Schedule| -> io::Result<Option<Trouble>> {
            let runs = self.schedule_history(job.id, 2)?;
            let Some(run) = runs.first() else {
                return Ok(None);
            };
            let bot = self.bot(job.bot)?;
            let what = if unstarted(run) && run.created_ms >= since {
                What::NotStarted {
                    again: runs.get(1).is_some_and(unstarted),
                }
            } else if job.enabled
                && !stopped
                && !bot.paused
                && job.next_ms.saturating_add(HELD_MS) <= at
                && self.prior_job_active(&job.id.to_string(), at)?
            {
                What::StillWorks {
                    since_ms: job.next_ms,
                }
            } else {
                return Ok(None);
            };
            Ok(Some(Trouble {
                schedule: job.id,
                name: job.name,
                workspace: bot.cwd,
                run: run.id,
                what,
            }))
        };
        // One that cannot be read must not hold back the others.
        let found = self.schedules(None)?.into_iter().map(trouble);
        Ok(found.filter_map(|found| found.ok().flatten()).collect())
    }
}

#[cfg(test)]
mod tests;
