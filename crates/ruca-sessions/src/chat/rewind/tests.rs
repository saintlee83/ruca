use super::*;
use crate::{Store, chat::bots::Role};
use std::collections::BTreeSet;

pub(super) struct Fixture {
    pub root: tempfile::TempDir,
    pub chats: Chats,
    pub chat: Uuid,
}

const THREAD: &str = "5f0c1f8e-52b8-4a0a-8f5c-0f3e7f1f5a11";

impl Fixture {
    /// Every table a turn can have rows in is there from the start.
    pub fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("claude/projects/here"))?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let chat = chats.create(root.path(), Provider::Claude)?;
        chats.db.execute_batch(
            "CREATE TABLE stopped_turns(session TEXT PRIMARY KEY);
             CREATE TABLE chat_send_now(session TEXT PRIMARY KEY, asked INTEGER NOT NULL);
             CREATE TABLE chat_stops(session TEXT PRIMARY KEY, asked INTEGER NOT NULL);
             CREATE TABLE chat_usage_limits(session TEXT PRIMARY KEY, resets INTEGER, auto INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE chat_signed_out(session TEXT PRIMARY KEY);
             CREATE TABLE chat_question_turns(session TEXT PRIMARY KEY);
             CREATE TABLE chat_questions(item TEXT PRIMARY KEY,session TEXT NOT NULL);
             CREATE TABLE chat_approval_turns(session TEXT PRIMARY KEY);
             CREATE TABLE chat_tool_approvals(item TEXT PRIMARY KEY,session TEXT NOT NULL);
             CREATE TABLE chat_context_clears(request TEXT PRIMARY KEY,chat TEXT NOT NULL,version TEXT NOT NULL,
                after_turn INTEGER NOT NULL,UNIQUE(chat,after_turn));",
        ).map_err(db_err)?;
        Ok(Self { root, chats, chat })
    }

    pub fn sql(&self, sql: &str, params: impl rusqlite::Params) {
        assert_eq!(self.chats.db.execute(sql, params).unwrap(), 1, "{sql}");
    }

    pub fn count(&self, sql: &str) -> u64 {
        self.chats.db.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// A completed turn of `chat` whose last message Claude has on disk.
    pub fn turn(&self, chat: Uuid, prompt: &str, images: &[Uuid]) -> io::Result<(u64, Uuid)> {
        use std::io::Write;
        let session = Uuid::new_v4();
        self.sql(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,image_ids) VALUES(?,?,?,'Yes','completed',1,?)",
            params![chat.to_string(), session.to_string(), prompt, serde_json::to_string(images)?],
        );
        let number = self.chats.db.last_insert_rowid() as u64;
        let message = Uuid::new_v4();
        let home = self.root.path().join("claude");
        self.chats.turn_reached(
            session,
            &serde_json::json!({"type":"assistant","session_id":THREAD,"uuid":message,"parent_tool_use_id":null}),
            Some(&home),
        )?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.join(format!("projects/here/{THREAD}.jsonl")))?;
        writeln!(file, "{{\"type\":\"assistant\",\"uuid\":\"{message}\"}}")?;
        Ok((number, session))
    }

    /// Goes back to before a turn, with no way to undo it.
    pub fn back_for_good(&self, chat: Uuid, turn: u64) -> io::Result<()> {
        self.chats.rewind(&self.chats.review_rewind(chat, turn)?)?;
        end(&self.chats.db, &chat.to_string())?;
        self.chats.tidy_files();
        Ok(())
    }

    /// Everything in the chat database, a line for each row.
    pub fn dump(&self) -> Vec<String> {
        let names = "SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name";
        let mut names = self.chats.db.prepare(names).unwrap();
        let names = names.query_map([], |r| r.get(0)).unwrap();
        let names: Vec<String> = names.collect::<Result<_, _>>().unwrap();
        let mut rows = vec![];
        for table in names {
            let mut all = (self.chats.db)
                .prepare(&format!("SELECT * FROM {table}"))
                .unwrap();
            let columns = all.column_count();
            let mut all = all.query([]).unwrap();
            while let Some(row) = all.next().unwrap() {
                let of = |at| row.get::<_, rusqlite::types::Value>(at).unwrap();
                rows.push(format!(
                    "{table} {:?}",
                    (0..columns).map(of).collect::<Vec<_>>()
                ));
            }
        }
        rows.sort();
        rows
    }

    pub fn picture(&self) -> io::Result<Uuid> {
        super::super::attachments::store(&self.chats.db, self.chat, "a.png", b"not empty")
    }
}

/// The columns that name a turn and stay as they are, and why.
const STAYS: &[(&str, &str)] = &[
    // Reports go on counting what was spent.
    ("chat_token_usage", "session"),
    ("chat_rewound_turns", "session"),
    // Receipts: a client that asks again must not have its message sent twice.
    ("chat_queue_batches", "session"),
    ("chat_queue_batches", "turn"),
    // Only of chats that a bot, a group, a run or an automation has, which cannot go back.
    ("bot_handoffs", "turn"),
    ("bot_group_deliveries", "turn"),
    ("bot_group_answers_seen", "turn"),
    ("bot_gates", "turn"),
    ("run_workers", "turn"),
    ("run_coordinator_inputs", "session"),
    ("run_mail", "session"),
    ("run_peer_answers", "session"),
    ("run_peer_questions", "session"),
    // The original host identity is part of the same non-rewindable dispatch.
    ("run_peer_launch_hosts", "session"),
    ("run_peer_workers", "session"),
    ("run_peer_workers", "turn"),
    ("run_worker_lifecycle", "turn"),
    ("run_worker_lifecycle", "session"),
    ("schedule_run_turns", "turn"),
    ("schedule_run_cancellations", "turn"),
    ("schedule_run_cancellations", "session"),
    // A terminal, not a turn of the chat.
    ("schedule_terminal_runs", "session"),
    // In a database of its own: an agent's session that is not Ruca's.
    ("files", "session"),
    // Empty once no turn runs, and kept up to date by its own triggers.
    ("chat_search_dirty", "turn"),
    // Go with their turn by a trigger, which an earlier Ruca fires too.
    ("chat_tool_outputs", "session"),
    ("chat_fork_outputs", "session"),
    // Removed by hand, by its number.
    ("chat_context_clears", "after_turn"),
];

#[test]
fn a_new_table_about_turns_goes_or_is_listed_as_staying() {
    fn sources(dir: &Path, text: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, text);
            } else if path.extension().is_some_and(|kind| kind == "rs")
                && !path.ends_with("tests.rs")
            {
                text.push(fs::read_to_string(path).unwrap());
            }
        }
    }
    let mut files = vec![];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/chat");
    sources(&src, &mut files);
    files.push(fs::read_to_string(src.with_extension("rs")).unwrap());
    let mut found = BTreeSet::new();
    for text in &files {
        for made in text.split("CREATE TABLE ").skip(1) {
            let made = made.strip_prefix("IF NOT EXISTS ").unwrap_or(made);
            let Some((table, rest)) = made.split_once('(') else {
                continue;
            };
            let columns = rest.split(';').next().unwrap();
            for part in columns.split([',', '\n', '"', '(']) {
                let mut words = part.split_whitespace();
                if let Some(column @ ("session" | "turn" | "after_turn")) = words.next()
                    && words
                        .next()
                        .is_some_and(|kind| ["TEXT", "INTEGER"].contains(&kind))
                {
                    found.insert((table.trim(), column));
                }
            }
        }
    }
    found.remove(&("turns", "session"));
    assert!(found.len() > 20, "{found:?}");
    for (table, column) in found {
        assert!(
            STAYS.contains(&(table, column))
                || GOES.iter().any(|goes| (goes.0, goes.1) == (table, column)),
            "rewind.rs does not say what happens to {table}.{column}"
        );
    }
}

#[test]
fn all_that_belongs_to_the_turns_comes_back_or_goes_with_them_and_nothing_else() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, chat) = (&f.chats, f.chat);
    let other = chats.create(f.root.path(), Provider::Claude)?;
    let (kept, returned, dropped, steered) =
        (f.picture()?, f.picture()?, f.picture()?, f.picture()?);
    let (made, earlier) = (f.picture()?, f.picture()?);
    let (shot, inner, drawn) = (f.picture()?, f.picture()?, f.picture()?);
    let one = f.turn(chat, "one", &[kept])?;
    let two = f.turn(chat, "two", &[returned])?;
    let elsewhere = f.turn(other, "elsewhere", &[])?;
    let three = f.turn(chat, "three", &[dropped, kept])?;
    let steps = serde_json::json!([{"action":"Steered","target":"also","steer":{"images":[steered],"after":0}},
        {"action":"Generated image","target":"","image":made},
        {"action":"Called","target":"shot","returned":[shot]},
        {"action":"Started agent","target":"","agent":{"name":"a","prompt":{"text":""},
            "state":"completed","answer":{"text":""},"steps":[
                {"action":"Called","target":"shot","returned":[inner]},
                {"action":"Generated image","target":"","image":drawn}]}}]);
    let before = serde_json::json!([{"action":"Generated image","target":"","image":earlier}]);
    for (steps, turn) in [(before, one.0), (steps, three.0)] {
        f.sql(
            "UPDATE turns SET steps=? WHERE number=?",
            params![steps.to_string(), turn],
        );
    }
    for (turn, session) in [one, two, elsewhere, three] {
        let session = session.to_string();
        let item = Uuid::new_v4().to_string();
        let of = if turn == elsewhere.0 { other } else { chat }.to_string();
        f.sql("INSERT INTO chat_asks(item,chat,session,created,label,state) VALUES(?,?,?,1,'Plan','done')", params![item, of, session]);
        f.sql(
            "INSERT INTO chat_plans(id,plan) VALUES(?,'# Plan')",
            [&item],
        );
        f.sql("INSERT INTO chat_plans(id) VALUES(?)", [&session]);
        for table in ["chat_questions", "chat_tool_approvals"] {
            let sql = format!("INSERT INTO {table}(item,session) VALUES(?,?)");
            f.sql(&sql, params![item, session]);
        }
        f.sql(
            "INSERT INTO chat_async_questions(chat,session,number,origin,binding,nonce,questions,state)
             VALUES(?,?,?,zeroblob(32),zeroblob(32),?,'[]',?)",
            params![of,session,turn,item,if turn==three.0 {"skipped"} else {"retired"}],
        );
        f.sql("INSERT INTO stopped_turns VALUES(?)", [&session]);
        f.sql("INSERT INTO chat_dock_cleared VALUES(?,'call')", [&session]);
        f.sql("INSERT INTO chat_send_now VALUES(?,1)", [&session]);
        f.sql("INSERT INTO chat_stops VALUES(?,1)", [&session]);
        f.sql(
            "INSERT INTO chat_usage_limits(session) VALUES(?)",
            [&session],
        );
        f.sql("INSERT INTO chat_signed_out VALUES(?)", [&session]);
        f.sql(
            "INSERT INTO chat_context_clears VALUES(?,?,'v',?)",
            params![item, of, turn],
        );
        f.sql(
            "INSERT INTO chat_file_snapshots(session) VALUES(?)",
            [&session],
        );
        f.sql(
            "INSERT INTO chat_tool_outputs VALUES(?,'a',3,0,'all','')",
            [&session],
        );
    }
    chats.db.execute_batch("CREATE TABLE chat_context_usage(chat TEXT PRIMARY KEY,used INTEGER,window INTEGER,model TEXT,picked TEXT)").unwrap();
    f.sql(
        "INSERT INTO chat_context_usage VALUES(?,9,99,'m','p')",
        [chat.to_string()],
    );
    // It is a fork, and that came along up to the third turn.
    f.sql(
        "INSERT INTO chat_forks VALUES(?,?,?)",
        params![chat.to_string(), other.to_string(), three.0],
    );
    f.sql("INSERT INTO chat_plans(id) VALUES(?)", [chat.to_string()]);
    f.sql(
        "INSERT INTO chat_prompt_cache VALUES(?,1,?)",
        params![chat.to_string(), three.0],
    );
    f.sql(
        "UPDATE chats SET thread=? WHERE id=?",
        params![THREAD, chat.to_string()],
    );

    let shown = chats.review_rewind(chat, two.0)?;
    assert_eq!(
        (shown.images.as_slice(), shown.later, shown.pictures),
        (&[returned][..], 2, 2)
    );
    // The context was cleared just before, so there is nothing to fork.
    assert!(shown.starts_over());
    let before = f.dump();
    chats.rewind(&shown)?;
    let undo = chats.rewind_undo(chat)?.unwrap();
    assert_eq!(
        (undo.prompt.as_str(), &undo.images[..]),
        ("two", &[returned][..])
    );
    assert_eq!(chats.undo_rewind(&undo, None)?, None);
    let after = f.dump();
    let gone: Vec<_> = before.iter().filter(|row| !after.contains(row)).collect();
    let new: Vec<_> = after.iter().filter(|row| !before.contains(row)).collect();
    assert!(gone.is_empty() && new.is_empty(), "{gone:#?} {new:#?}");
    assert_eq!(chats.rewind_undo(chat)?, None);

    let shown = chats.review_rewind(chat, two.0)?;
    f.back_for_good(chat, shown.turn)?;
    let left = chats.history(chat, None, 9)?;
    assert_eq!((left.len(), left[0].number), (1, one.0));
    assert_eq!(chats.history(other, None, 9)?.len(), 1);
    for (table, column, _) in GOES {
        if !["chat_plans", "turns"].contains(table)
            && f.count(&format!("SELECT count(*) FROM {table}")) > 0
        {
            assert_eq!(
                f.count(&format!("SELECT count(*) FROM {table}")),
                2,
                "{table}"
            );
            for (_, session) in [two, three] {
                let row = format!("SELECT count(*) FROM {table} WHERE {column}='{session}'");
                assert_eq!(f.count(&row), 0, "{table}");
            }
        }
    }
    // Two of each turn that stays, and the chat's own mode.
    assert_eq!(f.count("SELECT count(*) FROM chat_plans"), 5);
    assert_eq!(f.count("SELECT count(*) FROM chat_context_clears"), 2);
    assert_eq!(
        f.count(
            "SELECT count(*) FROM chat_prompt_cache WHERE requested IS NULL AND compacted IS NULL"
        ),
        1
    );
    let left: BTreeSet<_> = chats.attachments(chat)?.into_iter().map(|a| a.id).collect();
    assert_eq!(left, [kept, earlier].into());
    assert_eq!(
        f.count("SELECT count(DISTINCT id) FROM chat_attachment_chunks"),
        2
    );
    // The last number is not given out again, and nothing shows who held it.
    let next = f.turn(chat, "next", &[])?;
    assert!(next.0 > three.0);
    assert!(chats.finished_since(0)?.is_empty());
    assert_eq!(chats.list()?.len(), 2);
    Ok(())
}

#[test]
fn an_earlier_ruca_that_starts_a_session_ends_the_fork() -> io::Result<()> {
    let f = Fixture::new()?;
    f.turn(f.chat, "one", &[])?;
    let two = f.turn(f.chat, "two", &[])?;
    f.chats.rewind(&f.chats.review_rewind(f.chat, two.0)?)?;
    assert_eq!(f.chats.claude_resume(f.chat, None)?.len(), 5);
    // As it does with the first answer of a chat without one.
    f.sql(
        "UPDATE chats SET thread=? WHERE id=?",
        params![Uuid::new_v4().to_string(), f.chat.to_string()],
    );
    assert!(f.chats.claude_resume(f.chat, None)?.is_empty());
    Ok(())
}

#[test]
fn a_chat_that_is_not_the_user_s_own_is_refused() -> io::Result<()> {
    let f = Fixture::new()?;
    let unknown = f.chats.create(f.root.path(), Provider::Claude)?;
    f.sql(
        "UPDATE chats SET provider='unsupported' WHERE id=?",
        [unknown.to_string()],
    );
    let bot = f.chats.register_bot(
        f.root.path(),
        Provider::Claude,
        Role {
            name: "Planner".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let home = f.chats.open_bot_thread(bot, "home")?;
    let imported = f.chats.create(f.root.path(), Provider::Claude)?;
    f.sql(
        "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'claude','x')",
        [imported.to_string()],
    );
    for chat in [unknown, home, imported] {
        let turn = f.turn(chat, "one", &[])?;
        let refused = f.chats.review_rewind(chat, turn.0).unwrap_err().to_string();
        assert!(refused.contains("can't go back"), "{refused}");
    }
    // A turn of an earlier Ruca, which did not keep where Claude was.
    let old = f.turn(f.chat, "one", &[])?;
    let two = f.turn(f.chat, "two", &[])?;
    f.sql(
        "DELETE FROM chat_turn_ends WHERE session=?",
        [old.1.to_string()],
    );
    let refused = f
        .chats
        .review_rewind(f.chat, two.0)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("no record"), "{refused}");
    f.chats.review_rewind(f.chat, old.0)?;
    Ok(())
}
