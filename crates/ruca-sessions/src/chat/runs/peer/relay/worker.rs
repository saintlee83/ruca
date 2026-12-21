use super::*;

// Mailbox seq is shared by all runs. Assign a stable, gap-free number only
// to questions actually offered to this worker's home. Do not copy unrelated
// mail, local replies or provider output into a peer stream.
fn install(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_peer_questions(
            session TEXT NOT NULL, sequence INTEGER NOT NULL, source INTEGER NOT NULL UNIQUE,
            question TEXT NOT NULL UNIQUE, fingerprint BLOB NOT NULL, acknowledged INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(session,sequence));
         CREATE TABLE IF NOT EXISTS run_peer_answers(
            session TEXT NOT NULL, sequence INTEGER NOT NULL, question TEXT NOT NULL UNIQUE,
            answer TEXT NOT NULL UNIQUE, PRIMARY KEY(session,sequence));",
    ).map_err(db_err)
}

fn checked_through(db: &Connection, session: Uuid) -> io::Result<u64> {
    db.query_row(
        "SELECT coalesce(max(sequence),0) FROM run_peer_questions WHERE session=? AND acknowledged=1",
        [session.to_string()], |r| r.get(0),
    ).map_err(db_err)
}

fn question(row: &rusqlite::Row<'_>, sequence: u64) -> io::Result<(u64, Question)> {
    let id: String = row.get(1).map_err(db_err)?;
    let options: String = row.get(3).map_err(db_err)?;
    let item = Question {
        sequence,
        message_id: id.parse().map_err(io::Error::other)?,
        body: row.get(2).map_err(db_err)?,
        options: serde_json::from_str(&options)?,
        created_at: row.get(4).map_err(db_err)?,
    };
    item.check()?;
    Ok((row.get(0).map_err(db_err)?, item))
}

impl Approval {
    fn relay_target(&self, runs: &Runs<'_>, target: Address) -> io::Result<()> {
        if !target.valid() || self.run != target.run || self.task != target.dispatch {
            return Err(denied());
        }
        let claim = self.claim(runs.db())?.ok_or_else(denied)?;
        if claim.session != target.session.to_string()
            || !claim.matches(&runs.read_task(self.run, self.task)?)
        {
            return Err(denied());
        }
        Ok(())
    }

    pub fn pull(
        &self,
        runs: &Runs<'_>,
        target: Address,
        after: u64,
        replay: bool,
        limit: u16,
    ) -> io::Result<Page> {
        if after > MAX_SEQUENCE || (replay && after != 0) || !(1..=16).contains(&limit) {
            return Err(invalid(
                "Use one relay cursor and a page of 1 to 16 questions",
            ));
        }
        storage::install(runs.db())?;
        let tx = runs.write()?;
        self.relay_target(runs, target)?;
        install(&tx)?;
        let session = target.session.to_string();
        let acknowledged = checked_through(&tx, target.session)?;
        let cursor = if replay { acknowledged } else { after };
        let last: u64 = if cursor == 0 {
            0
        } else {
            tx.query_row(
                "SELECT source FROM run_peer_questions WHERE session=? AND sequence=?",
                params![session, cursor],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?
        };
        let mut page = Page {
            dispatch_id: self.task,
            run_id: self.run,
            session_id: target.session,
            after_sequence: cursor,
            acknowledged_through: acknowledged,
            has_more: false,
            items: Vec::new(),
        };
        let mut bytes = 1024;
        {
            let mut query = tx
                .prepare(
                    "SELECT seq,id,body,options,created FROM run_mail
                 WHERE run=? AND dispatch=? AND session=? AND parent IS NULL AND seq>?
                 ORDER BY seq LIMIT ?",
                )
                .map_err(db_err)?;
            let mut rows = query
                .query(params![
                    self.run.to_string(),
                    self.task.to_string(),
                    session,
                    last,
                    limit + 1
                ])
                .map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let sequence = cursor + page.items.len() as u64 + 1;
                let (source, item) = question(row, sequence)?;
                let content = serde_json::to_vec(&item)?;
                bytes += content.len() + 1;
                if bytes > MAX_PAGE || page.items.len() >= usize::from(limit) {
                    if page.items.is_empty() {
                        return Err(invalid("Question exceeds relay limit"));
                    }
                    page.has_more = true;
                    break;
                }
                let identity = digest(&SHA256, &content);
                let fingerprint = identity.as_ref();
                let id = item.message_id.to_string();
                let fields = params![session, sequence, source, id, fingerprint];
                tx.execute(
                    "INSERT OR IGNORE INTO run_peer_questions(session,sequence,source,question,fingerprint)
                     VALUES(?,?,?,?,?)",fields,
                ).map_err(db_err)?;
                let same: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM run_peer_questions
                      WHERE session=? AND sequence=? AND source=? AND question=? AND fingerprint=?)",
                    fields,|r|r.get(0),
                ).map_err(db_err)?;
                if !same {
                    return Err(denied());
                }
                page.items.push(item);
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(page)
    }

    pub fn acknowledge(
        &self,
        runs: &Runs<'_>,
        target: Address,
        through: u64,
        message: Uuid,
    ) -> io::Result<Value> {
        if !(1..=MAX_SEQUENCE).contains(&through) || message.is_nil() {
            return Err(invalid("Use an offered question and a positive sequence"));
        }
        let tx = runs.write()?;
        self.relay_target(runs, target)?;
        install(&tx)?;
        let session = target.session.to_string();
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM run_peer_questions
             WHERE session=? AND sequence=? AND question=?)",
                params![session, through, message.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !exists {
            return Err(denied());
        }
        let last = checked_through(&tx, target.session)?;
        if through > last {
            let changed = tx
                .execute(
                    "UPDATE run_peer_questions SET acknowledged=1
                 WHERE session=? AND sequence>? AND sequence<=? AND acknowledged=0",
                    params![session, last, through],
                )
                .map_err(db_err)?;
            if changed as u64 != through - last {
                return Err(denied());
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(
            json!({"dispatchId":self.task,"runId":self.run,"sessionId":target.session,
            "messageId":message,"acknowledgedThrough":through}),
        )
    }

    /// A reply may only be attached to an actual question on the original
    /// live mailbox. A duplicate can be confirmed even after the dock closes.
    pub fn import_reply(
        &self,
        runs: &Runs<'_>,
        target: Address,
        item: &Reply,
    ) -> io::Result<Value> {
        item.check()?;
        self.relay_target(runs, target)?;
        runs.reconcile_worker(self.run, self.task)?;
        storage::install(runs.db())?;
        let tx = runs.write()?;
        self.relay_target(runs, target)?;
        install(&tx)?;
        let session = target.session.to_string();
        let question_id = item.question.to_string();
        let answer_id = item.message_id.to_string();
        let source_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM run_peer_questions p JOIN run_mail m
              ON p.source=m.seq AND p.question=m.id AND p.session=m.session
              WHERE m.run=? AND m.dispatch=? AND m.session=? AND m.id=? AND m.parent IS NULL)",
                params![
                    self.run.to_string(),
                    self.task.to_string(),
                    session,
                    question_id
                ],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !source_exists {
            return Err(denied());
        }
        let through: u64 = tx
            .query_row(
                "SELECT coalesce(max(sequence),0) FROM run_peer_answers WHERE session=?",
                [&session],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let imported = if item.sequence <= through {
            let same: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM run_peer_answers p JOIN run_mail m
                   ON m.id=p.answer AND m.parent=p.question AND m.session=p.session
                   WHERE p.session=? AND p.sequence=? AND p.question=? AND p.answer=?
                    AND m.run=? AND m.dispatch=? AND m.body=?)",
                    params![
                        session,
                        item.sequence,
                        question_id,
                        answer_id,
                        self.run.to_string(),
                        self.task.to_string(),
                        item.body
                    ],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if !same {
                return Err(denied());
            }
            0
        } else {
            if item.sequence != through + 1 {
                return Err(invalid("Relay sequence gap"));
            }
            if storage::binding(&tx, self.run, self.task, true)? != target.session {
                return Err(denied());
            }
            let used: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM run_mail WHERE id=? OR parent=?)",
                    params![answer_id, question_id],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if used {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let mailbox = storage::Mailbox {
                db: &tx,
                run: self.run,
                active: true,
                worker: None,
            };
            mailbox.reply_with_id(item.question, &item.body, item.message_id)?;
            tx.execute(
                "INSERT INTO run_peer_answers(session,sequence,question,answer) VALUES(?,?,?,?)",
                params![session, item.sequence, question_id, answer_id],
            )
            .map_err(db_err)?;
            1
        };
        tx.commit().map_err(db_err)?;
        Ok(
            json!({"dispatchId":self.task,"runId":self.run,"sessionId":target.session,
            "questionId":item.question,"messageId":item.message_id,
            "acknowledgedThrough":item.sequence,"imported":imported}),
        )
    }
}
