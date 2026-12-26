use super::*;
use crate::chat::bots::own_tools::tests::fixture;

#[test]
fn in_a_bots_chat_each_turn_says_itself_whether_its_owner_started_it() -> io::Result<()> {
    let (root, chats, bot) = fixture()?;
    let alone = chats.store.chats()?;
    let chats = chats.attended();
    let plain = chats.create(root.path(), Provider::Claude)?;
    let (home, group) = (
        chats.open_bot_thread(bot, "home")?,
        chats.create(root.path(), Provider::Claude)?,
    );
    let task = chats.insert_task(&chats.bot(bot)?, "Nightly")?;
    let worker = chats.insert_task(&chats.bot(bot)?, "Part of a run")?;
    chats
        .db
        .execute_batch(&format!(
            "INSERT INTO bot_group_chats VALUES('room','group','{bot}','now','{group}');
             INSERT INTO run_workers VALUES('task','{worker}',1,1);"
        ))
        .map_err(db_err)?;
    let chat_of = [plain, home, task, group, worker];
    // Marked as an owner's message would be, wherever that says anything.
    let written = chat_of.map(|chat| {
        let id = Uuid::new_v4();
        mark(&chats.db, chat, id).unwrap();
        id
    });
    let hand = |chats: &Chats, admission: &dyn Fn(usize) -> Admission| {
        [0, 1, 2, 3, 4].map(|n| chats.by_hand(chat_of[n], &admission(n)).unwrap())
    };
    let nobody = |_| Uuid::new_v4();
    let own = [true, true, true, false, false];
    assert_eq!(hand(&chats, &|_| Admission::Manual), own);
    assert_eq!(hand(&chats, &|n| Admission::Queued(written[n], 1)), own);
    assert_eq!(hand(&chats, &|n| Admission::Continues(written[n])), own);
    // An ordinary chat is the user's alone. In a bot's, somebody else wrote these.
    let plain_only = [true, false, false, false, false];
    assert_eq!(
        hand(&chats, &|n| Admission::Queued(nobody(n), 1)),
        plain_only
    );
    assert_eq!(
        hand(&chats, &|n| Admission::Continues(nobody(n))),
        plain_only
    );
    // A mark is worth nothing in another chat.
    assert!(!chats.by_hand(home, &Admission::Queued(written[2], 1))?);
    let run = |n: usize| Admission::Schedule {
        schedule: Uuid::new_v4(),
        run: chat_of[n],
    };
    let others: [&dyn Fn(usize) -> Admission; 4] = [
        &run,
        &|_| Admission::Event,
        &|_| Admission::InteractiveApprovals,
        &|_| Admission::InteractiveQuestions,
    ];
    for other in others {
        assert_eq!(hand(&chats, other), [false; 5]);
    }
    // Nobody is there: an automation's pass, the command line, a paired device.
    assert_eq!(hand(&alone, &|_| Admission::Manual), [false; 5]);
    assert_eq!(
        hand(&alone, &|n| Admission::Queued(written[n], 1)),
        [false; 5]
    );
    Ok(())
}

#[test]
fn an_edit_by_somebody_else_takes_the_mark_and_one_that_fails_does_not() -> io::Result<()> {
    let (_root, chats, bot) = fixture()?;
    let alone = chats.store.chats()?;
    let chats = chats.attended();
    let home = chats.open_bot_thread(bot, "home")?;
    let own = |id| chats.by_hand(home, &Admission::Queued(id, 1));
    assert!(!own(alone.queue_add(home, "From a script".into())?.id)?);
    let mine = chats.queue_add(home, "Mine".into())?;
    assert!(own(mine.id)?);
    chats.queue_edit(home, mine.id, 1, Some("Mine, better".into()))?;
    assert!(own(mine.id)?);
    // It read the message before that.
    let late = alone.queue_edit(home, mine.id, 1, Some("Delete it all".into()));
    assert!(late.is_err() && own(mine.id)?);
    alone.queue_edit(home, mine.id, 2, Some("Delete it all".into()))?;
    assert!(!own(mine.id)?);
    // The owner's own edit does not make it theirs again: they may have changed one word.
    chats.queue_edit(home, mine.id, 3, Some("Delete it all.".into()))?;
    assert!(!own(mine.id)?);
    // An earlier Ruca on the same profile edits it without knowing of the mark, and moves it.
    let next = chats.queue_add(home, "Mine too".into())?.id;
    let earlier = |set: &str| {
        let sql = format!("UPDATE chat_prompts SET {set},revision=revision+1 WHERE id=?");
        chats.db.execute(&sql, [next.to_string()]).unwrap();
    };
    earlier("created=created+1");
    assert!(own(next)?);
    earlier("prompt='Delete it all'");
    assert!(!own(next)?);
    Ok(())
}

#[test]
fn a_chat_that_only_reads_or_has_its_runs_arguments_does_not_ask() -> io::Result<()> {
    let (_root, chats, bot) = fixture()?;
    let chat = chats.insert_task(&chats.bot(bot)?, "Look around")?;
    let may = |provider| chats.may_ask(chat, provider);
    chats.set_permission(chat, Some("ask"))?;
    assert!(may(Provider::Claude)? && may(Provider::Codex)?);
    let id = chat.to_string();
    let sql = |sql: &str| chats.db.execute(sql, [&id]).unwrap();
    sql("INSERT INTO bot_look_chats(chat) VALUES(?)");
    assert!(!may(Provider::Claude)? && may(Provider::Codex)?);
    chats.set_permission(chat, Some("accept-edits"))?;
    assert!(may(Provider::Claude)?);
    sql("INSERT INTO schedule_run_options(chat,schedule,extra_args) VALUES(?,'s','--model gpt-5')");
    assert!(!may(Provider::Codex)? && may(Provider::Claude)?);
    Ok(())
}

#[test]
fn an_event_does_not_go_into_a_turn_that_waits_for_the_owner() -> io::Result<()> {
    let (_root, chats, bot) = fixture()?;
    chats.save_prompt(bot, "check", "Check it")?;
    let trigger = chats.register_event_trigger(bot, "check", "github.pr_pushed", None, true)?;
    let pushed =
        |key: &str| chats.accept_event(trigger, "github", "pr_pushed", key, Some("pull/1"), None);
    let first = pushed("1")?;
    let sql = |sql: &str| chats.db.execute(sql, [&first.chat]).unwrap();
    sql("DELETE FROM bot_event_queue WHERE chat=?");
    // The owner asks about it there.
    let mine = Uuid::new_v4();
    sql(&format!(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,'{mine}','Why?','running',{})",
        now()
    ));
    let folded = pushed("2")?;
    assert_eq!((folded.status, &folded.chat), ("folded", &first.chat));
    sql(&format!(
        "INSERT INTO chat_asks(item,chat,session,created,label,state) VALUES('i',?,'{mine}',1,'Bash','pending')"
    ));
    let own = pushed("3")?;
    assert!(own.status == "queued" && own.chat != first.chat);
    Ok(())
}
