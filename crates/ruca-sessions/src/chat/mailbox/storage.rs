use super::*;

const BODY_LIMIT: usize = 8192;
const PAGE_LIMIT: usize = 128 * 1024;

/// Install once per profile. Existing runs and saved prompts are untouched.
/// The single-answer constraint lives in SQLite so it also covers other hosts.
pub(in crate::chat) fn install(db: &Connection) -> io::Result<()> {
    if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='run_mail')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .map_err(db_err)?
    {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_mail(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            id TEXT NOT NULL UNIQUE, run TEXT NOT NULL, dispatch TEXT NOT NULL, session TEXT NOT NULL,
            request TEXT, parent TEXT UNIQUE, body TEXT NOT NULL, options TEXT NOT NULL, created INTEGER NOT NULL, seen INTEGER,
            UNIQUE(run,request), CHECK ((parent IS NULL) != (request IS NULL))
        );
        CREATE INDEX IF NOT EXISTS run_mail_page ON run_mail(run,seq);
        CREATE INDEX IF NOT EXISTS run_mail_dispatch ON run_mail(run,dispatch,session,seq);"
    ).map_err(db_err)?;
    tx.commit().map_err(db_err)
}

pub(in crate::chat) fn binding(
    db: &Connection,
    run: Uuid,
    task: Uuid,
    active: bool,
) -> io::Result<Uuid> {
    let session: String = db
        .query_row(
            "SELECT session FROM run_bound_workers WHERE run=? AND task=?
          AND (?=0 OR (run_state='active' AND state IN ('active','user_requested')
            AND turn_state IN ('queued','running','completed','failed')
            AND (kept=1 OR state='user_requested' OR deadline IS NULL OR deadline>?)))",
            params![run.to_string(), task.to_string(), active, now()],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?
        .ok_or_else(|| invalid("Dispatch is unavailable in this run"))?;
    session.parse().map_err(io::Error::other)
}

pub(super) fn reply_target(db: &Connection, run: Uuid, id: Uuid) -> io::Result<Uuid> {
    let task: String = db
        .query_row(
            "SELECT dispatch FROM run_mail WHERE run=? AND id=? AND parent IS NULL",
            params![run.to_string(), id.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?
        .ok_or_else(unavailable)?;
    task.parse().map_err(io::Error::other)
}

pub(in crate::chat) struct Mailbox<'a> {
    pub db: &'a Connection,
    pub run: Uuid,
    pub active: bool,
    pub worker: Option<(Uuid, Uuid)>,
}

struct Message {
    seq: u64,
    id: String,
    task: String,
    session: String,
    parent: Option<String>,
    body: String,
    options: String,
    created: u64,
    seen: Option<u64>,
}

const SELECT: &str =
    "SELECT seq,id,dispatch,session,parent,body,options,created,seen FROM run_mail WHERE run=?1";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        seq: r.get(0)?,
        id: r.get(1)?,
        task: r.get(2)?,
        session: r.get(3)?,
        parent: r.get(4)?,
        body: r.get(5)?,
        options: r.get(6)?,
        created: r.get(7)?,
        seen: r.get(8)?,
    })
}

impl Message {
    fn public(&self, run: Uuid) -> io::Result<Value> {
        let worker = format!("dispatch:{}", self.task);
        let coordinator = format!("run:{run}");
        let (from, to, subject, kind) = if self.parent.is_none() {
            (worker, coordinator, "Question", "question")
        } else {
            (coordinator, worker, "Re: Question", "status")
        };
        let options: Vec<String> = serde_json::from_str(&self.options)?;
        Ok(json!({"id":self.id,"sequence":self.seq,"run_id":run,
            "thread_id":self.parent.as_ref().unwrap_or(&self.id),
            "from_handle":from,"to_handle":to,"subject":subject,"type":kind,
            "body":self.body,"options":options,"created_at":self.created,"read_at":self.seen}))
    }

    fn recipient(&self, worker: Option<(Uuid, Uuid)>) -> bool {
        match worker {
            None => self.parent.is_none(),
            Some((task, session)) => {
                self.parent.is_some()
                    && self.task == task.to_string()
                    && self.session == session.to_string()
            }
        }
    }
}

fn validate_text(text: &str) -> io::Result<()> {
    if text.trim().is_empty() || text.len() > BODY_LIMIT || text.contains('\0') {
        return Err(invalid("Use a nonempty message of at most 8192 bytes"));
    }
    Ok(())
}

fn suggested(raw: Option<&str>) -> io::Result<String> {
    let Some(raw) = raw else {
        return Ok("[]".into());
    };
    if raw.len() > 2048 {
        return Err(invalid("Options exceed 2048 bytes"));
    }
    let items: Vec<_> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty()
        || items.len() > 16
        || items.iter().any(|s| s.len() > 256 || s.contains('\0'))
    {
        return Err(invalid(
            "Use up to 16 comma-separated options of at most 256 bytes each",
        ));
    }
    Ok(serde_json::to_string(&items)?)
}

fn unavailable() -> io::Error {
    invalid("Message is unavailable in this mailbox")
}

impl Mailbox<'_> {
    fn get(&self, id: Uuid) -> io::Result<Message> {
        self.db
            .query_row(
                &format!("{SELECT} AND id=?2"),
                params![self.run.to_string(), id.to_string()],
                row,
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(unavailable)
    }

    fn answer(&self, question: &Message) -> io::Result<Option<Message>> {
        self.db
            .query_row(
                &format!("{SELECT} AND parent=?2 AND dispatch=?3 AND session=?4"),
                params![
                    self.run.to_string(),
                    question.id,
                    question.task,
                    question.session
                ],
                row,
            )
            .optional()
            .map_err(db_err)
    }

    fn mark_read(&self, id: &str, stamp: u64) -> io::Result<bool> {
        Ok(self
            .db
            .execute(
                "UPDATE run_mail SET seen=? WHERE run=? AND id=? AND seen IS NULL",
                params![stamp, self.run.to_string(), id],
            )
            .map_err(db_err)?
            == 1)
    }

    fn ensure_active(&self, task: Uuid, session: Uuid) -> io::Result<()> {
        if !self.active || binding(self.db, self.run, task, true)? != session {
            return Err(invalid("The run or dispatch is no longer active"));
        }
        Ok(())
    }

    pub fn ask(&self, request: Uuid, text: &str, options: Option<&str>) -> io::Result<Value> {
        validate_text(text)?;
        let options = suggested(options)?;
        let (task, session) = self.worker.ok_or_else(unavailable)?;
        let existing = self
            .db
            .query_row(
                &format!("{SELECT} AND request=?2"),
                params![self.run.to_string(), request.to_string()],
                row,
            )
            .optional()
            .map_err(db_err)?;
        let id = if let Some(message) = existing {
            if message.task != task.to_string()
                || message.session != session.to_string()
                || message.body != text
                || message.options != options
            {
                return Err(invalid(
                    "That request ID already identifies a different question",
                ));
            }
            message.id.parse().map_err(io::Error::other)?
        } else {
            self.ensure_active(task, session)?;
            let id = Uuid::new_v4();
            self.db.execute(
                "INSERT INTO run_mail(id,run,dispatch,session,request,body,options,created) VALUES(?,?,?,?,?,?,?,?)",
                params![id.to_string(),self.run.to_string(),task.to_string(),session.to_string(),request.to_string(),text,options,now()],
            ).map_err(db_err)?;
            id
        };
        self.resume(id)
    }

    pub fn resume(&self, id: Uuid) -> io::Result<Value> {
        let (task, session) = self.worker.ok_or_else(unavailable)?;
        let question = self.get(id)?;
        if question.parent.is_some()
            || question.task != task.to_string()
            || question.session != session.to_string()
        {
            return Err(unavailable());
        }
        let answer = self.answer(&question)?;
        if let Some(message) = &answer {
            self.mark_read(&message.id, now())?;
        } else {
            self.ensure_active(task, session)?;
        }
        Ok(
            json!({"messageId":id,"threadId":id,"pending":answer.is_none(),
            "answer":answer.as_ref().map(|m| &m.body),"answerMessageId":answer.as_ref().map(|m| &m.id),
            "timedOut":false,"cancelled":false,"connectionLost":false}),
        )
    }

    pub fn reply(&self, id: Uuid, body: &str) -> io::Result<Value> {
        self.reply_with_id(id, body, Uuid::new_v4())
    }

    /// A peer relay commits the original answer ID and its delivery receipt
    /// in the same transaction. Local replies still choose a fresh UUID.
    pub(in crate::chat) fn reply_with_id(
        &self,
        id: Uuid,
        body: &str,
        answer: Uuid,
    ) -> io::Result<Value> {
        validate_text(body)?;
        if answer.is_nil() || answer == id {
            return Err(invalid("Choose a distinct answer ID"));
        }
        let question = self.get(id)?;
        if question.parent.is_some() || self.worker.is_some() {
            return Err(unavailable());
        }
        let (answer, duplicate) = match self.answer(&question)? {
            Some(answer) if answer.body == body => (answer, true),
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "The question already has a different answer",
                ));
            }
            None => {
                let task = question.task.parse().map_err(io::Error::other)?;
                let session = question.session.parse().map_err(io::Error::other)?;
                self.ensure_active(task, session)?;
                self.db.execute(
                    "INSERT INTO run_mail(id,run,dispatch,session,parent,body,options,created) VALUES(?,?,?,?,?,?,'[]',?)",
                    params![answer.to_string(),self.run.to_string(),question.task,question.session,question.id,body,now()],
                ).map_err(db_err)?;
                self.mark_read(&question.id, now())?;
                (self.get(answer)?, false)
            }
        };
        Ok(
            json!({"duplicate":duplicate,"message":answer.public(self.run)?,
            "question":{"message_id":question.id,"run_id":self.run,"dispatch_id":question.task,
                        "status":"answered","answer_message_id":answer.id,"answer_body":answer.body}}),
        )
    }

    pub fn ack(&self, id: Uuid) -> io::Result<Value> {
        if !self.get(id)?.recipient(self.worker) {
            return Err(unavailable());
        }
        let changed = self.mark_read(&id.to_string(), now())?;
        Ok(json!({"acknowledged":id,"changed":changed,"messages":[],"count":0}))
    }

    pub fn inbox(&self, whole_run: bool, before: Option<u64>, limit: u16) -> io::Result<Value> {
        self.page(whole_run, before, limit, false, false, None)
    }

    pub fn check(
        &self,
        peek: bool,
        all: bool,
        types: Option<&str>,
        limit: u16,
    ) -> io::Result<Value> {
        self.page(false, None, limit, !all, !peek && !all, types)
    }

    fn page(
        &self,
        whole_run: bool,
        before: Option<u64>,
        limit: u16,
        unread: bool,
        consume: bool,
        types: Option<&str>,
    ) -> io::Result<Value> {
        if !(1..=100).contains(&limit) || before.is_some_and(|n| n == 0 || n > i64::MAX as u64) {
            return Err(invalid("Use a positive cursor and a page size of 1 to 100"));
        }
        let (mut questions, mut answers) = (types.is_none(), types.is_none());
        if let Some(types) = types {
            for kind in types.split(',').map(str::trim) {
                match kind {
                    "question" => questions = true,
                    "status" => answers = true,
                    _ => return Err(invalid("Unknown run message type")),
                }
            }
        }
        let worker = self
            .worker
            .map(|(task, session)| (task.to_string(), session.to_string()));
        let sort = if unread { "ASC" } else { "DESC" };
        let sql = format!(
            "{SELECT}
            AND (?2 IS NULL OR seq < ?2) AND (?3=0 OR seen IS NULL)
            AND ((parent IS NULL AND ?4 AND ?5 IS NULL) OR
                (parent IS NOT NULL AND ?6 AND (?7 OR (dispatch=?5 AND session=?8))))
            ORDER BY seq {sort} LIMIT ?9"
        );
        let mut stmt = self.db.prepare(&sql).map_err(db_err)?;
        let messages = stmt
            .query_map(
                params![
                    self.run.to_string(),
                    before,
                    unread,
                    questions,
                    worker.as_ref().map(|w| &w.0),
                    answers,
                    whole_run,
                    worker.as_ref().map(|w| &w.1),
                    limit + 1
                ],
                row,
            )
            .map_err(db_err)?;
        let mut bytes = 0;
        let mut rows = vec![];
        let mut ids = vec![];
        let mut more = false;
        let read_at = now();
        for message in messages {
            let mut message = message.map_err(db_err)?;
            if consume {
                message.seen = Some(read_at);
            }
            let value = message.public(self.run)?;
            bytes += serde_json::to_vec(&value)?.len();
            if rows.len() >= limit as usize || bytes > PAGE_LIMIT {
                more = true;
                break;
            }
            ids.push(message.id);
            rows.push(value);
        }
        drop(stmt);
        if consume {
            for id in ids {
                self.mark_read(&id, read_at)?;
            }
        }
        let cursor = if more && !unread {
            rows.last().map(|r| &r["sequence"])
        } else {
            None
        };
        Ok(json!({"count":rows.len(),"messages":rows,"hasMore":more,"nextBefore":cursor}))
    }
}
