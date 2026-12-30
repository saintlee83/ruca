use super::*;

const SESSION: &str = "7feaabc0-8b5d-46bd-9709-038b5b409d63";

fn copilot(home: &Path, lines: &str) -> io::Result<()> {
    let folder = home.join("session-state").join(SESSION);
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("events.jsonl"), lines)
}

/// The message a session of either program had last before that time.
fn last(agent: Provider, home: &Path, session: &str, since: Option<u64>, sent: u64) -> Before {
    match before(agent, home, session, since, sent).unwrap() {
        Before::At(point) => {
            assert_eq!((&*point.thread, &*point.home), (session, home));
            check_session(agent, &point).unwrap();
            Before::At(Point {
                home: PathBuf::new(),
                ..point
            })
        }
        other => other,
    }
}

fn at(session: &str, message: &str) -> Before {
    Before::At(Point {
        thread: session.into(),
        message: message.into(),
        home: PathBuf::new(),
    })
}

#[test]
fn a_place_in_a_copilot_session_is_found_by_its_time() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    // As 1.0.129 writes them, with something of a later version, and a line that was cut off.
    let lines = [
        r#"{"type":"session.start","data":{},"id":"a","timestamp":"1970-01-01T00:00:01.000Z","parentId":null}"#,
        r#"{"type":"user.message","data":{"content":"one"},"id":"b","timestamp":"1970-01-01T00:00:02.000Z","parentId":"a"}"#,
        r#"{"type":"assistant.message","data":{},"id":"c","timestamp":"1970-01-01T00:00:03.000Z","parentId":"b"}"#,
        r#"{"type":"new.kind","data":7}"#,
        r#"{"type":"session.resume","data":{},"id":"d","timestamp":"1970-01-01T00:00:05.000Z","parentId":"c"}"#,
        r#"{"type":"user.message","data":{"content":"two"},"id":"e","timestamp":"1970-01-01T00:00:06.000Z","parentId":"d"}"#,
        r#"{"type":"user.mess"#,
    ];
    copilot(home, &lines.join("\n"))?;
    let last = |since, sent| last(Provider::Copilot, home, SESSION, since, sent);
    assert_eq!(last(None, 1_500), Before::Start);
    assert_eq!(last(Some(1_500), 4_000), at(SESSION, "c"));
    assert_eq!(last(None, 5_500), at(SESSION, "d"));
    assert_eq!(last(None, 9_000), at(SESSION, "e"));
    // The message sent then is no longer there.
    assert_eq!(last(Some(3_500), 5_500), Before::Unknown);
    copilot(home, "")?;
    assert_eq!(last(None, 4_000), Before::Unknown);

    let gone = Point {
        thread: SESSION.into(),
        message: "c".into(),
        home: home.into(),
    };
    let refused = check_session(Provider::Copilot, &gone).unwrap_err();
    assert!(refused.to_string().contains("own record"), "{refused}");
    // No name of a file elsewhere.
    assert!(before(Provider::Copilot, home, "../x", None, 1).is_err());
    Ok(())
}

#[test]
fn a_place_in_opencode_s_database_is_found_and_nothing_written_there() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("opencode.db");
    let db = rusqlite::Connection::open(&home).unwrap();
    db.execute_batch(
        "CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,data TEXT);
         INSERT INTO message VALUES('msg_3','ses_1',3000,'{}'),('msg_1','ses_1',1000,'{}'),
            ('msg_2','ses_1',1000,'{}'),('msg_4','ses_2',2000,'{}');",
    )
    .unwrap();
    drop(db);
    let last = |sent| last(Provider::OpenCode, &home, "ses_1", None, sent);
    assert_eq!(last(1_000), Before::Start);
    assert_eq!(last(2_500), at("ses_1", "msg_2"));
    assert_eq!(last(3_500), at("ses_1", "msg_3"));
    let files = std::fs::read_dir(root.path())?.count();
    assert_eq!(files, 1);
    Ok(())
}

#[test]
fn opencode_two_uses_sequence_order_and_ignores_the_unmigrated_copy() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("opencode.db");
    let db = rusqlite::Connection::open(&home).unwrap();
    db.execute_batch(
        "CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER);
         INSERT INTO message VALUES('msg_old','ses_1',1000);
         CREATE TABLE session_v2(id TEXT PRIMARY KEY);
         INSERT INTO session_v2 VALUES('ses_1');
         CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,seq INTEGER,type TEXT);
         INSERT INTO session_message VALUES
             ('msg_a','ses_1',1000,3,'assistant'),
             ('msg_z','ses_1',1000,2,'user'),
             ('msg_system','ses_1',500,1,'system'),
             ('msg_other','ses_2',1300,1,'user');"
    ).unwrap();
    drop(db);
    assert_eq!(
        last(Provider::OpenCode, &home, "ses_1", None, 900),
        Before::Start
    );
    assert_eq!(
        last(Provider::OpenCode, &home, "ses_1", None, 1500),
        at("ses_1", "msg_a")
    );
    assert_eq!(std::fs::read_dir(root.path())?.count(), 1);
    Ok(())
}

#[test]
fn each_program_s_own_variables_say_where_its_sessions_are() {
    let cwd = Path::new("work");
    let of = |agent, set: &[(&str, &str)]| {
        let mut cmd = Command::new("agent");
        cmd.env("OPENCODE_DB", "").envs(set.iter().copied());
        home(agent, &cmd, cwd)
    };
    let data = ("XDG_DATA_HOME", "data");
    let own = cwd.join("data").join("opencode");
    let found = of(Provider::OpenCode, &[data]);
    assert_eq!(found, Some(own.join("opencode.db")));
    let found = of(Provider::OpenCode, &[data, ("OPENCODE_DB", "beta.db")]);
    assert_eq!(found, Some(own.join("beta.db")));
    let found = of(Provider::Copilot, &[("COPILOT_HOME", "own")]);
    assert_eq!(found, Some(cwd.join("own")));
    assert_eq!(of(Provider::Gemini, &[]), None);
}

#[test]
fn a_clock_that_was_set_back_leaves_no_place_by_the_time() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
    // When each message was sent and its turn over, and whether the second one has a place.
    for (turns, fits) in [
        ([(1, Some(2)), (2, Some(3)), (3, Some(4))], true),
        ([(1, Some(2)), (2, None), (3, None)], true),
        ([(5, Some(6)), (2, Some(3)), (3, Some(4))], false),
        ([(5, Some(1)), (2, Some(3)), (3, Some(4))], false),
        // The answer before it seems to be younger than the message.
        ([(1, Some(5)), (3, Some(4)), (4, Some(6))], false),
        ([(1, Some(2)), (5, Some(3)), (6, Some(7))], false),
        ([(1, Some(2)), (5, Some(6)), (3, Some(4))], false),
        ([(1, Some(2)), (5, Some(6)), (7, Some(4))], false),
    ] {
        let chat = chats.create(root.path(), Provider::Copilot)?.to_string();
        let mut numbers = vec![];
        for (sent, over) in turns {
            chats
                .db
                .execute(
                    "INSERT INTO turns(chat,session,prompt,state,created,finished)
                     VALUES(?,?,'','completed',?,?)",
                    params![chat, Uuid::new_v4().to_string(), sent, over],
                )
                .map_err(db_err)?;
            numbers.push(chats.db.last_insert_rowid() as u64);
        }
        let sent = turns[1].0;
        let found = chats.check_clock(Provider::Copilot, &chat, numbers[1], sent);
        assert_eq!(found.is_ok(), fits, "{turns:?}");
    }
    Ok(())
}

#[test]
fn a_fork_that_waits_keeps_its_model_as_the_session_does() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Copilot)?;
    let named = Some(Some("deep".to_owned()));
    chats.options(chat, named.clone(), None)?;
    chats.options(chat, Some(None), None)?;
    chats.options(chat, named, None)?;
    chats
        .db
        .execute(
            "INSERT INTO chat_rewinds VALUES(?,?,'a message')",
            params![chat.to_string(), SESSION],
        )
        .map_err(db_err)?;
    let refused = chats.options(chat, Some(None), None).err().unwrap();
    assert!(refused.to_string().contains("send /clear first"));
    Ok(())
}
