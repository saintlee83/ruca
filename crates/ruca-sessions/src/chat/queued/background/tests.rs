use super::*;
use crate::{
    Store, TerminalChat,
    chat::{Provider, queued::EditAction},
    now,
};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    chat: Uuid,
    message: Uuid,
}

const SINCE: u64 = 1_000;

/// A chat whose first turn completed after `SINCE`, with a message queued during it.
fn fixture() -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    let f = Fixture {
        message: chats.queue_add(chat, "next".into())?.id,
        root,
        chats,
        chat,
    };
    f.turn("completed", 1_500, 2_000)?;
    f.set("UPDATE chat_prompts SET created=1600");
    Ok(f)
}

impl Fixture {
    fn set(&self, sql: &str) {
        self.chats.db.execute_batch(sql).unwrap();
    }

    fn turn(&self, state: &str, created: u64, finished: u64) -> io::Result<Uuid> {
        let session = Uuid::new_v4();
        self.set(&format!(
            "INSERT INTO turns(chat,session,prompt,state,created,finished)
             VALUES('{}','{session}','work','{state}',{created},{finished})",
            self.chat
        ));
        Ok(session)
    }

    fn pass(&self, skip: &[Uuid], archived: &[PathBuf]) -> io::Result<QueuePass> {
        // This worker cannot be started, so what would be sent is refused.
        let worker = Path::new("missing-worker");
        let skip = skip.iter().copied().collect();
        self.chats.continue_queues(worker, SINCE, &skip, || {
            Ok(archived.iter().cloned().collect())
        })
    }

    fn goes(&self) -> io::Result<bool> {
        let pass = self.pass(&[], &[])?;
        assert!(pass.refused.is_empty() || pass.refused == [self.message]);
        Ok(!pass.refused.is_empty())
    }
}

#[test]
fn only_a_turn_that_completed_sends_the_next_message() -> io::Result<()> {
    let f = fixture()?;
    assert!(f.goes()?);
    // What was refused stays queued and is not tried again.
    assert_eq!(f.chats.queue_list(f.chat)?.len(), 1);
    assert_eq!(f.pass(&[f.message], &[])?, QueuePass::default());
    for state in ["failed", "interrupted", "canceled"] {
        f.set(&format!("UPDATE turns SET state='{state}'"));
        assert!(!f.goes()?, "{state}");
    }
    f.set("DELETE FROM turns");
    assert!(!f.goes()?, "a chat never used");
    f.turn("completed", 1_500, 2_000)?;
    assert!(f.goes()?);

    // Its worker is still to come up.
    f.turn("running", now(), 0)?;
    let pass = f.pass(&[], &[])?;
    assert!(pass.waiting && pass.refused.is_empty());
    // One that died without a word is found out, and is no completed turn.
    f.set("UPDATE turns SET created=1500 WHERE state='running'");
    assert_eq!(f.pass(&[], &[])?, QueuePass::default());
    let last = f.chats.history(f.chat, None, 1)?.pop().unwrap();
    assert_eq!(last.state, "interrupted");
    Ok(())
}

#[test]
fn messages_from_before_ruca_was_closed_wait_until_their_chat_is_used() -> io::Result<()> {
    let f = fixture()?;
    f.set("UPDATE turns SET created=100,finished=200; UPDATE chat_prompts SET created=150");
    assert!(!f.goes()?);
    f.set("UPDATE turns SET finished=2000");
    assert!(!f.goes()?, "a turn that went on while Ruca was closed");
    f.set("UPDATE chat_prompts SET created=1600");
    assert!(f.goes()?, "queued since, during that turn");
    f.set("UPDATE chat_prompts SET created=150; UPDATE turns SET created=1500");
    assert!(f.goes()?, "the chat was used since");
    Ok(())
}

#[test]
fn the_queue_waits_for_a_pause_an_edit_a_window_a_terminal_and_its_workspace() -> io::Result<()> {
    let f = fixture()?;
    let version = || io::Result::Ok(f.chats.queue_review(f.chat)?.delivery.version);
    f.chats.set_queue_paused(f.chat, true, &version()?)?;
    assert_eq!(f.pass(&[], &[])?, QueuePass::default());
    f.chats.set_queue_paused(f.chat, false, &version()?)?;

    let editor = Uuid::new_v4();
    let hold = |action| f.chats.queue_hold(f.chat, f.message, 1, editor, action);
    hold(EditAction::Acquire)?;
    let pass = f.pass(&[], &[])?;
    assert!(pass.waiting && pass.refused.is_empty());
    hold(EditAction::Release)?;

    assert_eq!(f.pass(&[f.chat], &[])?, QueuePass::default());
    let cwd = f.chats.info(f.chat)?.cwd;
    assert_eq!(f.pass(&[], &[cwd])?, QueuePass::default());

    let bot = Uuid::new_v4();
    f.set(&format!(
        "INSERT INTO bot_threads(chat,bot,name,created) VALUES('{}','{bot}','Home',1);
         INSERT INTO bot_settings(bot,paused) VALUES('{bot}',1)",
        f.chat
    ));
    assert!(!f.goes()?, "a paused bot");
    f.set("UPDATE bot_settings SET paused=0");
    assert!(f.goes()?);

    // The terminal here never starts, which its record is then made to hide.
    let thread = Uuid::new_v4();
    f.set(&format!("UPDATE chats SET thread='{thread}'"));
    let source = TerminalChat::new(f.chat, Provider::Codex, &thread.to_string()).unwrap();
    let (store, root) = (&f.chats.store, f.root.path());
    assert!(store.start_chat_terminal(root, source, root).is_err());
    let terminal = store.open(store.list()?[0].id)?;
    let state = |state: &str| {
        let set = format!("UPDATE session SET state='{state}',created={}", now());
        terminal.db.execute_batch(&set).unwrap();
    };
    state("starting");
    assert!(!f.goes()?, "it goes on in a terminal");
    state("failed");
    assert!(f.goes()?);

    let gone = f.root.path().join("gone");
    std::fs::create_dir(&gone)?;
    let other = f.chats.create(&gone, Provider::Codex)?;
    f.set(&format!(
        "UPDATE chat_prompts SET chat='{other}'; UPDATE turns SET chat='{other}'"
    ));
    assert!(f.goes()?);
    std::fs::remove_dir(&gone)?;
    assert!(!f.goes()?, "its folder is gone");
    f.set("DELETE FROM chats");
    assert!(!f.goes()?, "a deleted chat");
    Ok(())
}

#[test]
fn send_now_reaches_the_agent_after_the_chat_was_left() -> io::Result<()> {
    let f = fixture()?;
    let active = f.turn("queued", now(), 0)?;
    let version = f.chats.queue_review(f.chat)?.delivery.version;
    f.chats
        .queue_send_next(f.chat, &version, f.message, active)?;
    let last = f.chats.history(f.chat, None, 1)?.pop().unwrap();
    assert_eq!(last.state, "canceled");
    f.set("UPDATE turns SET finished=NULL");
    assert!(f.goes()?);
    // Turn and message may be older than this Ruca, but not the request.
    f.set("UPDATE turns SET created=100,finished=2000; UPDATE chat_prompts SET created=150");
    assert!(f.goes()?);
    f.set("UPDATE chat_send_now SET asked=900");
    assert!(!f.goes()?);
    // A later turn that the user stops keeps the queue.
    f.turn("interrupted", now(), now())?;
    assert!(!f.goes()?);
    Ok(())
}
