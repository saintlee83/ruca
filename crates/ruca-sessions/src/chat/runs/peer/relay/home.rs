//! The owner's copy is separate from local run mail. A remote UUID never
//! identifies a local task. Both host keys and the exact launch scope every
//! receipt, including a reply whose network acknowledgment was lost.
use super::*;

pub struct Home {
    scope: Vec<u8>,
    target: Address,
}

fn transaction(chats: &Chats) -> io::Result<Transaction<'_>> {
    let tx =
        Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate).map_err(db_err)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_peer_home_questions(
            scope BLOB NOT NULL, sequence INTEGER NOT NULL, question TEXT NOT NULL,
            payload TEXT NOT NULL, PRIMARY KEY(scope,sequence), UNIQUE(scope,question));
         CREATE TABLE IF NOT EXISTS run_peer_home_replies(
            scope BLOB NOT NULL, sequence INTEGER NOT NULL, question TEXT NOT NULL,
            answer TEXT PRIMARY KEY, body TEXT NOT NULL, state TEXT NOT NULL);
         CREATE UNIQUE INDEX IF NOT EXISTS run_peer_home_sequence
             ON run_peer_home_replies(scope,sequence) WHERE state!='rejected';
         CREATE UNIQUE INDEX IF NOT EXISTS run_peer_home_answer
             ON run_peer_home_replies(scope,question) WHERE state!='rejected';",
    )
    .map_err(db_err)?;
    Ok(tx)
}

impl Home {
    pub fn new(local: &str, peer: &str, target: Address) -> io::Result<Self> {
        if local.is_empty() || peer.is_empty() || local == peer || !target.valid() {
            return Err(denied());
        }
        let identity = serde_json::to_vec(&(
            "ruca.worker-mail.v1",
            local,
            peer,
            target.run,
            target.dispatch,
            target.session,
        ))?;
        Ok(Self {
            scope: digest(&SHA256, &identity).as_ref().to_vec(),
            target,
        })
    }

    /// Do not acknowledge or offer replies for a skipped page. A restore
    /// of the home can always rebuild the prefix by pulling from zero.
    pub fn ingest(&self, chats: &Chats, page: &Page) -> io::Result<usize> {
        if page.address() != self.target
            || page.after_sequence > MAX_SEQUENCE
            || page.acknowledged_through > MAX_SEQUENCE
            || page.items.len() > 16
            || (page.has_more && page.items.is_empty())
            || serde_json::to_vec(page)?.len() > MAX_PAGE
        {
            return Err(denied());
        }
        let tx = transaction(chats)?;
        let mut through: u64 = tx
            .query_row(
                "SELECT coalesce(max(sequence),0) FROM run_peer_home_questions WHERE scope=?",
                [&self.scope],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if page.after_sequence > through {
            return Err(invalid(
                "A relay page is missing. Pull from sequence zero to rebuild the inbox",
            ));
        }
        let mut cursor = page.after_sequence;
        let mut added = 0;
        for item in &page.items {
            item.check()?;
            if item.sequence != cursor + 1 || item.sequence > MAX_SEQUENCE {
                return Err(invalid("Relay questions are out of order"));
            }
            cursor = item.sequence;
            let content = serde_json::to_string(item)?;
            if item.sequence <= through {
                let same: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM run_peer_home_questions
                         WHERE scope=? AND sequence=? AND question=? AND payload=?)",
                        params![
                            self.scope,
                            item.sequence,
                            item.message_id.to_string(),
                            content
                        ],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if !same {
                    return Err(denied());
                }
            } else {
                let n = tx.execute(
                    "INSERT OR IGNORE INTO run_peer_home_questions(scope,sequence,question,payload)
                     VALUES(?,?,?,?)",
                    params![self.scope,item.sequence,item.message_id.to_string(),content],
                ).map_err(db_err)?;
                if n != 1 {
                    return Err(denied());
                }
                through = item.sequence;
                added += 1;
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(added)
    }

    pub fn proof(&self, chats: &Chats, through: u64) -> io::Result<Uuid> {
        if !(1..=MAX_SEQUENCE).contains(&through) {
            return Err(denied());
        }
        let tx = transaction(chats)?;
        let id: String = tx
            .query_row(
                "SELECT question FROM run_peer_home_questions WHERE scope=? AND sequence=?",
                params![self.scope, through],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("Pull the complete page before acknowledging it"))?;
        id.parse().map_err(io::Error::other)
    }

    /// Reserve exactly one unconfirmed answer per dispatch before sending.
    /// A retry may omit the text. Any supplied text must match byte for byte.
    pub fn prepare(
        &self,
        chats: &Chats,
        question: Uuid,
        request: Uuid,
        body: Option<&str>,
    ) -> io::Result<Reply> {
        let tx = transaction(chats)?;
        let existing:Option<(u64,String,String,bool,String)> = tx.query_row(
            "SELECT sequence,question,body,scope=?,state FROM run_peer_home_replies WHERE answer=?",
            params![self.scope,request.to_string()],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
        ).optional().map_err(db_err)?;
        if let Some((sequence, id, saved, same, state)) = existing {
            if !same
                || id != question.to_string()
                || body.is_some_and(|s| s != saved)
                || state == "rejected"
            {
                return Err(invalid(
                    "This request ID belongs to a different or rejected reply",
                ));
            }
            return Ok(Reply {
                sequence,
                question,
                message_id: request,
                body: saved,
            });
        }
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM run_peer_home_questions WHERE scope=? AND question=?)",
                params![self.scope, question.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !exists {
            return Err(invalid("Pull this worker's question before answering"));
        }
        let pending:bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM run_peer_home_replies WHERE scope=? AND state='pending')",
            [&self.scope],|r|r.get(0),
        ).map_err(db_err)?;
        if pending {
            return Err(invalid(
                "Retry the unconfirmed answer using its original request ID first",
            ));
        }
        let previous:u64 = tx.query_row(
            "SELECT coalesce(max(sequence),0) FROM run_peer_home_replies WHERE scope=? AND state='sent'",
            [&self.scope],|r|r.get(0),
        ).map_err(db_err)?;
        let reply = Reply {
            sequence: previous + 1,
            question,
            message_id: request,
            body: body
                .ok_or_else(|| invalid("Supply an answer for a new request"))?
                .to_owned(),
        };
        reply.check()?;
        let n = tx.execute(
            "INSERT OR IGNORE INTO run_peer_home_replies(scope,sequence,question,answer,body,state)
             VALUES(?,?,?,?,?,'pending')",
            params![self.scope,reply.sequence,question.to_string(),request.to_string(),reply.body],
        ).map_err(db_err)?;
        if n != 1 {
            return Err(invalid("This question already has an answer"));
        }
        tx.commit().map_err(db_err)?;
        Ok(reply)
    }

    pub fn confirm(&self, chats: &Chats, reply: &Reply) -> io::Result<()> {
        self.finish(chats, reply, "sent")
    }

    /// Only a sealed refusal from the intended attachment can free the
    /// sequence. Timeouts and network errors leave the outbox intact.
    pub fn reject(&self, chats: &Chats, reply: &Reply) -> io::Result<()> {
        self.finish(chats, reply, "rejected")
    }

    fn finish(&self, chats: &Chats, reply: &Reply, state: &str) -> io::Result<()> {
        let tx = transaction(chats)?;
        let n = tx
            .execute(
                "UPDATE run_peer_home_replies SET state=?1
             WHERE scope=?2 AND sequence=?3 AND question=?4 AND answer=?5 AND body=?6
              AND state IN ('pending',?1)",
                params![
                    state,
                    self.scope,
                    reply.sequence,
                    reply.question.to_string(),
                    reply.message_id.to_string(),
                    reply.body
                ],
            )
            .map_err(db_err)?;
        if n != 1 {
            return Err(denied());
        }
        tx.commit().map_err(db_err)
    }
}
