use super::*;
use crate::{
    Store,
    chat::{Provider, find::Target},
};
use serde_json::json;

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    id: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(root.path(), Provider::Claude)?;
        Ok(Self { root, chats, id })
    }

    fn add(&self, prompt: &str, answer: &str, steps: serde_json::Value) -> u64 {
        let sql = "INSERT INTO turns(chat,session,prompt,answer,state,created,steps)
            VALUES(?,?,?,?,'completed',7,?)";
        let session = Uuid::new_v4().to_string();
        let row = params![
            self.id.to_string(),
            session,
            prompt,
            answer,
            steps.to_string()
        ];
        self.chats.db.execute(sql, row).unwrap();
        self.chats.db.last_insert_rowid() as u64
    }
}

#[test]
fn each_message_has_its_time_and_what_the_agent_wrote_next() -> io::Result<()> {
    let f = Fixture::new()?;
    let first = "그래요";
    let steer = |text: &str, images: &[Uuid], after: usize| {
        json!({"action":"Read your message","target":text,"started_ms":9,
            "steer":{"images":images,"after":after}})
    };
    let steps = json!([
        {"action":"Ran","target":"ls"},
        steer("Wait", &[], first.len()),
        steer("", &[Uuid::new_v4()], first.len()),
    ]);
    let turn = f.add("Go", &format!("{first}\n\nDone"), steps);
    let said = f.chats.said(f.id, Reach::default())?.said;
    let said: Vec<_> = said
        .iter()
        .map(|s| (s.turn, s.part, s.at_ms, &*s.text, s.pictures, &*s.reply))
        .collect();
    assert_eq!(
        said,
        [
            (turn, 0, 7, "Go", false, first),
            (turn, 1, 9, "Wait", false, ""),
            (turn, 2, 9, "", true, "Done"),
        ]
    );
    Ok(())
}

#[test]
fn a_later_look_reads_only_the_end_unless_older_turns_are_gone() -> io::Result<()> {
    let f = Fixture::new()?;
    let turns: Vec<_> = (0..30)
        .map(|n| f.add(&format!("{n}"), "", json!([])))
        .collect();
    let all = f.chats.said(f.id, Reach::default())?;
    assert_eq!((all.from, all.said.len()), (0, 30));
    let next = f.add("next", "", json!([]));
    let read = f.chats.said(f.id, all.reach)?;
    assert_eq!((read.from, read.said.len()), (turns[29], 2));
    assert_eq!(f.chats.said(f.id, read.reach)?.said[0].turn, next);

    // A rewind takes the last ones back.
    let sql = "DELETE FROM turns WHERE number>?";
    f.chats.db.execute(sql, [turns[28]]).unwrap();
    let read = f.chats.said(f.id, read.reach)?;
    assert_eq!((read.from, read.said.len()), (0, 29));
    let mut plan = f
        .chats
        .db
        .prepare(&format!("EXPLAIN QUERY PLAN {SINCE}"))
        .unwrap();
    let plan: Vec<String> = plan
        .query_map(params![f.id.to_string(), 0], |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        plan,
        ["SEARCH turns USING INDEX chat_turns (chat=? AND number>?)"]
    );
    Ok(())
}

fn write(f: &Fixture, sql: &str) {
    f.chats.db.execute_batch(sql).unwrap();
}

fn texts(f: &Fixture) -> io::Result<Vec<String>> {
    let read = f.chats.said(f.id, Reach::default())?;
    Ok(read.said.into_iter().map(|said| said.text).collect())
}

fn steered(id: Uuid, text: &str) -> serde_json::Value {
    json!({"action":"Read your message","target":text,"id":id,"steer":{"images":[],"after":0}})
}

#[test]
fn only_what_the_user_wrote_is_said_and_in_its_order() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.id;
    let turn = |prompt: &str| f.add(prompt, "Fine", json!([]));
    assert!(texts(&f)?.is_empty());

    turn("An event began this");
    turn("One");
    f.add("Two", "", json!([steered(Uuid::new_v4(), "One more")]));
    // The user can put a message into what an automation began.
    let run = f.add(
        "The automation's text",
        "",
        json!([steered(Uuid::new_v4(), "Mine in it")]),
    );
    let handoff = turn("Another bot's task");
    turn(continuation::MESSAGE);
    turn(limits::MESSAGE);
    let compacted = turn("/compact");
    let batch = turn("Queued #1\n\nThree\n\n---\n\nQueued #2\n\nFour");
    write(
        &f,
        &format!(
            "INSERT INTO bot_events(trigger_id,key,occurred,chat) VALUES('t','k',1,'{chat}');
             INSERT INTO schedule_run_turns(run,chat,turn) VALUES('r','{chat}',{run});
             INSERT INTO bot_handoffs(id,sender,target,grant_generation,parent,child,turn,saved)
                VALUES('h','a','b','g','p','{chat}',{handoff},'s');
             INSERT INTO chat_prompt_cache(chat,compacted) VALUES('{chat}',{compacted});"
        ),
    );
    let read = f.chats.said(chat, Reach::default())?;
    let said: Vec<_> = read.said.iter().map(|said| &*said.text).collect();
    let mine = ["One", "Two", "One more", "Mine in it", "Three", "Four"];
    assert_eq!(said, mine);
    assert_eq!((read.said[3].turn, read.said[3].part), (run, 1));
    // Those of a batch lead to its turn, and have its reply.
    for said in &read.said[4..] {
        assert_eq!((said.turn, said.part, &*said.reply), (batch, 0, "Fine"));
    }

    // Without those records the same texts are the user's own.
    write(&f, "DELETE FROM bot_events; DELETE FROM chat_prompt_cache;");
    let said = texts(&f)?;
    assert_eq!(said[..2], ["An event began this", "One"]);
    assert!(said.contains(&"/compact".to_owned()));
    // What a run gives its worker is not.
    write(
        &f,
        &format!("INSERT INTO run_workers(task,chat,turn,created) VALUES('t','{chat}',1,1)"),
    );
    assert_eq!(texts(&f)?, ["One more", "Mine in it"]);
    Ok(())
}

#[test]
fn what_an_earlier_ruca_ran_on_a_schedule_is_left_out() -> io::Result<()> {
    let f = Fixture::new()?;
    f.add("The automation's text", "", json!([]));
    f.add("Mine", "", json!([]));
    let sql = format!(
        "INSERT INTO scheduled_work(schedule,slot,chat) VALUES('s',1,'{}')",
        f.id
    );
    write(&f, &sql);
    assert_eq!(texts(&f)?, ["Mine"]);
    Ok(())
}

#[test]
fn what_waits_in_the_running_turn_comes_last() -> io::Result<()> {
    let f = Fixture::new()?;
    let turn = f.add("Go", "", json!([steered(Uuid::new_v4(), "Read")]));
    let sql = "INSERT INTO chat_steers(id,chat,session,prompt,revision,created,image_ids)
        SELECT ?,chat,session,?,1,8,'[]' FROM turns";
    for text in ["Wait", "Then go"] {
        let row = params![Uuid::new_v4().to_string(), text];
        f.chats.db.execute(sql, row).unwrap();
    }
    let all = f.chats.said(f.id, Reach::default())?;
    let said = |read: &Read| -> Vec<_> {
        let said = read.said.iter();
        said.map(|s| (s.turn, s.part, s.text.clone())).collect()
    };
    let texts = ["Go", "Read", "Wait", "Then go"].map(String::from);
    let parts = texts.into_iter().enumerate();
    let expected: Vec<_> = parts.map(|(part, text)| (turn, part, text)).collect();
    assert_eq!(said(&all), expected);
    // The next look takes their place as well.
    assert_eq!(said(&f.chats.said(f.id, all.reach)?), expected);
    Ok(())
}

#[test]
fn what_another_agent_sent_is_left_out_however_it_arrived() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.id);
    let version = chats.queue_review(chat)?.delivery.version;
    chats.set_queue_paused(chat, true, &version)?;
    let target = Target::capture(chats, chat)?;
    let send = |text: &str| -> io::Result<Uuid> {
        let access = crate::chat::agent_delivery::Access {
            chat,
            target: &target,
            runtime: "runtime",
            registration: "project",
        };
        let worker = f.root.path().join("no-worker");
        let sent = chats.send_agent_message(access, Uuid::new_v4(), text, &worker)?;
        let id = sent["receipt"]["chat"]["operationId"].as_str();
        id.unwrap_or_default().parse().map_err(io::Error::other)
    };
    // On its own, into a running turn, and with one of the user's as a batch.
    let alone = send("Alone")?;
    let into = send("Into the turn")?;
    let batched = send("With others")?;
    let turn = f.add("Alone", "", json!([]));
    let own = "UPDATE turns SET session=? WHERE number=?";
    let row = params![alone.to_string(), turn];
    chats.db.execute(own, row).unwrap();
    let steps = json!([
        steered(into, "Into the turn"),
        steered(Uuid::new_v4(), "Mine too"),
    ]);
    f.add("Mine", "", steps);
    // The agent's reads like more of them, which are not the user's for that.
    let theirs = "With others\n\n---\n\nQueued #2\n\nNot mine";
    let batch = format!("Queued #1\n\n{theirs}\n\n---\n\nQueued #2\n\nAnd mine");
    let turn = f.add(&batch, "", json!([]));
    let request = Uuid::new_v4();
    write(
        &f,
        &format!(
            "CREATE TABLE IF NOT EXISTS chat_queue_batches(
                request TEXT PRIMARY KEY,chat TEXT NOT NULL,session TEXT NOT NULL,turn INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS chat_queue_batch_items(
                item TEXT PRIMARY KEY,request TEXT NOT NULL,position INTEGER NOT NULL,
                start_byte INTEGER NOT NULL,size INTEGER NOT NULL);
             INSERT INTO chat_queue_batches(request,chat,session,turn)
                SELECT '{request}',chat,session,number FROM turns WHERE number={turn};
             INSERT INTO chat_queue_batch_items(item,request,position,start_byte,size)
                VALUES('{batched}','{request}',0,11,{}),('{}','{request}',1,{},8);",
            theirs.len(),
            Uuid::new_v4(),
            batch.len() - 8,
        ),
    );
    assert_eq!(texts(&f)?, ["Mine", "Mine too", "And mine"]);
    Ok(())
}
