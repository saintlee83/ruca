//! A failed time reservation can be sent once, in its original empty chat.
//! A failed, interrupted or canceled provider turn was already admitted.
use super::*;
use ring::digest::{SHA256, digest};
use rusqlite::Transaction;

mod checkout;
#[cfg(test)]
mod tests;

pub(in crate::chat) struct Reservation {
    pub(super) schedule: Uuid,
    captured: Option<Review>,
}

/// Only the local store can turn an exact failed run into an executable review.
#[derive(Debug, PartialEq, Eq)]
pub struct Review {
    bot: Uuid,
    chat: Uuid,
    run: Uuid,
    schedule: Uuid,
    directory: PathBuf,
    binding: Vec<u8>,
}

impl Review {
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The unstarted run or its original destination is no longer available",
    )
}

fn already_sent() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "This run was already sent again.",
    )
}

impl Chats {
    // Capture before releasing the transaction that publishes the time slot.
    // A missing or unidentifiable directory must never mint a recovery grant.
    pub(in crate::chat) fn capture_reservation(&self, schedule: Uuid, chat: Uuid) -> Reservation {
        Reservation {
            schedule,
            captured: self
                .run_snapshot(schedule, chat, Uuid::new_v4())
                .ok()
                .map(|(review, _, _)| review),
        }
    }

    fn run_snapshot(
        &self,
        schedule: Uuid,
        chat: Uuid,
        run: Uuid,
    ) -> io::Result<(Review, schedule::Schedule, Provider)> {
        let job = self.schedule_by_id(schedule).map_err(|_| unavailable())?;
        let bot = self.bot(job.bot)?;
        let info = self.info(chat)?;
        if !job.enabled
            || job.new_run.is_some()
            // Sending it from here would pass over the command that has to allow it.
            || job.options.precheck.is_some()
            // It goes to this run's own chat, not to the conversation the automation continues.
            || job.options.reuse_session
            // A terminal has no turn to send again.
            || job.options.terminal
            || job.last_chat != Some(chat)
            || job.prompt.trim().is_empty()
            || job.prompt.len() > PROMPT_LIMIT
            || info.cwd != bot.cwd
            || info.provider != bot.provider
            || info.account.is_some()
            || info.imported.is_some()
            || !bot.cwd.is_dir()
            || bot.cwd.canonicalize()? != bot.cwd
        {
            return Err(unavailable());
        }
        let slot: u64 = self
            .db
            .query_row(
                "SELECT sw.slot FROM scheduled_work sw JOIN bot_work w ON w.chat=sw.chat
             WHERE sw.schedule=?1 AND sw.chat=?2 AND w.bot=?3 AND w.title=?4
               AND sw.rowid=(SELECT max(rowid) FROM scheduled_work WHERE schedule=?1)",
                params![
                    schedule.to_string(),
                    chat.to_string(),
                    bot.id.to_string(),
                    job.name
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(unavailable)?;
        let identity = crate::control::file_id(&crate::control::open_directory(&bot.cwd)?)?;
        // Bind the saved definition. A pause may advance next_ms without
        // changing the task. Eligibility and the latest slot are checked above.
        // Keep no second copy of the text after the owner deletes a schedule.
        let definition = (
            job.id,
            job.bot,
            &job.name,
            &job.prompt,
            job.every_seconds,
            &job.schedule,
            &job.timezone,
        );
        let mut bound = serde_json::to_vec(&(
            run,
            chat,
            slot,
            definition,
            &bot.role,
            bot.provider,
            bot.cwd.as_os_str(),
            identity.as_slice(),
            checkout::entry(&self.store, &bot.cwd).map_err(|_| unavailable())?,
            self.memory_context(&bot.id.to_string())?,
        ))?;
        if let Some(args) = &job.options.extra_args {
            bound.extend(args.as_bytes());
        }
        let binding = digest(&SHA256, &bound);
        let review = Review {
            bot: bot.id,
            chat,
            run,
            schedule,
            directory: bot.cwd,
            binding: binding.as_ref().to_vec(),
        };
        Ok((review, job, bot.provider))
    }

    // A queued message, including one that has not reached 'turns' yet, wins.
    fn empty_run_chat(&self, chat: Uuid) -> io::Result<bool> {
        self.check_manual(chat)?;
        self.db
            .query_row(
                "SELECT NOT EXISTS(
                SELECT 1 FROM turns WHERE chat=?1
                UNION ALL SELECT 1 FROM chat_prompts WHERE chat=?1
                UNION ALL SELECT 1 FROM chats WHERE id=?1 AND thread IS NOT NULL
                UNION ALL SELECT 1 FROM chat_options o WHERE o.chat=?1 AND (
                    EXISTS(SELECT 1 FROM scheduled_work w JOIN bot_look_arounds l ON l.schedule=w.schedule
                        WHERE w.chat=?1)
                    -- What its bot's settings gave it when it was claimed changes nothing.
                    OR NOT EXISTS(SELECT 1 FROM bot_work w JOIN bot_settings s ON s.bot=w.bot
                        WHERE w.chat=?1 AND o.goal IS NULL AND (o.model IS NULL OR o.model=s.model)
                          AND o.permission IS iif(s.permission='ask','ask',NULL) AND o.fast<=s.fast))
                UNION ALL SELECT 1 FROM chat_attachments WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_handoffs WHERE child=?1
                UNION ALL SELECT 1 FROM bot_events WHERE chat=?1
             )",
                [chat.to_string()],
                |row| row.get(0),
            )
            .map_err(db_err)
    }

    pub(in crate::chat) fn record_task_failure(
        &self,
        chat: Uuid,
        error: &io::Error,
        reservation: Option<Reservation>,
    ) -> io::Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        tx.execute(
            "UPDATE bot_work SET error=? WHERE chat=?",
            params![error.to_string(), chat.to_string()],
        )
        .map_err(db_err)?;
        if let Some(saved) = reservation.and_then(|r| r.captured)
            && saved.chat == chat
            && self.empty_run_chat(chat)?
            && self
                .run_snapshot(saved.schedule, chat, saved.run)
                .is_ok_and(|(current, _, _)| current == saved)
        {
            // No migration or backfill: legacy errors do not prove what was reserved.
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS bot_unstarted_runs(
                    run TEXT PRIMARY KEY, chat TEXT UNIQUE NOT NULL, bot TEXT NOT NULL,
                    schedule TEXT NOT NULL, binding BLOB NOT NULL, claimed_by TEXT
                )",
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT INTO bot_unstarted_runs(run,chat,bot,schedule,binding)
                 VALUES(?,?,?,?,?) ON CONFLICT(chat) DO NOTHING",
                params![
                    saved.run.to_string(),
                    chat.to_string(),
                    saved.bot.to_string(),
                    saved.schedule.to_string(),
                    saved.binding
                ],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }

    pub(super) fn unstarted_run(&self, bot: Uuid, chat: Uuid) -> io::Result<Option<Uuid>> {
        if !inbox::has(&self.db, "bot_unstarted_runs")? {
            return Ok(None);
        }
        let run: Option<String> = self
            .db
            .query_row(
                "SELECT run FROM bot_unstarted_runs WHERE bot=? AND chat=? AND claimed_by IS NULL",
                params![bot.to_string(), chat.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(id) = run else {
            return Ok(None);
        };
        let run = id.parse().map_err(io::Error::other)?;
        Ok(self.review_bot_run(bot, chat, run).ok().map(|_| run))
    }

    fn run_receipt(&self, bot: Uuid, chat: Uuid, run: Uuid) -> io::Result<(Review, bool)> {
        if !inbox::has(&self.db, "bot_unstarted_runs")? {
            return Err(unavailable());
        }
        let (id, binding, spent): (String, Vec<u8>, bool) = self
            .db
            .query_row(
                "SELECT r.schedule,r.binding,r.claimed_by IS NOT NULL FROM bot_unstarted_runs r
             JOIN bot_work w ON w.chat=r.chat AND w.bot=r.bot
             WHERE r.bot=? AND r.chat=? AND r.run=? AND w.error IS NOT NULL",
                params![bot.to_string(), chat.to_string(), run.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(unavailable)?;
        let review = Review {
            bot,
            chat,
            run,
            schedule: id.parse().map_err(io::Error::other)?,
            directory: self.bot(bot)?.cwd,
            binding,
        };
        Ok((review, spent))
    }

    fn check_unstarted(&self, review: &Review) -> io::Result<(schedule::Schedule, Provider)> {
        let (current, job, provider) =
            self.run_snapshot(review.schedule, review.chat, review.run)?;
        if current != *review || !self.empty_run_chat(review.chat)? {
            return Err(unavailable());
        }
        Ok((job, provider))
    }

    /// Reload spent receipts too, so a restarted host can reject duplicate sends.
    pub fn review_bot_run(&self, bot: Uuid, session_id: Uuid, run_id: Uuid) -> io::Result<Review> {
        let (review, spent) = self.run_receipt(bot, session_id, run_id)?;
        if !spent {
            self.check_unstarted(&review)?;
        }
        Ok(review)
    }

    fn admit_run_again(&self, review: &Review) -> io::Result<(Uuid, Provider)> {
        self.sample_scheduler_pressure()?;
        let paused = self.scheduler_status()?.is_some();
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let (stored, spent) = self.run_receipt(review.bot, review.chat, review.run)?;
        if stored != *review {
            return Err(unavailable());
        }
        if spent {
            return Err(already_sent());
        }
        let (job, provider) = self.check_unstarted(review)?;
        self.bot(review.bot)?.check_active()?;
        let blocked: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM scheduler_blocked)", [], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        let at = now();
        if paused || blocked || job.next_ms <= at {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "The schedule is paused or due",
            ));
        }
        let sid = Uuid::new_v4();
        let changed = tx
            .execute(
                "UPDATE bot_unstarted_runs SET claimed_by=? WHERE run=? AND claimed_by IS NULL",
                params![sid.to_string(), review.run.to_string()],
            )
            .map_err(db_err)?;
        if changed != 1 {
            return Err(already_sent());
        }
        // Spend the receipt and publish the first turn in one transaction.
        // The claim survives a failed launch, cancellation or host crash.
        tx.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'queued',?)",
            params![review.chat.to_string(), sid.to_string(), job.prompt, at],
        )
        .map_err(db_err)?;
        let copies =
            self.record_run_turn(review.chat, review.chat, tx.last_insert_rowid() as u64)?;
        let lease = self.prepare_scheduler_lease(&tx)?;
        copies.commit(tx)?;
        if lease.is_some() {
            *self.scheduler_run.borrow_mut() = lease;
        }
        Ok((sid, provider))
    }

    /// Send the reviewed time slot once without advancing its schedule or changing chats.
    pub fn send_bot_run_again(&self, review: &Review, worker: &Path) -> io::Result<Uuid> {
        let (sid, provider) = self.admit_run_again(review)?;
        // Once admitted, a missing provider or a failed launch is no longer
        // a retryable denial. The original error stays local to this chat.
        let failed = |error| {
            io::Error::other(format!(
                "This run used its one send attempt but could not start. {error}"
            ))
        };
        let worker = match provider.executable().and_then(|_| worker.canonicalize()) {
            Ok(path) => path,
            Err(error) => {
                self.db.execute(
                    "UPDATE turns SET state='failed',error=?,finished=? WHERE session=? AND state='queued'",
                    params![error.to_string(), now(), sid.to_string()],
                ).map_err(db_err)?;
                return Err(failed(error));
            }
        };
        let child = self
            .launch_provider_turn(sid, &review.directory, provider, &worker)
            .map_err(failed)?;
        if let Some(lease) = self.scheduler_run.borrow_mut().as_mut()
            && let Some(child) = child
        {
            lease.monitor.started(sid, child);
        }
        Ok(review.chat)
    }
}
