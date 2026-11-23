//! Opt-in local interval jobs. Each claimed slot owns one durable chat before dispatch.
use super::*;

#[derive(Serialize)]
pub struct Schedule {
    pub id: Uuid,
    pub bot: Uuid,
    pub name: String,
    pub prompt: String,
    pub every_seconds: u64,
    pub next_ms: u64,
    pub enabled: bool,
    pub last_chat: Option<Uuid>,
}

#[derive(Serialize)]
pub struct Dispatch {
    pub schedule: Uuid,
    pub slot_ms: u64,
    pub chat: Option<Uuid>,
    pub error: Option<String>,
}
struct Claim {
    dispatch: Dispatch,
    prompt: String,
}

impl Chats {
    pub fn schedule(
        &self,
        bot: Uuid,
        saved: &str,
        every_seconds: u64,
        start_now: bool,
        enabled: bool,
    ) -> io::Result<Uuid> {
        if !(1..=366 * 24 * 3600).contains(&every_seconds) {
            return Err(invalid("schedule interval must be 1 second to 366 days"));
        }
        let prompt = self.saved_prompt(bot, saved)?;
        let id = Uuid::new_v4();
        let created = now();
        let interval = every_seconds * 1000;
        let next = if start_now {
            created
        } else {
            created + interval
        };
        self.db.execute("INSERT INTO bot_schedules(id,bot,name,prompt,interval_ms,next_ms,enabled,created) VALUES(?,?,?,?,?,?,?,?)",
            params![id.to_string(),bot.to_string(),saved,prompt,interval,next,enabled,created]).map_err(db_err)?;
        Ok(id)
    }

    pub fn set_schedule_enabled(&self, id: Uuid, enabled: bool) -> io::Result<()> {
        let changed=self.db.execute("UPDATE bot_schedules SET next_ms=CASE WHEN ?1 AND NOT enabled THEN ?2+interval_ms ELSE next_ms END, enabled=?1 WHERE id=?3",
            params![enabled,now(),id.to_string()]).map_err(db_err)?;
        if changed == 0 {
            return Err(io::Error::new(io::ErrorKind::NotFound, "unknown schedule"));
        }
        Ok(())
    }

    pub fn schedules(&self, bot: Option<Uuid>) -> io::Result<Vec<Schedule>> {
        let mut q=self.db.prepare("SELECT id,bot,name,prompt,interval_ms/1000,next_ms,enabled,
            (SELECT chat FROM scheduled_work WHERE schedule=bot_schedules.id ORDER BY slot DESC LIMIT 1)
            FROM bot_schedules WHERE ?1 IS NULL OR bot=?1 ORDER BY created DESC,id").map_err(db_err)?;
        let mut rows = q.query([bot.map(|id| id.to_string())]).map_err(db_err)?;
        let mut jobs = vec![];
        while let Some(r) = rows.next().map_err(db_err)? {
            let uuid = |n| -> io::Result<Uuid> {
                r.get::<_, String>(n)
                    .map_err(db_err)?
                    .parse()
                    .map_err(io::Error::other)
            };
            jobs.push(Schedule {
                id: uuid(0)?,
                bot: uuid(1)?,
                name: r.get(2).map_err(db_err)?,
                prompt: r.get(3).map_err(db_err)?,
                every_seconds: r.get(4).map_err(db_err)?,
                next_ms: r.get(5).map_err(db_err)?,
                enabled: r.get(6).map_err(db_err)?,
                last_chat: r
                    .get::<_, Option<String>>(7)
                    .map_err(db_err)?
                    .map(|s| s.parse())
                    .transpose()
                    .map_err(io::Error::other)?,
            });
        }
        Ok(jobs)
    }

    fn prior_job_active(&self, schedule: &str, at: u64) -> io::Result<bool> {
        let latest=self.db.query_row("SELECT sw.chat,bw.created,bw.error FROM scheduled_work sw JOIN bot_work bw ON bw.chat=sw.chat WHERE schedule=? ORDER BY slot DESC LIMIT 1",
            [schedule],|r|Ok((r.get::<_,String>(0)?,r.get::<_,u64>(1)?,r.get::<_,Option<String>>(2)?))).optional().map_err(db_err)?;
        let Some((id, created, error)) = latest else {
            return Ok(false);
        };
        self.reconcile(id.parse().map_err(io::Error::other)?)?;
        let state = self
            .db
            .query_row(
                "SELECT state FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
                [&id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(match state {
            Some(s) => matches!(s.as_str(), "queued" | "running"),
            None => error.is_none() && at.saturating_sub(created) < START_WAIT.as_millis() as u64,
        })
    }

    fn claim_due(&self, at: u64) -> io::Result<Option<Claim>> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let due=tx.query_row("SELECT id,bot,name,prompt,interval_ms,next_ms FROM bot_schedules WHERE enabled=1 AND next_ms<=? ORDER BY next_ms,id LIMIT 1",
            [at],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,u64>(4)?,r.get::<_,u64>(5)?))).optional().map_err(db_err)?;
        let Some((id, bot, name, prompt, interval, next)) = due else {
            return Ok(None);
        };
        let slot = next + (at - next) / interval * interval;
        let schedule = id.parse().map_err(io::Error::other)?;
        tx.execute(
            "UPDATE bot_schedules SET next_ms=? WHERE id=?",
            params![slot + interval, id],
        )
        .map_err(db_err)?;
        let chat = if self.prior_job_active(&id, at)? {
            None
        } else {
            let bot = self.bot(bot.parse().map_err(io::Error::other)?)?;
            let chat = self.insert_task(&bot, &name)?;
            tx.execute(
                "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
                params![id, slot, chat.to_string()],
            )
            .map_err(db_err)?;
            Some(chat)
        };
        tx.commit().map_err(db_err)?;
        Ok(Some(Claim {
            dispatch: Dispatch {
                schedule,
                slot_ms: slot,
                chat,
                error: None,
            },
            prompt,
        }))
    }

    /// Run at most eight due slots. A missing chat means the previous task was still active.
    pub fn dispatch_due(&self, worker: &Path) -> io::Result<Vec<Dispatch>> {
        let at = now();
        let mut events = vec![];
        for _ in 0..8 {
            let Some(Claim {
                mut dispatch,
                prompt,
            }) = self.claim_due(at)?
            else {
                break;
            };
            if let Some(id) = dispatch.chat
                && let Err(e) = self.submit_task(id, &prompt, worker, Some(dispatch.schedule))
            {
                dispatch.error = Some(e.to_string());
            }
            events.push(dispatch);
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scheduler_restart_preserves_claims_and_coalesces_missed_intervals() {
        // After claim_due returns, simulate process death before any provider was started.
        #[cfg(windows)]
        let dir = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
        #[cfg(not(windows))]
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let (id, first, at) = {
            let chats = Store::at(&profile).unwrap().chats().unwrap();
            let bot = chats
                .register_bot(
                    dir.path(),
                    Provider::Codex,
                    bots::Role {
                        name: "Notes".into(),
                        purpose: "Summarize work.".into(),
                        watches: None,
                        does: None,
                        reports: None,
                    },
                )
                .unwrap();
            chats.save_prompt(bot, "notes", "Local notes").unwrap();
            let id = chats.schedule(bot, "notes", 1, true, true).unwrap();
            let initial = chats.schedules(Some(bot)).unwrap()[0].next_ms;
            let at = initial + 3500;
            let c = chats.claim_due(at).unwrap().unwrap().dispatch;
            assert_eq!(c.slot_ms, initial + 3000);
            (id, c.chat.unwrap(), at)
        };
        let chats = Store::at(&profile).unwrap().chats().unwrap();
        assert!(chats.claim_due(at).unwrap().is_none());
        assert_eq!(chats.schedules(None).unwrap()[0].last_chat, Some(first));
        // In-flight startup gets its grace period; a later interval can recover.
        assert!(
            chats
                .claim_due(at + 1000)
                .unwrap()
                .unwrap()
                .dispatch
                .chat
                .is_none()
        );
        let next = chats
            .claim_due(at + 30_000)
            .unwrap()
            .unwrap()
            .dispatch
            .chat
            .unwrap();
        assert_ne!(first, next);
        chats.set_schedule_enabled(id, false).unwrap();
        assert!(chats.claim_due(at + 60_000).unwrap().is_none());
        assert!(!chats.schedules(None).unwrap()[0].enabled);
    }
}
