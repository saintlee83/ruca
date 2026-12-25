//! A private link from an interactive PTY launched by Continue in CLI to the
//! exact local conversation and provider thread supplied to that launch.
mod input;
pub(super) use input::InputLine;

use super::{Connection, OsString, Path, Session, Store, Uuid, db_err, invalid, io, params};
use crate::chat::{Chats, Provider, Turn};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TerminalChat {
    chat: Uuid,
    provider: Provider,
    thread: Uuid,
}

impl TerminalChat {
    pub fn new(chat: Uuid, provider: Provider, thread: &str) -> Option<Self> {
        let thread = Uuid::parse_str(thread).ok()?;
        if chat.is_nil()
            || thread.is_nil()
            || matches!(provider, Provider::OpenCode | Provider::Unsupported)
        {
            return None;
        }
        Some(Self {
            chat,
            provider,
            thread,
        })
    }

    pub fn chat(self) -> Uuid {
        self.chat
    }
    pub fn thread(self) -> Uuid {
        self.thread
    }
    pub fn provider(self) -> Provider {
        self.provider
    }

    pub fn command(self) -> Vec<OsString> {
        // Copilot's value is optional, so it is joined to the option.
        if self.provider == Provider::Copilot {
            return vec!["copilot".into(), format!("--resume={}", self.thread).into()];
        }
        vec![
            self.provider.name().into(),
            if self.provider == Provider::Codex {
                "resume"
            } else {
                "--resume"
            }
            .into(),
            self.thread.to_string().into(),
        ]
    }

    pub(super) fn verify(self, chats: &Chats, cwd: &Path) -> io::Result<()> {
        let owner = chats.info(self.chat)?;
        if owner.cwd != cwd
            || owner.provider != self.provider
            || owner.imported.is_some()
            || owner.account.is_some()
            || chats
                .thread(self.chat)?
                .and_then(|id| id.parse::<Uuid>().ok())
                != Some(self.thread)
        {
            return Err(invalid(
                "The terminal's original conversation is no longer available here.",
            ));
        }
        Ok(())
    }

    pub(super) fn record(self, db: &Connection, terminal: Uuid) -> io::Result<()> {
        db.execute_batch(
            "CREATE TABLE terminal_chat(terminal TEXT PRIMARY KEY, chat TEXT NOT NULL,
                provider TEXT NOT NULL, thread TEXT NOT NULL, ready INTEGER NOT NULL DEFAULT 0,
                line_pending INTEGER NOT NULL DEFAULT 0);",
        )
        .map_err(db_err)?;
        order_prompts(db)?;
        db.execute(
            "INSERT INTO terminal_chat(terminal, chat, provider, thread) VALUES(?,?,?,?)",
            params![
                terminal.to_string(),
                self.chat.to_string(),
                self.provider.name(),
                self.thread.to_string()
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }
}

/// Lets the queue of a new session tell a prompt and its Enter from what is typed.
pub(super) fn order_prompts(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "ALTER TABLE input ADD COLUMN chat_enter INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE input ADD COLUMN chat_body INTEGER NOT NULL DEFAULT 0;",
    )
    .map_err(db_err)
}

impl Store {
    /// Build the resume command here so a regular shell or user-supplied
    /// argv can never acquire a link by imitating an agent's command line.
    pub fn start_chat_terminal(
        &self,
        cwd: &Path,
        source: TerminalChat,
        worker: &Path,
    ) -> io::Result<Session> {
        self.start_as(
            Uuid::new_v4(),
            cwd,
            &source.command(),
            worker,
            Some(super::Purpose::Continue(source)),
            None,
        )
    }
}

impl Session {
    fn conversation(&self, require_ready: bool) -> io::Result<Option<(TerminalChat, Chats)>> {
        let known = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='terminal_chat')",
            [], |r|r.get::<_,bool>(0)).map_err(db_err)?;
        if !known {
            return Ok(None);
        }
        let (chat, provider, thread, ready): (String, String, String, i64) = self
            .db
            .query_row(
                "SELECT chat,provider,thread,ready FROM terminal_chat WHERE terminal=?1",
                [self.id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(db_err)?;
        if require_ready && ready != 2 {
            return Ok(None);
        }
        let source = TerminalChat::new(
            chat.parse().map_err(io::Error::other)?,
            Provider::parse(&provider)?,
            &thread,
        )
        .ok_or_else(|| invalid("Invalid terminal conversation."))?;
        let info = self.info()?;
        if info.title != source.provider.name() {
            return Err(invalid("The terminal does not match this agent."));
        }
        let root = self
            .directory
            .parent()
            .ok_or_else(|| invalid("Missing session profile."))?;
        let chats = Store {
            root: root.to_owned(),
            ended: Default::default(),
        }
        .chats()?;
        source.verify(&chats, &info.cwd)?;
        Ok(Some((source, chats)))
    }

    /// Only an owner that understands the ordered chat Enter marker may
    /// opt in. A launch handled by an older worker stays an ordinary PTY.
    pub(super) fn enable_terminal_chat(&self, argv: &[OsString]) -> io::Result<bool> {
        let Some((source, _)) = self.conversation(false)? else {
            return Ok(false);
        };
        // Version 1 only ordered chat writes. It did not track a line
        // being composed by another client. Never opt an old database in.
        if !self
            .db
            .column_exists(None, "terminal_chat", "line_pending")
            .map_err(db_err)?
        {
            return Ok(false);
        }
        if source.command() != argv {
            return Err(invalid(
                "The launch command does not resume the original conversation.",
            ));
        }
        self.db
            .execute(
                "UPDATE terminal_chat SET ready=2 WHERE terminal=?",
                [self.id.to_string()],
            )
            .map_err(db_err)?;
        Ok(true)
    }

    /// Both sides of dequeue count. Before the worker sees raw input it
    /// remains in the FIFO. The worker publishes its line state atomically
    /// with removal, so there is no gap in which another client can submit.
    fn pending_input(db: &Connection, id: Uuid) -> io::Result<bool> {
        db.query_row(
            "SELECT line_pending OR EXISTS(
                SELECT 1 FROM input WHERE length(data)>0 AND chat_enter=0 AND chat_body=0
            ) FROM terminal_chat WHERE terminal=? AND ready=2",
            [id.to_string()],
            |row| row.get(0),
        )
        .map_err(db_err)
    }

    pub fn terminal_chat_input_pending(&self) -> io::Result<bool> {
        Self::pending_input(&self.db, self.id)
    }

    /// Publish both writes together. The owning worker keeps the delayed
    /// Enter ahead of later local and remote input, even if the view changes.
    pub fn submit_terminal_chat(&mut self, source: TerminalChat, body: &[u8]) -> io::Result<()> {
        if self.terminal_chat()? != Some(source) || self.info()?.state != super::State::Running {
            return Err(invalid("The conversation is no longer connected."));
        }
        if body.is_empty() || body.len() > super::INPUT_LIMIT {
            return Err(invalid("Enter a message of at most 1 MiB."));
        }
        let tx = self
            .db
            .transaction_with_behavior(super::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if Self::pending_input(&tx, self.id)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Finish or cancel the current terminal input before sending a chat message.",
            ));
        }
        Self::mark_used(&tx)?;
        Self::queue_prompt(&tx, body)?;
        tx.commit().map_err(db_err)
    }

    /// Caller holds the transaction, so that the Enter never goes without its text.
    pub(super) fn queue_prompt(db: &Connection, body: &[u8]) -> io::Result<()> {
        Self::queue_unused(db, body)?;
        db.execute(
            "UPDATE input SET chat_body=1 WHERE id=last_insert_rowid()",
            [],
        )
        .map_err(db_err)?;
        Self::queue_unused(db, b"\r")?;
        db.execute(
            "UPDATE input SET chat_enter=1 WHERE id=last_insert_rowid()",
            [],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// Legacy and unlinked terminals have no association. The title and
    /// program output are never used to discover one.
    pub fn terminal_chat(&self) -> io::Result<Option<TerminalChat>> {
        Ok(self.conversation(true)?.map(|(source, _)| source))
    }

    pub fn terminal_chat_history(
        &self,
        source: TerminalChat,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Vec<Turn>> {
        let Some((owner, chats)) = self.conversation(true)? else {
            return Err(invalid("Unlinked terminal."));
        };
        if source != owner {
            return Err(invalid("This conversation belongs to another terminal."));
        }
        chats.history(owner.chat, before, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_uuid_resume_commands_can_link_to_a_chat() {
        let id = Uuid::new_v4();
        let thread = Uuid::new_v4().to_string();
        for (provider, program, flag) in [
            (Provider::Codex, "codex", "resume"),
            (Provider::Claude, "claude", "--resume"),
            (Provider::Gemini, "gemini", "--resume"),
        ] {
            let source = TerminalChat::new(id, provider, &thread).unwrap();
            assert_eq!(
                source.command(),
                [program, flag, &thread].map(OsString::from)
            );
            for invalid in ["", "latest", "--help", &Uuid::nil().to_string()] {
                assert!(TerminalChat::new(id, provider, invalid).is_none());
            }
        }
        let source = TerminalChat::new(id, Provider::Copilot, &thread).unwrap();
        assert_eq!(
            source.command(),
            ["copilot", &format!("--resume={thread}")].map(OsString::from)
        );
        assert!(TerminalChat::new(id, Provider::Unsupported, &thread).is_none());
        assert!(TerminalChat::new(id, Provider::OpenCode, &thread).is_none());
        assert!(TerminalChat::new(Uuid::nil(), Provider::Claude, &thread).is_none());
    }

    #[test]
    fn the_session_record_and_chat_owner_must_agree_on_reattachment() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let store = Store::at(&root.join("profile"))?;
        let chats = store.chats()?;
        let id = chats.create(root, Provider::Codex)?;
        let thread = Uuid::new_v4().to_string();
        let source = TerminalChat::new(id, Provider::Codex, &thread).unwrap();
        let db = Connection::open(store.root.join("chats.sqlite3")).unwrap();
        db.execute("UPDATE chats SET thread=?", [&thread]).unwrap();
        let other = TerminalChat::new(id, Provider::Claude, &thread).unwrap();
        assert!(store.start_chat_terminal(root, other, root).is_err());
        assert!(
            store
                .start_chat_terminal(&root.join("profile"), source, root)
                .is_err()
        );
        assert!(store.list()?.is_empty());

        // A matching argv and title do not make a plain terminal a handoff.
        assert!(store.start(root, &source.command(), root).is_err());
        let ordinary = store.list()?[0].id;
        assert_eq!(store.open(ordinary)?.terminal_chat()?, None);

        // A directory cannot be executed. Even that failed PTY has a real
        // attachment record, and can be tested without any provider present.
        assert!(store.start_chat_terminal(root, source, root).is_err());
        let terminal = store
            .list()?
            .into_iter()
            .find(|t| t.id != ordinary)
            .unwrap()
            .id;
        let reopened = store.open(terminal)?;
        assert_eq!(reopened.terminal_chat()?, None);
        assert!(reopened.enable_terminal_chat(&other.command()).is_err());
        assert_eq!(reopened.terminal_chat()?, None);
        reopened
            .db
            .execute("UPDATE terminal_chat SET ready=1", [])
            .unwrap();
        assert_eq!(
            reopened.terminal_chat()?,
            None,
            "an older worker cannot guard all clients"
        );
        assert!(reopened.enable_terminal_chat(&source.command())?);
        assert_eq!(reopened.terminal_chat()?, Some(source));
        assert!(reopened.terminal_chat_history(other, None, 1).is_err());
        db.execute(
            "INSERT INTO provider_accounts(id,provider,name,home) VALUES(1,'codex','other',X'')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO chat_provider_accounts VALUES(?,1)",
            [id.to_string()],
        )
        .unwrap();
        assert!(reopened.terminal_chat().is_err());
        db.execute("DELETE FROM chat_provider_accounts", [])
            .unwrap();
        reopened
            .db
            .execute(
                "UPDATE terminal_chat SET terminal=?",
                [ordinary.to_string()],
            )
            .unwrap();
        assert!(reopened.terminal_chat().is_err());
        Ok(())
    }
}
