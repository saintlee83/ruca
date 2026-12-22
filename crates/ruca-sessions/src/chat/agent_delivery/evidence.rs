//! Observe only the card or worker the durable send names. No answer, tool
//! output, provider error or later conversation content enters this result.
use super::*;
use crate::State;

impl Receipt {
    fn verdict(&self, chats: &Chats) -> io::Result<Value> {
        let db = &chats.db;
        if epoch(db, self.chat)? != self.epoch
            || (self.native.is_some() && chats.thread(self.chat)? != self.native)
        {
            return Ok(json!({"status":"fenced","reason":"context_replaced"}));
        }
        let chat = self.chat.to_string();
        let operation = self.operation.to_string();
        let Some(number) = chats.queue_receipt(self.chat, self.operation)? else {
            if !self.queued {
                return Ok(json!({"status":"unproven","reason":"admission_missing"}));
            }
            let pending = db
                .query_row(
                    "SELECT prompt,image_ids FROM chat_prompts WHERE chat=? AND id=?",
                    params![chat, operation],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(db_err)?;
            return Ok(match pending {
                Some((text, images)) if images == "[]" && hash(&text) == self.fingerprint => {
                    json!({"status":"timed_out","stage":"queued"})
                }
                Some(_) => json!({"status":"unproven","reason":"edited"}),
                None => json!({"status":"unproven","reason":"removed"}),
            });
        };
        let (session, state, images): (String, String, String) = db
            .query_row(
                "SELECT session,state,image_ids FROM turns WHERE number=? AND chat=?",
                params![number, chat],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_err)?;
        let shared = session != operation;
        let original: Option<String> = if !shared {
            db.query_row(
                "SELECT prompt FROM turns WHERE number=? AND chat=? AND session=?",
                params![number, chat, operation],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
        } else if self.queued
            && db
                .table_exists(None, "chat_queue_batch_items")
                .map_err(db_err)?
        {
            // A queue batch preserves exact byte ranges. The combined prompt
            // can include literal copies of its own separators.
            db.query_row(
                "SELECT CAST(substr(CAST(t.prompt AS BLOB),i.start_byte+1,i.size) AS TEXT)
                 FROM chat_queue_batch_items i JOIN chat_queue_batches b ON b.request=i.request
                 JOIN turns t ON t.number=b.turn AND t.session=b.session AND t.chat=b.chat
                 WHERE i.item=? AND b.turn=? AND b.chat=? AND b.session=?",
                params![operation, number, chat, session],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
        } else {
            None
        };
        if images != "[]" || original.is_none_or(|text| hash(&text) != self.fingerprint) {
            return Ok(json!({"status":"unproven","reason":"edited"}));
        }
        let turn = if shared { "shared" } else { "own" };
        let outcome = match state.as_str() {
            "queued" => return Ok(json!({"status":"timed_out","stage":"submitted"})),
            "running" => return Ok(json!({"status":"timed_out","stage":"turn_running"})),
            "completed" => "success",
            "canceled" | "cancelled" | "stopped" => "cancellation",
            "failed" | "interrupted" => {
                // A provider may fail when its owner stops the session.
                // Do not report that race as a genuine model failure.
                let end = chats
                    .store
                    .open(session.parse().map_err(io::Error::other)?)
                    .and_then(|worker| Ok((worker.info()?.state, worker.stop_requested()?)));
                match end {
                    Ok((State::Stopped, _)) => "cancellation",
                    Ok((State::Starting | State::Running, true)) => {
                        return Ok(json!({"status":"timed_out","stage":"turn_running"}));
                    }
                    _ if state == "failed" => "failure",
                    _ => return Ok(json!({"status":"unproven","reason":"interrupted"})),
                }
            }
            _ => return Ok(json!({"status":"unproven","reason":"unread"})),
        };
        Ok(json!({"status":"done","turn":turn,"outcome":outcome}))
    }
}

impl Chats {
    /// One observation only. The socket owns the deadline, cancellation and
    /// the repeated grant checks between samples.
    pub fn observe_agent_send(&self, access: Access<'_>, request: Uuid) -> io::Result<Value> {
        if self.agent_send_chat(access.runtime, request)? != access.chat {
            return Err(denied());
        }
        let receipt = Receipt::load(&self.db, &access, request)?.ok_or_else(denied)?;
        if let Some(number)=self.queue_receipt(receipt.chat,receipt.operation)?
            && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE number=? AND chat=? AND state IN ('queued','running'))",
                params![number,receipt.chat.to_string()], |r|r.get::<_,bool>(0)
            ).map_err(db_err)?
        {
            self.reconcile(receipt.chat)?;
        }
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let (_, binding) = access.check(self)?;
        if receipt.binding != binding {
            return Err(denied());
        }
        let mut result = receipt.verdict(self)?;
        tx.commit().map_err(db_err)?;
        result["requestId"] = json!(request);
        result["orcaSessionId"] = json!(receipt.chat);
        Ok(result)
    }
}
