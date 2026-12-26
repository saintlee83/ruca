//! Continue a particular interrupted reply only once, on its own provider
//! thread. A normal message or another client's continuation supersedes it.

use super::{Admission, Chats, Connection, Conversation, Provider, Turn, Uuid, db_err, params};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) const MESSAGE: &str = "Your previous reply was interrupted. Check whether your last action completed before continuing. Do not repeat completed work. Continue where you left off.";

/// The immutable target of an explicit Continue action. Keep it through
/// retries instead of looking up a fresh latest turn when the request runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterruptedTurn {
    chat: Uuid,
    number: u64,
    session: Uuid,
    state: String,
    provider: Provider,
    thread: String,
    account: Option<String>,
    workspace: PathBuf,
}

impl Turn {
    pub fn was_interrupted(&self) -> bool {
        matches!(
            self.state.as_str(),
            "interrupted" | "canceled" | "cancelled" | "stopped"
        )
    }
}

impl InterruptedTurn {
    /// No new thread can recover the prior work. Only a resumable native
    /// conversation with its saved provider session may offer Continue.
    pub fn new(conversation: &Conversation, turn: &Turn, thread: &str) -> Option<Self> {
        if conversation.imported.is_some()
            || conversation.account.as_ref().is_some_and(|a| !a.active)
            || conversation.id.is_nil()
            || turn.session.is_nil()
            || turn.number == 0
            || !turn.was_interrupted()
            || !conversation.provider.valid_session(thread)
            || thread.parse::<Uuid>().is_ok_and(|id| id.is_nil())
        {
            return None;
        }
        Some(Self {
            chat: conversation.id,
            number: turn.number,
            session: turn.session,
            state: turn.state.clone(),
            provider: conversation.provider,
            thread: thread.to_owned(),
            account: conversation.account.as_ref().map(|a| a.name.clone()),
            workspace: conversation.cwd.clone(),
        })
    }

    pub fn chat(&self) -> Uuid {
        self.chat
    }
    pub fn number(&self) -> u64 {
        self.number
    }
    pub(super) fn session(&self) -> Uuid {
        self.session
    }

    pub(super) fn current(&self, db: &Connection) -> io::Result<bool> {
        db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM turns t JOIN chats c ON c.id=t.chat
                LEFT JOIN chat_account_homes a ON a.chat=c.id
                WHERE t.chat=?1 AND t.number=?2 AND t.session=?3 AND t.state=?4
                  AND c.thread=?5 AND (c.provider=?6 OR (c.provider='opencode2' AND ?6='opencode'))
                  AND a.name IS ?7 AND coalesce(a.active,1)=1 AND c.cwd=?8
                  AND t.number=(SELECT max(number) FROM turns WHERE chat=?1)
                  AND NOT EXISTS(SELECT 1 FROM chat_prompts WHERE chat=?1)
                  AND NOT EXISTS(SELECT 1 FROM chat_imports WHERE chat=?1)
                  AND NOT EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=?1)
                  AND NOT EXISTS(SELECT 1 FROM run_workers WHERE chat=?1))",
            params![
                self.chat.to_string(),
                self.number,
                self.session.to_string(),
                self.state,
                self.thread,
                self.provider.name(),
                self.account,
                serde_json::to_vec(self.workspace.as_os_str())?
            ],
            |r| r.get(0),
        )
        .map_err(db_err)
    }
}

impl Chats {
    /// Resume a user's interrupted turn with a verification prompt and no
    /// draft text, quotes, images or new goal. Returns the new turn number
    /// on admission, or None when another turn, queue or thread superseded
    /// the cut. A worker startup failure is recorded on the new turn.
    pub fn continue_interrupted(
        &self,
        cut: &InterruptedTurn,
        worker_exe: &Path,
    ) -> io::Result<Option<u64>> {
        self.check_manual(cut.chat)?;
        // Skip provider discovery for an already obsolete request. Admission
        // checks again in the same transaction as the insert.
        if !cut.current(&self.db)? {
            return Ok(None);
        }
        self.check_can_go_on(cut.chat)?;
        self.admit_if_current(
            cut.chat,
            MESSAGE,
            worker_exe,
            Admission::Continues(cut.session),
            &[],
            Some(&|db| cut.current(db)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn a_continuation_belongs_to_one_writable_chat_and_one_interrupted_session() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(root.path(), Provider::Codex)?;
        let other = chats.create(root.path(), Provider::Codex)?;
        let thread = Uuid::new_v4().to_string();
        chats
            .db
            .execute("UPDATE chats SET thread=?", [&thread])
            .unwrap();
        chats.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'interrupted','previous',1)",
            params![id.to_string(),Uuid::new_v4().to_string()]).unwrap();
        let mut source = chats.history(id, None, 1)?.pop().unwrap();
        let mut conversation = chats.info(id)?;
        let cut = InterruptedTurn::new(&conversation, &source, &thread).unwrap();
        assert!(cut.current(&chats.db)?);
        assert_eq!(cut.chat(), id);
        assert_eq!(cut.number(), source.number);
        for invalid in ["", "invalid", &Uuid::nil().to_string()] {
            assert!(InterruptedTurn::new(&conversation, &source, invalid).is_none());
        }
        for state in ["completed", "queued", "running", "failed", "imported"] {
            source.state = state.into();
            assert!(InterruptedTurn::new(&conversation, &source, &thread).is_none());
        }
        source.state = "interrupted".into();
        conversation.account = Some(crate::chat::accounts::Binding {
            name: "removed".into(),
            active: false,
        });
        assert!(InterruptedTurn::new(&conversation, &source, &thread).is_none());
        let wrong = InterruptedTurn::new(&chats.info(other)?, &source, &thread).unwrap();
        let missing = Path::new("does-not-exist");
        assert_eq!(chats.continue_interrupted(&wrong, missing)?, None);
        let mut relocated = chats.info(id)?;
        relocated.cwd.push("another workspace");
        let wrong_path = InterruptedTurn::new(&relocated, &source, &thread).unwrap();
        assert_eq!(chats.continue_interrupted(&wrong_path, missing)?, None);
        chats
            .db
            .execute(
                "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'codex','imported')",
                [id.to_string()],
            )
            .unwrap();
        assert!(InterruptedTurn::new(&chats.info(id)?, &source, &thread).is_none());
        assert_eq!(chats.continue_interrupted(&cut, missing)?, None);
        chats
            .db
            .execute("DELETE FROM chat_imports WHERE chat=?", [id.to_string()])
            .unwrap();
        assert!(chats.history(other, None, 1)?.is_empty());
        let other_queued = chats.queue_add(other, "unrelated".into())?;
        assert!(cut.current(&chats.db)?);
        let queued = chats.queue_add(id, "waiting".into())?;
        assert_eq!(chats.continue_interrupted(&cut, missing)?, None);
        assert_eq!(chats.queue_list(id)?[0].id, queued.id);
        assert_eq!(chats.queue_list(other)?[0].id, other_queued.id);
        chats.queue_edit(id, queued.id, queued.revision, None)?;
        assert!(cut.current(&chats.db)?);
        chats
            .db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                params![Uuid::new_v4().to_string(), id.to_string()],
            )
            .unwrap();
        assert_eq!(chats.continue_interrupted(&cut, missing)?, None);
        chats
            .db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                params![thread, id.to_string()],
            )
            .unwrap();
        chats
            .db
            .execute(
                "UPDATE turns SET session=? WHERE chat=?",
                params![Uuid::new_v4().to_string(), id.to_string()],
            )
            .unwrap();
        assert_eq!(chats.continue_interrupted(&cut, missing)?, None);
        assert_eq!(chats.history(id, None, 10)?.len(), 1);
        Ok(())
    }
}
