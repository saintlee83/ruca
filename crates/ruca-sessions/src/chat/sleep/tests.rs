use super::*;
use crate::{Store, chat::Provider};
use serde_json::json;

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    chats: Chats,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let store = Store::at(&dir.path().join("profile"))?;
        let chats = store.chats()?;
        Ok(Self { dir, store, chats })
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn idle(&self) -> io::Result<Uuid> {
        let id = self.chats.create(&self.root(), Provider::Codex)?;
        self.chats
            .db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                params![Uuid::new_v4().to_string(), id.to_string()],
            )
            .map_err(db_err)?;
        self.chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,answer,created,finished)
            VALUES(?,?,'Saved work','completed','Original reply',10,15)",
                params![id.to_string(), Uuid::new_v4().to_string()],
            )
            .map_err(db_err)?;
        Ok(id)
    }

    fn select(&self, ids: &[Uuid]) -> io::Result<Selection> {
        self.chats.select_sleep_chats(&self.root(), ids)
    }

    fn mark(&self, id: Uuid) -> io::Result<()> {
        self.chats
            .stage_sleep_chats(&self.select(&[id])?, Uuid::new_v4())?
            .commit()
    }
}

#[test]
fn sleep_wake_preserves_history_and_rejects_a_stale_approval() -> io::Result<()> {
    let f = Fixture::new()?;
    let id = f.idle()?;
    let other = f.idle()?;
    let selection = f.select(&[id])?;
    let approval = Uuid::new_v4();
    let original = f.chats.thread(id)?;
    assert!(f.chats.sleeping_chats()?.is_empty());
    f.chats.check_sleep_chats(&selection)?;
    assert!(!present(&f.chats.db)?);
    // A later failed terminal reservation discards every staged chat mark.
    drop(f.chats.stage_sleep_chats(&selection, approval)?);
    assert_eq!(f.chats.list()?.len(), 2);
    f.chats.stage_sleep_chats(&selection, approval)?.commit()?;
    let reopened = f.store.chats()?;
    assert_eq!(
        reopened.list()?.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![other]
    );
    let sleeping = reopened.sleeping_chats()?;
    assert_eq!(sleeping.len(), 1);
    assert_eq!(sleeping[0].conversation.id, id);
    assert_eq!(
        sleeping[0].conversation.title.as_deref(),
        Some("Saved work")
    );
    assert_eq!(
        reopened.confirmed_sleep_chats(&selection, approval)?,
        vec![id]
    );
    assert_eq!(reopened.history(id, None, 1)?[0].answer, "Original reply");
    assert_eq!(reopened.thread(id)?, original);
    let history = reopened.vault_list(json!({}), Some(&[id]))?;
    assert!(history.to_string().contains("Original reply"));
    assert!(reopened.wake_chat(id)?);
    assert!(!reopened.wake_chat(id)?);
    assert_eq!(
        reopened.wake_chat(Uuid::new_v4()).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(
        f.chats
            .confirmed_sleep_chats(&selection, approval)?
            .is_empty()
    );
    assert_eq!(f.chats.list()?.len(), 2);
    assert!(f.chats.stage_sleep_chats(&selection, approval).is_err());
    assert_eq!(f.chats.thread(id)?, original);
    Ok(())
}

#[test]
fn new_turn_queued_submission_and_context_change_wake_only_their_own_chat() -> io::Result<()> {
    let f = Fixture::new()?;
    let turn = f.idle()?;
    let queued = f.idle()?;
    let reset = f.idle()?;
    let other = f.idle()?;
    let selected = f.select(&[turn, queued, reset, other])?;
    let approval = Uuid::new_v4();
    f.chats.stage_sleep_chats(&selected, approval)?.commit()?;
    let reopened = f.store.chats()?;
    assert!(reopened.list()?.is_empty());
    reopened.queue_add(queued, "next".into())?;
    assert_eq!(f.chats.list()?[0].id, queued);
    let sql = "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'new','queued',25)";
    {
        let rollback = reopened.db.unchecked_transaction().map_err(db_err)?;
        rollback
            .execute(sql, params![turn.to_string(), Uuid::new_v4().to_string()])
            .map_err(db_err)?;
    }
    assert_eq!(f.chats.sleeping_chats()?.len(), 3);
    reopened
        .db
        .execute(sql, params![turn.to_string(), Uuid::new_v4().to_string()])
        .map_err(db_err)?;
    reopened
        .db
        .execute(
            "UPDATE chats SET thread=NULL WHERE id=?",
            [reset.to_string()],
        )
        .map_err(db_err)?;
    assert_eq!(
        f.chats.confirmed_sleep_chats(&selected, approval)?,
        vec![other]
    );
    assert_eq!(f.chats.sleeping_chats()?.len(), 1);
    assert_eq!(reopened.list()?.len(), 3);
    Ok(())
}

#[test]
fn chat_sleep_refuses_non_native_busy_or_changed_targets_as_one_batch() -> io::Result<()> {
    let f = Fixture::new()?;
    let first = f.idle()?;
    let changed = f.idle()?;
    let elsewhere = tempfile::tempdir()?;
    assert!(
        f.chats
            .select_sleep_chats(elsewhere.path(), &[first])
            .is_err()
    );
    assert!(f.select(&[]).is_err());
    assert!(f.select(&[first, first]).is_err());
    assert!(f.select(&[Uuid::new_v4()]).is_err());
    let selected = f.select(&[first, changed])?;
    f.chats.queue_add(changed, "pending".into())?;
    assert!(f.chats.check_sleep_chats(&selected).is_err());
    assert!(
        f.chats
            .stage_sleep_chats(&selected, Uuid::new_v4())
            .is_err()
    );
    assert!(f.chats.sleeping_chats()?.is_empty());
    let busy = f.idle()?;
    f.chats
        .db
        .execute(
            "UPDATE turns SET state='running' WHERE chat=?",
            [busy.to_string()],
        )
        .map_err(db_err)?;
    assert!(f.select(&[busy]).is_err());
    let managed = f.idle()?;
    f.chats
        .db
        .execute(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,'task',10)",
            params![managed.to_string(), Uuid::new_v4().to_string()],
        )
        .map_err(db_err)?;
    assert!(f.select(&[managed]).is_err());
    let imported = f.idle()?;
    f.chats
        .db
        .execute(
            "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'codex','fixture')",
            [imported.to_string()],
        )
        .map_err(db_err)?;
    assert!(f.select(&[imported]).is_err());
    let stale = f.select(&[first])?;
    f.chats
        .db
        .execute(
            "UPDATE chats SET thread=? WHERE id=?",
            params![Uuid::new_v4().to_string(), first.to_string()],
        )
        .map_err(db_err)?;
    assert!(f.chats.stage_sleep_chats(&stale, Uuid::new_v4()).is_err());
    f.mark(first)?;
    assert!(f.select(&[first]).is_err());
    assert_eq!(f.chats.sleeping_chats()?.len(), 1);
    Ok(())
}
