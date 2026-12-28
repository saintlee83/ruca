use super::*;
use crate::chat::{outputs::Output, rewind::tests::Fixture, steps::Step};
use base64::{Engine, engine::general_purpose::STANDARD};

impl Fixture {
    /// Goes back to before a turn, and gives what undoes it.
    fn back(&self, chat: Uuid, turn: u64) -> io::Result<Undo> {
        self.chats.rewind(&self.chats.review_rewind(chat, turn)?)?;
        Ok(self.chats.rewind_undo(chat)?.unwrap())
    }

    fn asked(&self, chat: Uuid) -> io::Result<Vec<String>> {
        let turns = self.chats.history(chat, None, 99)?;
        Ok(turns.into_iter().map(|turn| turn.prompt).collect())
    }

    /// The turns that are in no chat.
    fn away(&self) -> u64 {
        self.count(
            "SELECT count(*) FROM turns WHERE chat!='' AND chat NOT IN (SELECT id FROM chats)",
        )
    }

    fn over(&self, undo: &Undo) {
        let before = self.dump();
        assert_eq!(self.chats.rewind_undo(undo.chat).unwrap(), None);
        let refused = self.chats.undo_rewind(undo, None).unwrap_err().to_string();
        assert!(refused.contains("can't be undone any more"), "{refused}");
        assert_eq!(self.dump(), before);
        self.chats.tidy_undos().unwrap();
        assert_eq!(self.away(), 0);
        assert_eq!(self.count("SELECT count(*) FROM chat_rewind_undos"), 0);
    }
}

#[test]
fn a_rewind_can_be_undone_until_the_chat_goes_on() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let thread = |thread: Option<&str>| {
        let sql = "UPDATE chats SET thread=? WHERE id=?";
        f.sql(sql, params![thread, chat.to_string()]);
    };
    f.turn(chat, "one", &[])?;
    let two = f.turn(chat, "two", &[])?;
    thread(Some("first"));

    // It is there for another window and after a restart, and keeps to its own chat.
    let undo = f.back(chat, two.0)?;
    let other = chats.create(f.root.path(), Provider::Claude)?;
    assert_eq!(chats.rewind_undo(other)?, None);
    let elsewhere = chats.store.chats()?;
    elsewhere.tidy_undos()?;
    assert_eq!(elsewhere.rewind_undo(chat)?.as_ref(), Some(&undo));
    assert_eq!(chats.thread(chat)?, None);
    elsewhere.undo_rewind(&undo, None)?;
    assert_eq!(f.asked(chat)?, ["one", "two"]);
    assert_eq!(chats.thread(chat)?.as_deref(), Some("first"));
    assert_eq!(chats.pending_fork(chat)?, None);
    f.over(&undo);

    // A new message.
    let undo = f.back(chat, two.0)?;
    let three = f.turn(chat, "three", &[])?;
    f.over(&undo);
    assert_eq!(f.asked(chat)?, ["one", "three"]);

    // Another rewind takes the place of the one before, which goes at once.
    let first = f.back(chat, three.0)?;
    let one = chats.history(chat, None, 1)?[0].number;
    let second = f.back(chat, one)?;
    assert_ne!(first, second);
    assert_eq!((f.away(), f.asked(chat)?.len()), (1, 0));
    assert!(chats.undo_rewind(&first, None).is_err());
    chats.undo_rewind(&second, None)?;
    assert_eq!(f.asked(chat)?, ["one"]);
    // The chat waited for a fork before that rewind, and does again.
    assert!(chats.pending_fork(chat)?.is_some());

    // An earlier Ruca clears the context without a word about the undo.
    let four = f.turn(chat, "four", &[])?;
    let undo = f.back(chat, four.0)?;
    let fork = "UPDATE chat_rewinds SET chat=? WHERE chat=?";
    f.sql(fork, ["elsewhere", &chat.to_string()]);
    f.over(&undo);
    f.sql(fork, [&chat.to_string(), "elsewhere"]);
    // This one takes along at once what was kept.
    let five = f.turn(chat, "five", &[])?;
    let undo = f.back(chat, five.0)?;
    let version = chats.chat_context(chat)?.version.unwrap();
    chats.clear_chat_context(chat, &version, Uuid::new_v4())?;
    assert_eq!(f.away(), 0);
    f.over(&undo);

    // Time.
    let six = f.turn(chat, "six", &[])?;
    let undo = f.back(chat, six.0)?;
    let age = "UPDATE chat_rewind_undos SET at=at-?";
    f.sql(age, [KEPT_MS - 60_000]);
    chats.tidy_undos()?;
    assert!(chats.rewind_undo(chat)?.is_some());
    f.sql(age, [60_000]);
    f.over(&undo);

    // The chat is deleted, as when it has no message left.
    let undo = f.back(chat, one)?;
    chats.discard_unsent(chat)?;
    assert_eq!(chats.rewind_undo(chat)?.as_ref(), Some(&undo));
    let gone = crate::chat::bots::delete::release(&chats.db, &chat.to_string(), None)?;
    assert!(gone.is_some());
    assert_eq!(f.away(), 0);
    Ok(())
}

/// What a message without an answer and without a place in the agent's session leaves as it is.
#[test]
fn a_message_that_did_not_reach_the_agent_leaves_the_undo() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let lost = |prompt: &str| -> io::Result<u64> {
        let turn = f.turn(chat, prompt, &[])?;
        let failed = "UPDATE turns SET state='failed',answer='' WHERE number=?";
        f.sql(failed, [turn.0]);
        f.sql(
            "DELETE FROM chat_turn_ends WHERE session=?",
            [turn.1.to_string()],
        );
        Ok(turn.0)
    };
    f.turn(chat, "one", &[])?;
    let picture = f.picture()?;
    let two = f.turn(chat, "two", &[picture])?;
    let folder = chats.store.root.join("chat-files");
    crate::private::directory(&folder)?;
    let copy = folder.join(chat.to_string()).join(picture.to_string());
    crate::private::directory(copy.parent().unwrap())?;
    fs::write(&copy, "A copy for the agent")?;

    let undo = f.back(chat, two.0)?;
    let three = lost("three")?;
    assert!(undo.takes(three) && !undo.takes(two.0 - 1));
    // The agent of this one does not find what was in the messages that went.
    let session = "SELECT session FROM turns WHERE number=?";
    let session: String = chats.db.query_row(session, [three], |r| r.get(0)).unwrap();
    chats.hide_files_put_away(session.parse().unwrap())?;
    assert!(!copy.exists());
    chats.tidy_undos()?;
    chats.tidy_files();
    assert_eq!(chats.rewind_undo(chat)?.as_ref(), Some(&undo));

    // An undo that ends too soon does not leave the copy where nobody finds it.
    let cut_short = "PRAGMA foreign_keys=ON;
        CREATE TABLE cut(id INTEGER PRIMARY KEY,
            n INTEGER REFERENCES cut(id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER cut_short AFTER DELETE ON chat_rewind_undos
        BEGIN INSERT INTO cut(n) VALUES(99); END;";
    chats.db.execute_batch(cut_short).unwrap();
    assert!(chats.undo_rewind(&undo, None).is_err());
    assert_eq!(chats.rewind_undo(chat)?.as_ref(), Some(&undo));
    assert!(copy.exists());
    let whole = "DROP TRIGGER cut_short; DROP TABLE cut; PRAGMA foreign_keys=OFF";
    chats.db.execute_batch(whole).unwrap();
    chats.hide_files_put_away(session.parse().unwrap())?;
    assert!(!copy.exists());

    // Taken back itself, it goes to the others.
    assert_eq!(f.back(chat, three)?, undo);
    lost("four")?;
    chats.undo_rewind(&undo, None)?;
    assert_eq!(f.asked(chat)?, ["one", "two", "three", "four"]);
    assert_eq!(fs::read_to_string(&copy)?, "A copy for the agent");
    f.over(&undo);

    // One with an answer, or that the agent has written down, ends it.
    for reached in [
        "UPDATE turns SET answer='Well' WHERE number=?",
        "INSERT INTO chat_turn_ends SELECT session,'t','m','\"home\"' FROM turns WHERE number=?",
        "UPDATE turns SET state='completed' WHERE number=?",
    ] {
        f.turn(chat, "between", &[])?;
        let five = f.turn(chat, "five", &[])?.0;
        let undo = f.back(chat, five)?;
        let six = lost("six")?;
        assert!(chats.rewind_undo(chat)?.is_some());
        f.sql(reached, [six]);
        f.over(&undo);
    }
    Ok(())
}

#[test]
fn a_half_reply_goes_with_its_turn_and_not_before() -> io::Result<()> {
    let f = Fixture::new()?;
    f.turn(f.chat, "one", &[])?;
    let (two, session) = f.turn(f.chat, "two", &[])?;
    let folder = f.chats.store.root.join(session.to_string());
    fs::create_dir(&folder)?;
    let half = folder.join("live");
    fs::write(&half, "Half a sen")?;
    let undo = f.back(f.chat, two)?;
    f.chats.tidy_undos()?;
    f.chats.undo_rewind(&undo, None)?;
    assert!(half.exists());
    f.back(f.chat, two)?;
    f.turn(f.chat, "three", &[])?;
    f.chats.tidy_undos()?;
    assert!(!half.exists());
    Ok(())
}

#[test]
fn an_undo_waits_for_a_chat_with_nothing_queued() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    f.turn(chat, "one", &[])?;
    let two = f.turn(chat, "two", &[])?;
    let undo = f.back(chat, two.0)?;
    let queued = chats.queue_add(chat, "later".into())?;
    let refused = chats.undo_rewind(&undo, None).unwrap_err().to_string();
    assert!(refused.contains("queued messages"), "{refused}");
    assert_eq!(f.asked(chat)?, ["one"]);
    chats.queue_edit(chat, queued.id, queued.revision, None)?;
    chats.undo_rewind(&undo, None)?;
    assert_eq!(f.asked(chat)?, ["one", "two"]);
    Ok(())
}

#[test]
fn nothing_finds_the_turns_while_they_are_away() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let root = f.root.path().canonicalize()?;
    f.sql(
        "UPDATE chats SET cwd=?",
        [serde_json::to_vec(root.as_os_str())?],
    );
    f.turn(chat, "one", &[])?;
    let two = f.turn(chat, "two", &[])?;
    let set = "UPDATE turns SET created=?1,finished=?1";
    assert_eq!(chats.db.execute(set, [now()]).unwrap(), 2);
    f.sql("INSERT INTO stopped_turns VALUES(?)", [two.1.to_string()]);
    chats.configure_vault_search(true)?;
    let look = || -> io::Result<_> {
        let usage = chats.workspace_usage(&root, 1, None, false)?.buckets;
        let status = chats.vault_search_status()?;
        Ok((
            [
                chats.search("two", None, None, None, 9)?.hits.len(),
                chats.finished_since(1)?.len(),
                chats.list()?.len(),
                status["filesIndexed"].as_u64().unwrap() as usize,
            ],
            usage[0].completed_turns,
        ))
    };
    let shown = look()?;
    assert_eq!(shown, ([1, 2, 1, 1], 2));
    let undo = f.back(chat, two.0)?;
    let due = |status: Value| status["filesDue"].as_u64();
    assert_eq!(due(chats.vault_search_status()?), Some(0));
    // What was spent on them is counted all the same.
    assert_eq!(look()?, ([0, 1, 1, 1], 2));
    chats.undo_rewind(&undo, None)?;
    assert_eq!(look()?, shown);
    Ok(())
}

#[test]
fn an_undo_outlasts_a_full_store() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let kept = |turn: Uuid, bytes: u64| {
        let sql = "INSERT INTO chat_tool_outputs VALUES(?,'a',?,0,'','')";
        f.sql(sql, params![turn.to_string(), bytes]);
    };
    let one = f.turn(chat, "one", &[])?;
    kept(one.1, 200_000_000);
    let two = f.turn(chat, "two", &[f.picture()?])?;
    kept(two.1, 60_000_000);
    let undo = f.back(chat, two.0)?;

    // An agent of another chat goes over both limits.
    let other = chats.create(f.root.path(), Provider::Claude)?;
    let turn = f.turn(other, "three", &[])?.1;
    f.sql("UPDATE chat_attachments SET size=1024*1024*1024", []);
    let mut png = io::Cursor::new(vec![]);
    let picture = image::RgbImage::new(4, 4);
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut steps = [Step {
        gave: vec![STANDARD.encode(png.get_ref())],
        output: Some("x".into()),
        all: Some(Output {
            start: "x".repeat(10_000_000),
            ..Default::default()
        }),
        ..Default::default()
    }];
    chats.store_steps(turn, &mut steps)?;
    assert!(steps[0].whole && steps[0].returned.is_empty());

    // Long outputs go by age as in any chat, and nothing else does.
    chats.undo_rewind(&undo, None)?;
    assert_eq!(f.asked(chat)?, ["one", "two"]);
    assert_eq!(f.count("SELECT count(*) FROM chat_attachments"), 1);
    assert!(chats.tool_output(one.1, "a")?.is_none());
    assert!(chats.tool_output(two.1, "a")?.is_some());
    Ok(())
}
