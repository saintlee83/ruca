//! A Skip advances only a marker for a previewed personal Codex card.
//! This path has no provider executable, input, answer or queue operation.
use super::*;
use ruca_sessions::chat::{async_questions::Card, find::shared::Read};

const REFRESH: Fault = (
    "question_changed",
    "Review this conversation's current asynchronous questions again",
);

fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => DENIED,
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::AlreadyExists => REFRESH,
        _ => UNAVAILABLE,
    }
}

fn displayable(card: &Card) -> bool {
    // Do not silently change a title or choice before asking for confirmation.
    card.questions.iter().all(|q| {
        std::iter::once(&q.title)
            .chain(&q.options)
            .all(|text| ruca_workspace::redact::shown(text) == *text)
    })
}

impl Grants {
    pub(super) fn async_question_request(
        &self,
        store: &Store,
        id: Uuid,
        command: Command,
    ) -> Result<Value, Fault> {
        let preview = self.async_questions.get(&id).ok_or(DENIED)?;
        let target = self.native_target(id).map_err(fault)?;
        let scope = self
            .scopes
            .iter()
            .find(|s| s.share.session_cwd == target.workspace())
            .ok_or(DENIED)?;
        let _guard = scope.hold_registration(store).map_err(|_| DENIED)?;
        scope.active(store)?;
        match command {
            AsyncQuestions {} => {
                let (snapshot, card) = {
                    let chats = self.db.lock(UNAVAILABLE)?;
                    self.require_account(&chats, id)?;
                    let snapshot = target
                        .shared_snapshot(&chats, Read::Summary)
                        .map_err(fault)?;
                    let card = target.async_questions(&chats).map_err(fault)?;
                    (snapshot, card)
                };
                if let Some(current) = &card {
                    if current.session_id != id
                        || !ruca_remote::agent_chat::valid_async_item(&current.item_id)
                    {
                        return Err(UNAVAILABLE);
                    }
                    if !displayable(current) {
                        return Err((
                            "question_private",
                            "Review these questions locally on the host",
                        ));
                    }
                }
                // A replacement card can arrive on the same running turn.
                // Recheck the card itself as well as the chat snapshot.
                let chats = self.db.lock(UNAVAILABLE)?;
                self.require_account(&chats, id)?;
                target.confirm_snapshot(&chats, &snapshot).map_err(fault)?;
                if target.async_questions(&chats).map_err(fault)? != card {
                    return Err(REFRESH);
                }
                crate::files::check_root(&scope.share)?;
                if let Some(current) = &card {
                    // CLI invocations have separate sockets. Keep just one item ID
                    // per exact grant for this host process, never card text.
                    *preview.lock().map_err(|_| UNAVAILABLE)? = Some(current.item_id.clone());
                }
                Ok(json!({
                    "sessionId": id,
                    "worktreeId": crate::agents::workspace_id(&scope.share),
                    "provider": snapshot.value["provider"],
                    "createdMs": snapshot.value["createdMs"],
                    "card": card,
                }))
            }
            SkipAsyncQuestions { item_id } => {
                if !ruca_remote::agent_chat::valid_async_item(&item_id) {
                    return Err(INVALID);
                }
                let chats = self.db.lock(UNAVAILABLE)?;
                self.require_account(&chats, id)?;
                if preview.lock().map_err(|_| UNAVAILABLE)?.as_deref() != Some(item_id.as_str()) {
                    return Err(REFRESH);
                }
                crate::files::check_root(&scope.share)?;
                // The journal rechecks the exact item and original worker
                // atomically. Retain the key for a lost result, including
                // after an empty refresh. A newer card invalidates the retry.
                target
                    .skip_async_questions(&chats, &item_id)
                    .map_err(fault)?;
                Ok(json!({"ok":true}))
            }
            _ => Err(INVALID),
        }
    }
}
