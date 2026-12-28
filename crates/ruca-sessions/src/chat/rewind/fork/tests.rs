use super::*;
use crate::chat::{
    codex::Selection, completion::CompletionReader, files, options::Options, outputs::Output,
    rewind::tests::Fixture, steps::Step, titles::Change,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{fs, path::Path, process::Command};

impl Fixture {
    fn said(&self, chat: Uuid) -> io::Result<Vec<String>> {
        let turns = self.chats.history(chat, None, 99)?;
        Ok(turns.into_iter().map(|turn| turn.prompt).collect())
    }

    fn refused(&self, chat: Uuid, turn: u64, why: &str) {
        let before = self.count("SELECT count(*) FROM chats");
        let said = self.chats.fork(chat, turn).unwrap_err().to_string();
        assert!(said.contains(why), "{said}");
        assert_eq!(self.count("SELECT count(*) FROM chats"), before);
    }
}

#[test]
fn a_fork_has_the_turns_up_to_the_reply_and_the_chat_stays() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let one = f.turn(chat, "one", &[])?;
    let two = f.turn(chat, "two", &[])?;
    f.turn(chat, "three", &[])?;
    let steps = r#"[{"action":"Read","target":"a.rs"},{"action":"Read","target":"b.rs"}]"#;
    f.sql(
        "UPDATE turns SET steps=?,state='interrupted',error='Stopped',finished=9 WHERE number=?",
        params![steps, two.0],
    );
    let (item, session) = (Uuid::new_v4().to_string(), one.1.to_string());
    f.sql("INSERT INTO chat_asks(item,chat,session,created,label,state,said) VALUES(?,?,?,1,'Plan','done','Approved')",
        params![item, chat.to_string(), session]);
    f.sql("INSERT INTO chat_plans(id,plan) VALUES(?,'# Plan')", [item]);
    f.sql(
        "INSERT INTO chat_usage_limits(session,resets,auto) VALUES(?,1,1)",
        [two.1.to_string()],
    );
    let (model, goal) = (Some("claude-opus-5-5".to_owned()), Some("Ship".to_owned()));
    chats.options(chat, Some(model.clone()), Some(goal))?;
    let pick = Selection {
        model: model.clone(),
        effort: Some("high".into()),
        fast: true,
    };
    chats.pick_effort(chat, &pick)?;
    chats.set_permission(chat, Some("accept-edits"))?;
    crate::chat::plans::set(&chats.db, &chat.to_string(), true)?;
    let homes = "CREATE TABLE paired_agent_homes(chat TEXT PRIMARY KEY,identity BLOB NOT NULL)";
    chats.db.execute_batch(homes).unwrap();
    let home = "INSERT INTO paired_agent_homes VALUES(?,x'01')";
    f.sql(home, [chat.to_string()]);
    let old = (
        serde_json::to_string(&chats.history(chat, None, 9)?)?,
        chats.asks(chat, Some(1..=9))?,
        serde_json::to_string(&chats.stored_options(chat)?)?,
    );

    let fork = chats.fork(chat, two.0)?;
    assert_eq!(f.said(fork)?, ["one", "two"]);
    let turns = chats.history(fork, None, 9)?;
    assert_eq!(
        (turns[1].state.as_str(), turns[1].steps.len()),
        ("interrupted", 2)
    );
    assert_eq!(turns[1].error.as_deref(), Some("Stopped"));
    assert_eq!((turns[1].created_ms, turns[1].finished_ms), (1, Some(9)));
    let asks = chats.asks(fork, Some(turns[0].number..=turns[1].number))?;
    assert_eq!(
        (asks[0].turn, asks[0].said.as_str()),
        (turns[0].number, "Approved")
    );
    assert_eq!(asks[0].plan.as_deref(), Some("# Plan"));
    // The agent goes on from where it was, and the goal was for the other chat.
    let end = |session: Uuid| chats.turn_end(&session.to_string()).map(Option::unwrap);
    let (thread, message) = (end(two.1)?.thread, end(two.1)?.message);
    assert_eq!(chats.pending_fork(fork)?, Some((thread, message)));
    assert!(
        chats.stored_options(fork)?
            == Options {
                model,
                reasoning_effort: Some("high".into()),
                fast: true,
                goal: None,
                permission: Some("accept-edits".into()),
            }
    );
    assert_eq!(chats.plan_mode(fork)?, Some(true));
    assert_eq!(chats.usage_limit(fork)?, None);
    let homes = "SELECT count(*) FROM paired_agent_homes WHERE identity=x'01'";
    assert_eq!(f.count(homes), 2);
    // It was made now, however old its turns are.
    let listed = chats.vault_list(serde_json::json!({}), None)?;
    let first = &listed["sessions"][0];
    assert_eq!(first["title"], "Fork · one");
    assert_eq!(first["updatedAt"], first["createdAt"]);
    chats.configure_vault_search(true)?;
    let query = serde_json::json!({"query":"one","filters":{"sort":"newest"}});
    let found = chats.local_vault_search(serde_json::from_value(query)?)?;
    assert_eq!(found.hits[0].0, fork);
    assert_eq!(found.hits[0].1["updatedAt"], first["createdAt"]);
    let from = |chat, name: &str, through| {
        Some(Forked {
            source: Some((chat, Some(name.to_owned()))),
            through: Some(through),
            terminal: None,
        })
    };
    assert_eq!(chats.forked_from(fork)?, from(chat, "one", turns[1].number));
    assert_eq!(chats.info(fork)?.title.as_deref(), Some("Fork · one"));

    let now = (
        serde_json::to_string(&chats.history(chat, None, 9)?)?,
        chats.asks(chat, Some(1..=9))?,
        serde_json::to_string(&chats.stored_options(chat)?)?,
    );
    assert_eq!(now, old);
    assert_eq!(
        (chats.pending_fork(chat)?, chats.forked_from(chat)?),
        (None, None)
    );

    // Its name can be changed, and one of the fork's turns can be taken back or forked again.
    let title = chats.chat_title(fork)?;
    chats.change_title(fork, title.revision, Change::Generated("Other".into()))?;
    let again = chats.fork(fork, turns[0].number)?;
    assert_eq!(chats.info(again)?.title.as_deref(), Some("Fork · Other"));
    let twice = chats.fork(again, chats.history(again, None, 1)?[0].number)?;
    assert_eq!(chats.info(twice)?.title.as_deref(), Some("Fork · Other"));
    chats.rewind(&chats.review_rewind(fork, turns[1].number)?)?;
    assert_eq!(chats.forked_from(fork)?, from(chat, "one", turns[0].number));
    chats.rewind(&chats.review_rewind(fork, turns[0].number)?)?;
    assert_eq!(chats.forked_from(fork)?.unwrap().through, None);
    assert_eq!(f.said(again)?, ["one"]);
    Ok(())
}

#[test]
fn a_fork_has_pictures_and_files_of_its_own() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let (sent, made, later) = (f.picture()?, f.picture()?, f.picture()?);
    let file = |name| {
        let id = attachments::store(&chats.db, chat, name, b"text")?;
        chats.lay_file(chat, id)
    };
    let (first, steered, answered) = (file("a.txt")?, file("b.txt")?, file("c.txt")?);
    let note = |file: &files::Attached| files::notes(std::slice::from_ref(file));
    let one = f.turn(chat, &format!("Read{}", note(&first)), &[sent])?;
    let steps = serde_json::json!([
        {"action":"Read","target":first.path},
        {"action":"Steered","target":format!("And{}", note(&steered)),"steer":{"images":[sent],"after":0}},
        {"action":"Called","target":"shot","returned":[made]}]);
    f.sql(
        "UPDATE turns SET steps=? WHERE number=?",
        params![steps.to_string(), one.0],
    );
    let said = format!("You answered: Q? → [c.txt]{}", note(&answered));
    f.sql(
        "INSERT INTO chat_asks(item,chat,session,created,label,state,said) VALUES('i',?,?,1,'Q?','done',?)",
        params![chat.to_string(), one.1.to_string(), said],
    );
    f.turn(chat, "two", &[later])?;

    let fork = chats.fork(chat, one.0)?;
    let turn = chats.history(fork, None, 1)?.remove(0);
    let answer = chats.asks(fork, Some(turn.number..=turn.number))?.remove(0);
    let brought = &answer.files[0];
    assert!(brought.id != answered.id && brought.path.contains(&fork.to_string()));
    assert_eq!(fs::read(&brought.path)?, b"text");
    let own = files::split(&turn.prompt).1.remove(0);
    let also = files::split(&turn.steps[1].target).1.remove(0);
    assert!(own.id != first.id && also.id != steered.id);
    assert_eq!(fs::read(&own.path)?, b"text");
    // What the agent did is told as it was.
    assert_eq!(turn.steps[0].target, first.path);
    let steer = turn.steps[1].steer.as_ref().unwrap();
    assert_eq!(steer.images, turn.image_attachments);
    let mut has: Vec<_> = chats.attachments(fork)?.into_iter().map(|a| a.id).collect();
    let mut shown = vec![own.id, also.id, brought.id];
    shown.extend([steer.images[0], turn.steps[2].returned[0]]);
    has.sort();
    shown.sort();
    assert_eq!(has, shown);

    // The agent of the fork knows the files by their old place, which stays as long as it does.
    let granted = |chat| {
        let mut cmd = Command::new("claude");
        chats.grant_files(&mut cmd, Provider::Claude, chat);
        let args = cmd.get_args().map(|arg| arg.to_string_lossy().into_owned());
        let mut rules: Vec<_> = args.filter(|arg| arg != "--allowedTools").collect();
        rules.sort();
        rules
    };
    let folder = |path: &str| Path::new(path).parent().unwrap().to_owned();
    let rule = |folder: &Path| format!("Read(/{}/**)", folder.display());
    if cfg!(unix) {
        let mut rules = vec![
            rule(folder(&own.path).parent().unwrap()),
            rule(&folder(&first.path)),
            rule(&folder(&steered.path)),
            rule(&folder(&answered.path)),
        ];
        rules.sort();
        assert_eq!(granted(fork), rules);
        assert_eq!(granted(chat), [rule(folder(&first.path).parent().unwrap())]);
    }
    let again = chats.fork(fork, turn.number)?;
    f.back_for_good(chat, one.0)?;
    assert!(chats.attachments(chat)?.is_empty());
    for id in shown {
        chats.verified_attachment(fork, id, 9)?;
    }
    assert!(Path::new(&first.path).exists());
    f.back_for_good(fork, turn.number)?;
    assert!(Path::new(&first.path).exists() && !Path::new(&own.path).exists());
    assert_eq!(granted(again).len(), 4);
    let turn = chats.history(again, None, 1)?[0].number;
    f.back_for_good(again, turn)?;
    assert!(!Path::new(&first.path).exists() && !Path::new(&steered.path).exists());
    assert_eq!(f.count("SELECT count(*) FROM chat_fork_files"), 0);
    Ok(())
}

#[test]
fn a_picture_of_a_tool_that_makes_room_stays_with_the_fork() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let mut png = io::Cursor::new(vec![]);
    let picture = image::RgbImage::new(4, 4);
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let shot = attachments::store(&chats.db, chat, "Tool image.png", png.get_ref())?;
    let one = f.turn(chat, "one", &[])?;
    let steps = serde_json::json!([{"action":"Called","target":"shot","returned":[shot]}]);
    f.sql(
        "UPDATE turns SET steps=? WHERE number=?",
        params![steps.to_string(), one.0],
    );
    let fork = chats.fork(chat, one.0)?;
    let later = now() + 60_000;
    for chat in [chat, fork] {
        let two = f.turn(chat, "two", &[])?.0;
        f.sql("UPDATE turns SET created=? WHERE number=?", [later, two]);
    }

    // A file of the user's takes what is left of the room, so that one picture has to go.
    let other = chats.create(f.root.path(), Provider::Claude)?;
    let size = 1024 * 1024 * 1024 - attachments::stored(&chats.db)?;
    f.sql(
        "INSERT INTO chat_attachments(id,chat,name,size,received,ready,updated)
         VALUES('mine',?,'Tool image.png',?2,?2,1,0)",
        params![other.to_string(), size],
    );
    attachments::DISK.set(Some(u64::MAX));
    let gave = vec![STANDARD.encode(png.get_ref())];
    let mut steps = [Step {
        gave,
        ..Default::default()
    }];
    chats.store_steps(f.turn(other, "three", &[])?.1, &mut steps)?;
    assert_eq!(
        (steps[0].returned.len(), steps[0].withheld.as_ref()),
        (1, None)
    );

    let step = chats.history(chat, Some(one.0 + 1), 1)?[0].steps.remove(0);
    let note = Some("Older image deleted to make room.");
    assert_eq!((step.returned.len(), step.withheld.as_deref()), (0, note));
    assert!(chats.verified_attachment(chat, shot, 1 << 20).is_err());
    let own = chats.history(fork, None, 9)?[0].steps[0].returned[0];
    let (_, bytes) = chats.verified_attachment(fork, own, 1 << 20)?;
    assert_eq!(bytes, *png.get_ref());
    assert_eq!(f.count("SELECT count(*) FROM chat_attachments"), 3);
    Ok(())
}

#[test]
fn only_a_finished_reply_that_the_agent_still_has_is_forked() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let one = f.turn(chat, "one", &[f.picture()?])?;
    let two = f.turn(chat, "two", &[])?;
    let set = "UPDATE turns SET state=?,created=? WHERE number=?";
    f.sql(set, params!["running", now(), two.0]);
    f.refused(chat, two.0, "not done with this reply");
    // A turn that runs is no matter to an earlier reply.
    assert_eq!(f.said(chats.fork(chat, one.0)?)?, ["one"]);
    // Unless that is a summary, which the first message could no longer go back behind.
    for summary in [
        "prompt='/compact'",
        r#"prompt='two',steps='[{"action":"Compacting context…","target":""}]'"#,
    ] {
        let now = format!("UPDATE turns SET {summary} WHERE number=?");
        f.sql(&now, [two.0]);
        f.refused(chat, one.0, "is summarizing");
    }
    f.sql(set, params!["completed", 1, two.0]);
    f.refused(chat, two.0 + 100, "no longer in the chat");

    let gemini = chats.create(f.root.path(), Provider::Gemini)?;
    let imported = chats.create(f.root.path(), Provider::Claude)?;
    f.sql(
        "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'claude','x')",
        [imported.to_string()],
    );
    for chat in [gemini, imported] {
        let turn = f.turn(chat, "one", &[])?;
        f.refused(chat, turn.0, "can't be forked");
    }

    // All of it or nothing.
    attachments::DISK.set(Some(attachments::SPARE));
    f.refused(chat, one.0, "disk is nearly full");
    attachments::DISK.set(None);
    assert_eq!(
        f.count("SELECT count(*) FROM turns WHERE chat NOT IN (SELECT id FROM chats)"),
        0
    );

    // The pictures are copied first, so that other chats can write in between. What Ruca leaves
    // when it ends there is no chat, and goes like an upload that was never finished.
    let unfinished = || f.count("SELECT count(*) FROM chat_attachments WHERE ready=0");
    let run = |sql: &str| chats.db.execute_batch(sql).unwrap();
    let stop = |name: &str, on: &str| {
        run(&format!(
            "CREATE TRIGGER {name} BEFORE {on} BEGIN SELECT RAISE(ABORT,'{name}'); END"
        ));
    };
    stop("no_fork", "INSERT ON chat_forks");
    f.refused(chat, one.0, "no_fork");
    assert_eq!(unfinished(), 0);
    stop("ended", "DELETE ON chat_attachments");
    f.refused(chat, one.0, "no_fork");
    assert_eq!(unfinished(), 1);
    run("DROP TRIGGER no_fork; DROP TRIGGER ended");
    f.sql("UPDATE chat_attachments SET updated=0 WHERE ready=0", []);
    f.picture()?;
    assert_eq!(unfinished(), 0);
    assert_eq!(
        f.count("SELECT count(DISTINCT id) FROM chat_attachment_chunks"),
        f.count("SELECT count(*) FROM chat_attachments")
    );

    // A summary knows what came after the place, also when it is made before the first message.
    let waits = chats.fork(chat, two.0)?;
    let kept = f.root.path().join("claude/projects/here");
    let log = fs::read_dir(&kept)?.next().unwrap()?.path();
    let whole = fs::read_to_string(&log)?;
    fs::write(
        &log,
        format!("{whole}{{\"subtype\":\"compact_boundary\"}}\n"),
    )?;
    f.refused(chat, two.0, "has summarized");
    let late = chats.claude_resume(waits, None).unwrap_err().to_string();
    assert!(late.contains("has summarized"), "{late}");
    fs::write(&log, whole)?;
    assert_eq!(chats.claude_resume(waits, None)?.len(), 5);
    fs::remove_file(&log)?;
    f.refused(chat, two.0, "no longer has that place");
    f.sql(
        "DELETE FROM chat_turn_ends WHERE session=?",
        [one.1.to_string()],
    );
    f.refused(chat, one.0, "no record of where");
    Ok(())
}

#[test]
fn a_fork_starts_after_the_last_clear_before_the_reply() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.chat;
    let one = f.turn(chat, "one", &[])?;
    let two = f.turn(chat, "two", &[])?;
    let three = f.turn(chat, "three", &[])?;
    f.turn(chat, "four", &[])?;
    for turn in [one, three] {
        f.sql(
            "INSERT INTO chat_context_clears VALUES(?,?,'v',?)",
            params![turn.1.to_string(), chat.to_string(), turn.0],
        );
    }
    let fork = f.chats.fork(chat, three.0)?;
    assert_eq!(f.said(fork)?, ["two", "three"]);
    // The first reply is not cleared from what is forked before that.
    assert_eq!(f.said(f.chats.fork(chat, one.0)?)?, ["one"]);
    assert!(
        f.chats
            .history(fork, None, 9)?
            .iter()
            .all(|t| !t.context_cleared)
    );
    assert_eq!(f.said(f.chats.fork(chat, two.0)?)?, ["two"]);
    Ok(())
}

#[test]
fn a_fork_shows_the_outputs_of_tools_also_once_the_chat_is_taken_back() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let mut last = 0;
    for prompt in ["one", "two"] {
        let turn = f.turn(chat, prompt, &[])?;
        let all = Output {
            start: prompt.into(),
            ..Default::default()
        };
        let step = Step {
            id: Some("a".into()),
            output: Some("…".into()),
            all: Some(all),
            ..Default::default()
        };
        chats.store_steps(turn.1, &mut [step])?;
        last = turn.0;
    }
    let shown = |chat: Uuid| -> io::Result<Vec<String>> {
        let turns = chats.history(chat, None, 9)?;
        assert!(turns.iter().all(|turn| turn.steps[0].whole));
        let read = |turn: &crate::chat::Turn| {
            let all = chats.tool_output(turn.session, "a")?;
            Ok(all.map_or_else(|| "gone".into(), |all| all.start))
        };
        turns.iter().map(read).collect()
    };
    let kept = |table: &str| f.count(&format!("SELECT count(*) FROM {table}"));
    let end = |chat: Uuid| Ok::<_, io::Error>(chats.history(chat, None, 1)?[0].number);
    let back = |chat: Uuid| f.back_for_good(chat, end(chat)?);
    let fork = chats.fork(chat, last)?;
    let again = chats.fork(fork, end(fork)?)?;
    // They take their room once.
    assert_eq!(kept("chat_tool_outputs"), 2);
    for gone in [chat, fork] {
        back(gone)?;
        assert_eq!(shown(gone)?, ["one"]);
        assert_eq!(shown(again)?, ["one", "two"]);
    }
    back(again)?;
    assert_eq!(shown(again)?, ["one"]);
    assert_eq!(
        (kept("chat_tool_outputs"), kept("chat_fork_outputs")),
        (1, 2)
    );
    // When newer ones took their room, all chats say so.
    f.sql("DELETE FROM chat_tool_outputs", []);
    for chat in [chat, fork, again] {
        assert_eq!(shown(chat)?, ["gone"]);
    }
    Ok(())
}

#[test]
fn what_came_along_is_neither_counted_nor_told_again() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let root = f.root.path().canonicalize()?;
    f.sql(
        "UPDATE chats SET cwd=?",
        [serde_json::to_vec(root.as_os_str())?],
    );
    let one = f.turn(chat, "one", &[])?;
    let at = now();
    let steps = r#"[{"action":"Started agent","target":"","id":"a","agent":{"name":"a","thread":"t","prompt":{"text":""},"state":"failed","answer":{"text":""},"steps":[]},"ended_ms":1}]"#;
    let steps = steps.replace("\"ended_ms\":1", &format!("\"ended_ms\":{at}"));
    f.sql(
        "UPDATE turns SET created=?1,finished=?1,steps=?2",
        params![at, steps],
    );
    chats.db.execute_batch("CREATE TABLE chat_token_usage(session TEXT PRIMARY KEY,input INTEGER NOT NULL,output INTEGER NOT NULL,cached INTEGER,written INTEGER,reasoning INTEGER)").unwrap();
    f.sql(
        "INSERT INTO chat_token_usage(session,input,output) VALUES(?,10,20)",
        [one.1.to_string()],
    );
    let spent = || -> io::Result<_> {
        let mut usage = chats.workspace_usage(&root, 1, None, false)?.buckets;
        let usage = usage.remove(0);
        Ok((
            usage.completed_turns,
            usage.input_tokens,
            usage.output_tokens,
        ))
    };
    assert_eq!(spent()?, (1, Some(10), Some(20)));
    assert_eq!(chats.dock(chat)?.failed.len(), 1);
    let mut told = vec![];
    let mut reader = CompletionReader::default();
    let store = chats.store.clone();
    let mut look = |after| reader.poll(&store, after, |info, _| told.push(info.id));
    let after = look(at - 1)?;

    let fork = chats.fork(chat, one.0)?;
    assert_eq!(look(after)?, after);
    assert_eq!(told, [chat]);
    assert_eq!(chats.finished_since(at - 1)?.len(), 1);
    assert_eq!(spent()?, (1, Some(10), Some(20)));
    assert!(chats.dock(fork)?.failed.is_empty());
    let turn = chats.history(fork, None, 1)?[0].number;
    chats.rewind(&chats.review_rewind(fork, turn)?)?;
    assert_eq!(spent()?, (1, Some(10), Some(20)));

    // Codex counts what a thread has spent since it began, also before the fork.
    let fork = chats.fork(chat, one.0)?;
    let new = f.turn(fork, "new", &[])?;
    f.sql(
        "UPDATE turns SET created=? WHERE number=?",
        params![at, new.0],
    );
    f.sql(
        "INSERT INTO chat_token_usage(session,input,output) VALUES(?,13,24)",
        [new.1.to_string()],
    );
    chats
        .db
        .execute("UPDATE chats SET provider='codex'", [])
        .unwrap();
    assert_eq!(spent()?, (2, Some(13), Some(24)));
    Ok(())
}

#[test]
fn a_new_message_is_not_taken_for_one_that_came_along() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let one = f.turn(chat, "one", &[])?;
    let fork = chats.fork(chat, one.0)?;
    let copied = chats.history(fork, None, 1)?[0].number;
    // As when an import with later turns is removed, whose numbers SQLite gives out again.
    let import = chats.create(f.root.path(), Provider::Claude)?;
    f.turn(import, "old", &[])?;
    f.back_for_good(fork, copied)?;
    f.sql("DELETE FROM turns WHERE chat=?", [import.to_string()]);
    let new = f.turn(fork, "new", &[])?;
    assert_eq!(new.0, copied);
    assert_eq!(chats.forked_from(fork)?.unwrap().through, None);
    let copies = format!("SELECT count(*) FROM turns t WHERE {COPIED}");
    assert_eq!(f.count(&copies), 0);
    Ok(())
}

#[test]
fn a_side_question_waits_in_its_fork_or_there_is_no_fork() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let set = |state: &str| {
        let sql = "UPDATE turns SET state=?,created=? WHERE prompt='two'";
        f.sql(sql, params![state, now()]);
    };
    assert_eq!(
        chats.newest_reply(chat)?,
        Err("Available after the first reply.")
    );
    let one = f.turn(chat, "one", &[])?;
    f.turn(chat, "two", &[])?;
    set("running");
    assert_eq!(chats.newest_reply(chat)?, Ok(one.0));
    let clear = "INSERT INTO chat_context_clears VALUES('a',?,'v',?)";
    f.sql(clear, params![chat.to_string(), one.0]);
    let why = "Available when this reply finishes.";
    assert_eq!(chats.newest_reply(chat)?, Err(why));
    f.sql("DELETE FROM chat_context_clears", []);

    chats.queue_add(chat, "later".into())?;
    crate::chat::plans::set(&chats.db, &chat.to_string(), true)?;
    let kept = |chat| Ok::<_, io::Error>(serde_json::to_string(&chats.history(chat, None, 9)?)?);
    let before = kept(chat)?;
    let (side, asked) = chats.fork_asking(chat, one.0, Some("왜?".into()))?;
    let (asked, waits) = (asked.unwrap(), chats.queue_list(side)?);
    assert_eq!((waits.len(), waits[0].prompt.as_str()), (1, "왜?"));
    assert_eq!((waits[0].id, waits[0].revision), (asked.id, asked.revision));
    // It is asked in the mode the chat is in.
    assert!(waits[0].plan);
    assert_eq!(f.said(side)?, ["one"]);
    assert_eq!(kept(chat)?, before);
    let queued = chats.queue_list(chat)?;
    assert_eq!((queued.len(), queued[0].prompt.as_str()), (1, "later"));
    // If Ruca closes before it is sent, it waits there for the user.
    let later = chats.queue_upcoming(side, now() + 1000)?;
    assert!(later.next.is_none() && later.held.unwrap().contains("closed before"));
    crate::chat::plans::set(&chats.db, &chat.to_string(), false)?;
    let (side, _) = chats.fork_asking(chat, one.0, Some("Why?".into()))?;
    assert!(!chats.queue_list(side)?[0].plan);
    let (side, asked) = chats.fork_asking(chat, one.0, None)?;
    assert!(asked.is_none() && chats.queue_list(side)?.is_empty());

    let made = || f.count("SELECT count(*) FROM chats");
    let all = made();
    let refused = |question: String| {
        let refused = chats.fork_asking(chat, one.0, Some(question));
        refused.unwrap_err().to_string()
    };
    assert!(refused("a".repeat(128 * 1024 + 1)).contains("128 KiB"));
    let full =
        "CREATE TRIGGER full BEFORE INSERT ON chat_prompts BEGIN SELECT RAISE(ABORT,'full'); END";
    chats.db.execute_batch(full).unwrap();
    assert!(refused("Why?".into()).contains("full"));
    assert_eq!(made(), all);

    // A turn that said nothing is no reply to go on from.
    set("failed");
    f.sql(
        "UPDATE turns SET answer=char(10)||' ' WHERE prompt='two' AND chat=?",
        [chat.to_string()],
    );
    assert_eq!(chats.newest_reply(chat)?, Ok(one.0));
    Ok(())
}

#[test]
fn a_side_question_after_a_summary_goes_on_from_it() -> io::Result<()> {
    use std::io::Write;
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let one = f.turn(chat, "one", &[])?;
    let log = fs::read_dir(f.root.path().join("claude/projects/here"))?.next();
    let mut log = fs::OpenOptions::new()
        .append(true)
        .open(log.unwrap()?.path())?;
    writeln!(log, "{{\"subtype\":\"compact_boundary\"}}")?;
    // Claude says nothing after it, as when Ruca compacts an idle chat by itself.
    let summary = f.turn(chat, "/compact", &[])?;
    f.sql("UPDATE turns SET answer='' WHERE number=?", [summary.0]);
    f.refused(chat, one.0, "has summarized");
    assert_eq!(chats.newest_reply(chat)?, Ok(summary.0));
    let (side, _) = chats.fork_asking(chat, summary.0, Some("Why?".into()))?;
    assert_eq!(f.said(side)?, ["one", "/compact"]);
    assert_eq!(chats.claude_resume(side, None)?.len(), 5);
    // One that did not get that far left the conversation as it was.
    f.sql(
        "UPDATE turns SET state='failed' WHERE number=?",
        [summary.0],
    );
    assert_eq!(chats.newest_reply(chat)?, Ok(one.0));
    Ok(())
}
