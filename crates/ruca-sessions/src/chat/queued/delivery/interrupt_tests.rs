use super::*;
use crate::{
    Store, TerminalChat,
    chat::{
        Provider,
        queued::{BatchItem, EditAction},
    },
};

struct Profile {
    root: tempfile::TempDir,
    store: Store,
    chat: Uuid,
    turn: Uuid,
}

/// A chat whose turn was sent and has not started, so there is no worker to stop, with `queue`.
fn waiting(provider: Provider, queue: &[&str]) -> io::Result<Profile> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let chat = chats.create(root.path(), provider)?;
    let f = Profile {
        root,
        store,
        chat,
        turn: Uuid::new_v4(),
    };
    f.turn(f.turn, "queued")?;
    for text in queue {
        chats.queue_add(chat, (*text).into())?;
    }
    Ok(f)
}

impl Profile {
    fn chats(&self) -> Chats {
        self.store.chats().unwrap()
    }

    /// Without a worker, a turn that is not new counts as ended.
    fn turn(&self, session: Uuid, state: &str) -> io::Result<()> {
        let sent = now() + 10_000;
        self.chats()
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'work',?,?)",
                params![self.chat.to_string(), session.to_string(), state, sent],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn set(&self, sql: &str) {
        self.chats().db.execute_batch(sql).unwrap();
    }

    fn queue(&self) -> Vec<(String, u32)> {
        let queue = self.chats().queue_list(self.chat).unwrap();
        queue.into_iter().map(|q| (q.prompt, q.revision)).collect()
    }

    fn states(&self) -> Vec<String> {
        let turns = self.chats().history(self.chat, None, 9).unwrap();
        turns.into_iter().map(|turn| turn.state).collect()
    }

    fn next(&self) -> (Option<BatchItem>, Option<&'static str>) {
        let upcoming = self.chats().queue_upcoming(self.chat, 1).unwrap();
        (upcoming.next, upcoming.held)
    }
}

#[test]
fn it_goes_before_the_queue_and_leaves_a_message_that_is_edited_alone() -> io::Result<()> {
    let f = waiting(Provider::Codex, &["edited", "last"])?;
    let chats = f.chats();
    let edited = &chats.queue_list(f.chat)?[0];
    chats.queue_hold(f.chat, edited.id, 1, Uuid::new_v4(), EditAction::Acquire)?;
    let mine = chats.queue_add(f.chat, "mine".into())?;
    assert!(chats.queue_interrupt(f.chat, mine.id, f.turn)?);
    assert_eq!(f.states(), ["canceled"]);
    let one = |text: &str| (text.to_owned(), 1);
    assert_eq!(f.queue(), [one("mine"), one("edited"), one("last")]);
    assert_eq!(f.next().0.unwrap().id, mine.id);
    // Its place is not taken for the time it was written, which decides what a stop holds.
    let kept: bool = chats
        .db
        .query_row(
            "SELECT t.written>p.created FROM chat_prompt_times t JOIN chat_prompts p ON p.id=t.id
             WHERE p.id=?",
            [mine.id.to_string()],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    assert!(kept);
    Ok(())
}

#[test]
fn a_turn_that_ended_in_that_moment_changes_nothing_for_the_message() -> io::Result<()> {
    for (state, limit) in [
        ("completed", false),
        ("failed", false),
        ("interrupted", false),
        ("failed", true),
    ] {
        let f = waiting(Provider::Gemini, &["before"])?;
        let chats = f.chats();
        let mine = chats.queue_add(f.chat, "mine".into())?;
        f.set(&format!("UPDATE turns SET state='{state}'"));
        if limit {
            f.set(&format!(
                "CREATE TABLE chat_usage_limits(session TEXT PRIMARY KEY, resets INTEGER, auto INTEGER NOT NULL DEFAULT 0);
                 INSERT INTO chat_usage_limits VALUES('{}',NULL,0)",
                f.turn
            ));
        }
        assert!(chats.queue_interrupt(f.chat, mine.id, f.turn)?);
        assert_eq!(f.states(), [state]);
        assert_eq!(f.queue()[0].0, "mine");
        let (next, held) = f.next();
        if limit {
            // It could only fail there too.
            assert_eq!(next, None);
            assert_eq!(held, Some("the agent reached its usage limit"));
            continue;
        }
        assert_eq!(next.map(|next| next.id), Some(mine.id), "{state}");
        // Only that one was asked for: what waited behind it waits again if its turn fails.
        f.turn(mine.id, "failed")?;
        assert_eq!(f.queue(), [("before".into(), 1)]);
        assert_eq!(f.next().0, None);
    }
    Ok(())
}

#[test]
fn another_turn_is_left_alone_and_a_message_sent_already_is_not_queued_again() -> io::Result<()> {
    let f = waiting(Provider::Copilot, &["before"])?;
    let chats = f.chats();
    let mine = chats.queue_add(f.chat, "mine".into())?;
    // Another window was first with a message of its own.
    f.set("UPDATE turns SET state='completed'");
    f.turn(Uuid::new_v4(), "queued")?;
    assert!(!chats.queue_interrupt(f.chat, mine.id, f.turn)?);
    assert_eq!(f.states(), ["completed", "queued"]);
    assert_eq!(f.queue()[0].0, "mine");
    assert_eq!(f.next().0, None);

    // It has gone by itself: its own turn is the one that runs now.
    f.set("UPDATE turns SET state='completed'");
    f.turn(mine.id, "queued")?;
    assert!(chats.queue_interrupt(f.chat, mine.id, f.turn)?);
    assert_eq!(f.states().last().unwrap(), "queued");
    assert_eq!(f.queue(), [("before".into(), 1)]);

    // Deleted in another window, there is nothing to stop a turn for.
    let gone = chats.queue_add(f.chat, "gone".into())?;
    chats.queue_edit(f.chat, gone.id, 1, None)?;
    assert!(chats.queue_interrupt(f.chat, gone.id, mine.id).is_err());
    assert_eq!(f.states().last().unwrap(), "queued");
    Ok(())
}

#[test]
fn a_second_window_s_message_does_not_pass_the_one_the_turn_is_stopped_for() -> io::Result<()> {
    let f = waiting(Provider::Gemini, &["before"])?;
    let chats = f.chats();
    // Both windows offered it before either was through.
    assert_eq!(chats.interruptible(f.chat)?, Some(f.turn));
    let first = chats.queue_add(f.chat, "first".into())?;
    let second = chats.queue_add(f.chat, "second".into())?;
    assert!(chats.queue_interrupt(f.chat, first.id, f.turn)?);
    assert!(chats.queue_interrupt(f.chat, second.id, f.turn)?);
    let one = |text: &str| (text.to_owned(), 1);
    assert_eq!(f.queue(), [one("first"), one("before"), one("second")]);
    assert_eq!(f.next().0.unwrap().id, first.id);
    Ok(())
}

#[test]
fn a_paused_queue_and_a_worker_that_cannot_be_reached_change_nothing() -> io::Result<()> {
    let f = waiting(Provider::Codex, &["before"])?;
    let chats = f.chats();
    let mine = chats.queue_add(f.chat, "mine".into())?;
    let pause = |paused| -> io::Result<()> {
        let seen = chats.queue_review(f.chat)?.delivery.version;
        chats.set_queue_paused(f.chat, paused, &seen).map(drop)
    };
    pause(true)?;
    let error = chats.queue_interrupt(f.chat, mine.id, f.turn).unwrap_err();
    assert!(is_delivery_paused(&error));
    pause(false)?;
    f.set("UPDATE turns SET state='running'");
    assert!(chats.queue_interrupt(f.chat, mine.id, f.turn).is_err());
    assert_eq!(f.queue(), [("before".into(), 1), ("mine".into(), 1)]);
    // Nothing says that the message is to go in spite of how the turn ends.
    f.set("UPDATE turns SET state='failed'");
    assert_eq!(f.next().0, None);
    Ok(())
}

#[test]
fn only_a_turn_of_an_agent_that_takes_no_messages_can_be_interrupted() -> io::Result<()> {
    for (provider, offered) in [
        // Not even in a turn that takes none: the user's key means Steer there.
        (Provider::Claude, false),
        (Provider::Codex, false),
        (Provider::Copilot, true),
        (Provider::Gemini, true),
        (Provider::OpenCode, true),
    ] {
        let f = waiting(provider, &["next"])?;
        let chats = f.chats();
        let turn = offered.then_some(f.turn);
        assert_eq!(chats.interruptible(f.chat)?, turn, "{provider:?}");
        let pause = |paused| -> io::Result<()> {
            let seen = chats.queue_review(f.chat)?.delivery.version;
            chats.set_queue_paused(f.chat, paused, &seen).map(drop)
        };
        pause(true)?;
        assert_eq!(chats.interruptible(f.chat)?, None);
        pause(false)?;
        // It is ending for one message already, which a second would otherwise pass.
        f.set(&format!(
            "CREATE TABLE chat_send_now(session TEXT PRIMARY KEY, asked INTEGER NOT NULL);
             INSERT INTO chat_send_now VALUES('{}',1)",
            f.turn
        ));
        assert_eq!(chats.interruptible(f.chat)?, None);
    }
    // The worker of a run gets its messages from the run.
    let f = waiting(Provider::Gemini, &[])?;
    f.set(&format!(
        "INSERT INTO run_workers VALUES('task','{}',1,1)",
        f.chat
    ));
    assert_eq!(f.chats().interruptible(f.chat)?, None);
    Ok(())
}

#[test]
fn no_turn_is_stopped_for_a_message_that_the_agent_s_cli_would_hold_back() -> io::Result<()> {
    let f = waiting(Provider::Codex, &["before"])?;
    let chats = f.chats();
    let mine = chats.queue_add(f.chat, "mine".into())?;
    // The terminal here never starts, which its record is then made to hide.
    let thread = Uuid::new_v4().to_string();
    f.set(&format!("UPDATE chats SET thread='{thread}'"));
    let source = TerminalChat::new(f.chat, Provider::Codex, &thread).unwrap();
    let root = f.root.path();
    assert!(f.store.start_chat_terminal(root, source, root).is_err());
    let terminal = f.store.open(f.store.list()?[0].id)?;
    let state = |state: &str| {
        let set = format!("UPDATE session SET state='{state}',created={}", now());
        terminal.db.execute_batch(&set).unwrap();
    };
    state("starting");
    let version = chats.queue_review(f.chat)?.delivery.version;
    for refused in [
        chats.queue_interrupt(f.chat, mine.id, f.turn).map(drop),
        chats.queue_send_next(f.chat, &version, mine.id, f.turn),
    ] {
        let error = refused.unwrap_err().to_string();
        assert!(error.contains("open in its CLI"), "{error}");
    }
    assert_eq!(f.states(), ["queued"]);
    assert_eq!(f.queue()[1].0, "mine");
    state("failed");
    assert!(chats.queue_interrupt(f.chat, mine.id, f.turn)?);
    assert_eq!(f.states(), ["canceled"]);
    Ok(())
}
