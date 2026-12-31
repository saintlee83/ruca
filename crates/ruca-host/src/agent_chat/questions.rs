//! The separate question grant never opens message history, queues or tool approvals.
use super::*;
use std::{thread, time::Duration};

fn fault(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::TimedOut => (
            "question_unconfirmed",
            "Claude did not confirm this choice. Retry with the same request UUID.",
        ),
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => DENIED,
        _ => UNAVAILABLE,
    }
}

impl Grants {
    fn with_question<T>(
        &self,
        store: &Store,
        id: Uuid,
        action: impl FnOnce(&Chats) -> io::Result<T>,
    ) -> Result<T, Fault> {
        let target = self.questions.get(&id).ok_or(DENIED)?;
        let chats = self.db.lock(UNAVAILABLE)?;
        self.require_account(&chats, id)?;
        let info = chats.info(id).map_err(|_| DENIED)?;
        let grant = self
            .scopes
            .iter()
            .find(|g| g.share.session_cwd == info.cwd)
            .ok_or(DENIED)?;
        let _hold = grant.hold_registration(store).map_err(|_| DENIED)?;
        grant.active(store)?;
        if &chats.question_target(id).map_err(|_| DENIED)? != target {
            return Err(DENIED);
        }
        action(&chats).map_err(fault)
    }

    pub(super) fn question_request(
        &self,
        store: &Store,
        id: Uuid,
        method: &str,
        params: Value,
    ) -> Result<Value, Fault> {
        if !self.questions.contains_key(&id) {
            return Err(DENIED);
        }
        let command: Command =
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        match command {
            CurrentRequests { version, cursor } => self.with_question(store, id, |chats| {
                requests::view(
                    id,
                    "question",
                    chats.pending_questions(id)?,
                    version,
                    cursor,
                )
            }),
            Questions {} => {
                let offers = self.with_question(store, id, |chats| chats.pending_questions(id))?;
                Ok(json!({"sessionId":id, "questions":offers}))
            }
            RespondToQuestion {
                turn_id,
                item_id,
                expected_revision,
                option_id,
                request_id,
            } => {
                let submission = self.with_question(store, id, |chats| {
                    chats.select_question(
                        id,
                        turn_id,
                        item_id,
                        expected_revision,
                        &option_id,
                        request_id,
                    )
                })?;
                // Leave cancellation and unrelated chats available while waiting for Claude.
                while !self.with_question(store, id, |chats| submission.confirmed(chats))? {
                    thread::sleep(Duration::from_millis(25));
                }
                let receipt = self.with_question(store, id, |chats| submission.receipt(chats))?;
                Ok(json!(receipt))
            }
            _ => Err(INVALID),
        }
    }
}
