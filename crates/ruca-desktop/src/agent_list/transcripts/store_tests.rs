//! OpenCode's database and Codex's packed files.
use super::{super::*, Cache, PASS, Root, opencode};
use rusqlite::Connection;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use std::{collections::BTreeMap, fs, time::UNIX_EPOCH};

const ID: &str = "11111111-1111-4111-8111-111111111111";
const WORK: &str = if cfg!(windows) { "C:\\work" } else { "/work" };
/// 42 records packed by zstd 1.5 at level 3, as Codex does.
const PACKED: &str = "KLUv/QBYRQsAptAzIlCJ1AGgH/gtX3sKkFGFxDpspBu0wAv8J1Imke0Pw6oqI5gqAC0ALwAOCZu8mFUbLR4S1No2L+\
    8kqbz44O4C8Nbhuhs0x/yYw+9eniJWtY2gypMtWlSPXdgJQEODIYfj5XUoiNS8uEFJEQEvPxHHixMMIiqDiMiglx/I\
    k+WHSQGIw6FpVDN/xElZhUpJkJRTqI20xwCDHTLsIxEoEgTl2YbDCry8eBmstY0W1DYII6mpqampqampqanP5/P5fD\
    6fzycej8fj8Xj88a5QJBKIXqhh3MsqqWRnDXCTpElxEkggMBiCE4RAIXgEIUAIRgiOFvgB2cd7/uOP47jPPc5zH/dc\
    xz3ucZ57uOc67nGPz+Oa5eEKy9+apbsVy9say7MVi681y6sVljyttTxa4eWtZ3nL2/z2bL9929unzUaznENMQUdP37\
    cKGxAwvQEwt1E3BFr2/+pFjmYCrRFfcK8sArlSiCmq";

const FIRST: &str = "
    CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, parent_id TEXT,
        slug TEXT NOT NULL, directory TEXT NOT NULL, title TEXT NOT NULL, version TEXT NOT NULL,
        time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, time_archived INTEGER);
    CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
        time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL, session_id TEXT NOT NULL,
        time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);";
const SECOND: &str = "
    CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL,
        title TEXT, model TEXT, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL,
        time_archived INTEGER);
    CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
        type TEXT NOT NULL, seq INTEGER NOT NULL, time_created INTEGER NOT NULL,
        time_updated INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE session_part (message_id TEXT NOT NULL, session_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL, type TEXT NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY (message_id, ordinal));
    CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL, time_created INTEGER NOT NULL,
        time_updated INTEGER NOT NULL);";

/// OpenCode's database in the folder, as OpenCode opens it.
pub(super) fn store(folder: &Path) -> (PathBuf, Connection) {
    fs::create_dir_all(folder).unwrap();
    let path = folder.join("opencode.db");
    let store = Connection::open(&path).unwrap();
    store.pragma_update(None, "journal_mode", "WAL").unwrap();
    store.execute_batch(FIRST).unwrap();
    (path, store)
}

pub(super) fn session(store: &Connection, id: &str, title: &str, updated: i64) {
    store
        .execute(
            "INSERT INTO session VALUES (?1, 'p', NULL, 's', ?4, ?2, '1', 1000, ?3, NULL)",
            (id, title, updated, WORK),
        )
        .unwrap();
}

pub(super) fn message(store: &Connection, session: &str, at: i64, role: &str, parts: &[Value]) {
    let id = format!("msg_{session}_{at}");
    let data = json!({"role": role}).to_string();
    store
        .execute(
            "INSERT INTO message VALUES (?1, ?2, ?3, ?3, ?4)",
            (&id, session, at, data),
        )
        .unwrap();
    for (n, part) in parts.iter().enumerate() {
        store
            .execute(
                "INSERT INTO part VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                (format!("{id}_{n}"), &id, session, at, part.to_string()),
            )
            .unwrap();
    }
}

fn scan(roots: &[Root]) -> Vec<Row> {
    let (rows, more) = Cache::default().scan(roots, PASS);
    assert!(!more);
    rows
}

fn titles(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|row| row.title.as_str()).collect()
}

fn contents(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let entries = fs::read_dir(folder).unwrap().flatten();
    entries
        .map(|entry| (entry.path(), fs::read(entry.path()).unwrap()))
        .collect()
}

#[test]
fn opencode_s_first_tables_give_the_sessions_it_lists_itself() {
    let temp = tempfile::tempdir().unwrap();
    let files = temp.path().join("storage/session");
    let (path, store) = store(temp.path());
    let text = |text: &str| json!({"type": "text", "text": text});
    session(&store, "ses_1", "Tidy up", 3000);
    message(
        &store,
        "ses_1",
        1,
        "user",
        &[
            text("Tidy the parser"),
            json!({"type": "text", "text": "a file's content", "synthetic": true}),
        ],
    );
    message(
        &store,
        "ses_1",
        2,
        "assistant",
        &[
            json!({"type": "tool", "state": {"output": "x"}}),
            text("Tidied"),
            text("and tested"),
        ],
    );
    message(&store, "ses_1", 3, "assistant", &[]);
    store
        .execute(
            "INSERT INTO part VALUES ('bad', 'msg_ses_1_3', 'ses_1', 3, 3, '{no')",
            [],
        )
        .unwrap();
    session(&store, "ses_2", " ", 2000);
    message(&store, "ses_2", 1, "user", &[text("The first prompt")]);
    for at in 2..60 {
        message(&store, "ses_2", at, "user", &[text("later")]);
    }
    // Not on OpenCode's list, or not to be passed to a command.
    for id in ["ses_child", "ses_old", "--yolo", "/etc"] {
        session(&store, id, id, 9000);
    }
    store
        .execute_batch(
            "UPDATE session SET parent_id = 'ses_1' WHERE id = 'ses_child';
            UPDATE session SET time_archived = 1 WHERE id = 'ses_old';",
        )
        .unwrap();
    // Files of the time before the database, two of them of sessions it took in.
    fs::create_dir_all(files.join("p")).unwrap();
    for id in ["ses_1", "ses_old", "ses_file"] {
        let file = json!({"id": id, "title": format!("File {id}"), "time": {"updated": 1}});
        fs::write(files.join(format!("p/{id}.json")), file.to_string()).unwrap();
    }

    let rows = scan(&[("opencode", files.clone()), ("opencode", path.clone())]);
    assert_eq!(
        titles(&rows),
        ["Tidy up", "The first prompt", "File ses_file"]
    );
    let row = &rows[0];
    assert_eq!((row.session.as_str(), row.messages), ("ses_1", 3));
    assert_eq!((row.created_ms, row.updated_ms), (1000, 3000));
    assert_eq!((&row.cwd, &row.log), (&PathBuf::from(WORK), &Some(path)));
    let said = |who: &str, text: &str| (who.to_owned(), text.to_owned());
    assert_eq!(
        row.preview,
        [
            said("user", "Tidy the parser"),
            said("assistant", "Tidied and tested")
        ]
    );
    assert_eq!((rows[1].messages, rows[1].preview.len()), (59, 5));
    assert_ne!(rows[0].chat, rows[1].chat);
}

#[test]
fn a_chat_gets_the_newest_messages_of_one_opencode_session_with_their_tools() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (path, store) = store(temp.path());
    let text = |text: &str| json!({"type": "text", "text": text});
    // Some models give each call the same ID.
    let tool = json!({"type": "tool", "tool": "bash", "callID": "c"});
    for id in ["ses_1", "ses_2"] {
        session(&store, id, id, 1000);
    }
    let long = "x".repeat(40_000);
    message(&store, "ses_1", 1, "user", &[text("one")]);
    message(&store, "ses_1", 2, "user", &[text("two")]);
    let step = json!({"type": "step-start"});
    message(
        &store,
        "ses_1",
        3,
        "assistant",
        &[step, text(&long), tool.clone(), tool],
    );
    message(&store, "ses_2", 4, "assistant", &[text("elsewhere")]);
    message(&store, "ses_1", 5, "user", &[text("three")]);
    let (shown, cut) = opencode::messages(&path, "ses_1".into(), 2)?;
    assert!(!cut);
    let parts: Vec<_> = shown.iter().map(|message| &message["content"]).collect();
    let said = |at: usize, n: usize| &parts[at][n]["text"];
    assert_eq!([said(0, 0), said(2, 0)], ["two", "three"]);
    assert_eq!(parts[1].as_array().unwrap().len(), 3);
    assert_eq!(*said(1, 0), long);
    let calls = [1, 2].map(|n| &parts[1][n]);
    assert_eq!(calls.map(|call| &call["tool"]), ["bash"; 2]);
    // The part's own ID stands beside it in the database.
    let ids = calls.map(|call| &call["id"]);
    assert_eq!(ids, ["msg_ses_1_3_2", "msg_ses_1_3_3"]);
    assert_eq!(opencode::messages(&path, "ses_2".into(), 2)?.0.len(), 1);
    // One answer can have more steps than are read.
    let long = "x".repeat(1_000_000);
    for at in 6..30 {
        message(&store, "ses_1", at, "assistant", &[text(&long)]);
    }
    let (shown, cut) = opencode::messages(&path, "ses_1".into(), 2)?;
    assert!(cut && shown.len() == 17, "{}", shown.len());
    let gone = opencode::messages(&path, "ses_3".into(), 2).unwrap_err();
    assert_eq!(gone.kind(), io::ErrorKind::NotFound);
    Ok(())
}

#[test]
fn opencode_2_s_tables_replace_what_it_took_over() {
    let temp = tempfile::tempdir().unwrap();
    let (path, store) = store(temp.path());
    store.execute_batch(SECOND).unwrap();
    session(&store, "ses_both", "Before", 2000);
    session(&store, "ses_gone", "Deleted since", 2000);
    session(&store, "ses_late", "From OpenCode 1 since", 7000);
    let roots = [("opencode", path)];
    // Before the copy is done the old table still counts.
    assert_eq!(scan(&roots).len(), 3);
    store
        .execute_batch(
            r#"INSERT INTO kv VALUES ('migration.v1-v2', '{"phase":"completed"}', 5000, 5000);
            INSERT INTO session_v2 VALUES
                ('ses_both', NULL, '/work', 'After', '{"id":"glm","providerID":"z"}', 1000, 6000, NULL),
                ('ses_new', NULL, '/work', NULL, NULL, 1000, 5500, NULL),
                ('ses_sub', 'ses_new', '/work', 'Child', NULL, 1000, 9000, NULL);
            INSERT INTO session_message VALUES
                ('m1', 'ses_new', 'user', 1, 1, 1, '{"text":"Ask for it"}'),
                ('m2', 'ses_new', 'system', 2, 1, 1, '{"text":"a note"}'),
                ('m3', 'ses_new', 'assistant', 3, 1, 1,
                    '{"content":["odd",{"type":"tool"},{"type":"text","text":"Inline"}]}'),
                ('m4', 'ses_new', 'assistant', 4, 1, 1, '{"content":[]}');
            INSERT INTO session_part VALUES
                ('m4', 'ses_new', 0, 'reasoning', '{"text":"hm"}'),
                ('m4', 'ses_new', 1, 'text', '{"type":"text","text":"In its table"}');"#,
        )
        .unwrap();
    let rows = scan(&roots);
    assert_eq!(
        titles(&rows),
        ["From OpenCode 1 since", "After", "Ask for it"]
    );
    assert_eq!(rows[1].model.as_deref(), Some("glm"));
    let said: Vec<_> = rows[2].preview.iter().map(|(_, text)| text).collect();
    assert_eq!(said, ["Ask for it", "Inline", "In its table"]);
    assert_eq!(rows[2].messages, 3);
    let (chat, cut) = opencode::messages(&roots[0].1, "ses_new".into(), 5).unwrap();
    assert!(!cut);
    assert_eq!(chat[0]["role"], "user");
    assert_eq!(chat[1]["role"], "assistant");
    assert_eq!(chat[2]["content"][0]["text"], "In its table");
    // The v1 copy does not reappear when its v2 counterpart is empty.
    assert!(
        opencode::messages(&roots[0].1, "ses_both".into(), 5)
            .unwrap()
            .0
            .is_empty()
    );
    // OpenCode 2.3 had no table for the parts.
    store.execute_batch("DROP TABLE session_part").unwrap();
    assert_eq!(scan(&roots)[2].preview.len(), 2);
}

#[test]
fn reading_the_database_changes_nothing_beside_it() {
    let temp = tempfile::tempdir().unwrap();
    let (path, store) = store(&temp.path().join("run"));
    session(&store, "ses_1", "In the log", 2000);
    // Read beside a writer in the middle of a change.
    store.execute_batch("BEGIN IMMEDIATE").unwrap();
    session(&store, "ses_2", "Not yet", 3000);
    assert_eq!(titles(&scan(&[("opencode", path.clone())])), ["In the log"]);
    store.execute_batch("COMMIT").unwrap();

    // The files a crash leaves, with and without the shared index, then those of a clean end.
    let copy = |name: &str, files: &[&str]| {
        let folder = temp.path().join(name);
        fs::create_dir(&folder).unwrap();
        for file in files {
            let file = format!("opencode.db{file}");
            fs::copy(path.with_file_name(&file), folder.join(&file)).unwrap();
        }
        folder
    };
    let crashed = copy("crashed", &["", "-wal"]);
    // Nobody holds it, so nothing in it counts.
    fs::write(crashed.join("opencode.db-shm"), [7; 32768]).unwrap();
    let torn = copy("torn", &["", "-wal"]);
    drop(store);
    let ended = copy("ended", &[""]);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    for (folder, count) in [(crashed, 2), (torn, 0), (ended, 2)] {
        let before = contents(&folder);
        let rows = scan(&[("opencode", folder.join("opencode.db"))]);
        assert_eq!(rows.len(), count, "{folder:?}");
        assert!(contents(&folder) == before, "{folder:?}");
    }
}

#[test]
fn a_database_that_cannot_be_read_costs_only_what_is_new() {
    let temp = tempfile::tempdir().unwrap();
    let (path, writer) = store(temp.path());
    session(&writer, "ses_1", "Held", 2000);
    drop(writer);
    let codex = temp.path().join("codex");
    fs::create_dir(&codex).unwrap();
    fs::write(codex.join("rollout-1.jsonl.zst"), packed()).unwrap();
    let roots = [("opencode", path.clone()), ("codex", codex)];
    let mut cache = Cache::default();
    assert_eq!(cache.scan(&roots, PASS).0.len(), 2);

    // Changed under a read that took it for a file at rest.
    let (_, sessions) = opencode::sessions(&path, 9).unwrap();
    let listed = sessions[0].stored.as_ref().unwrap();
    assert!(listed.said(false).is_ok());
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch("UPDATE session SET title = 'New'")
        .unwrap();
    assert!(listed.said(false).is_err());
    // Windows removes no open file.
    drop((writer, sessions));

    fs::write(
        &path,
        "not a database, but long enough to look at".repeat(100),
    )
    .unwrap();
    assert_eq!(
        titles(&cache.scan(&roots, PASS).0),
        ["Packed by Codex", "Held"]
    );
    assert_eq!(titles(&scan(&roots)), ["Packed by Codex"]);
    fs::remove_file(&path).unwrap();
    assert_eq!(titles(&cache.scan(&roots, PASS).0), ["Packed by Codex"]);
}

#[test]
fn sessions_of_the_database_beyond_the_limit_are_told_of() {
    let temp = tempfile::tempdir().unwrap();
    let (path, writer) = store(temp.path());
    for (n, title) in ["Oldest", "Older", "New"].iter().enumerate() {
        session(&writer, &format!("ses_{n}"), title, 2000 + n as i64);
    }
    drop(writer);
    let roots = [("opencode", path)];
    let mut cache = Cache {
        limit: 2,
        ..Default::default()
    };
    assert_eq!(titles(&cache.scan(&roots, PASS).0), ["New", "Older"]);
    assert_eq!(cache.left.older, ["opencode"]);
    for limit in [3, usize::MAX] {
        cache.limit = limit;
        assert_eq!(cache.scan(&roots, PASS).0.len(), 3);
        assert!(cache.left.older.is_empty());
    }
}

fn packed() -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(PACKED)
        .unwrap()
}

#[test]
fn codex_s_packed_files_are_listed_once_and_unpacked_within_a_limit() {
    let temp = tempfile::tempdir().unwrap();
    let day = temp.path().join("2026/02/05");
    fs::create_dir_all(&day).unwrap();
    let roots = [("codex", temp.path().to_owned())];
    let file = day.join(format!("rollout-1-{ID}.jsonl.zst"));
    fs::write(&file, packed()).unwrap();
    fs::write(day.join("other.jsonl.zst"), packed()).unwrap();
    // Broken ones cost only themselves.
    fs::write(day.join("rollout-2.jsonl.zst"), &packed()[..200]).unwrap();
    fs::write(day.join("rollout-3.jsonl.zst"), "not packed").unwrap();
    let rows = scan(&roots);
    assert_eq!(titles(&rows), ["Packed by Codex"]);
    let row = &rows[0];
    assert_eq!(
        (row.session.as_str(), row.messages, row.partial),
        (ID, 41, false)
    );
    assert_eq!(row.preview[4].1, "Answer 39 of the packed session");
    assert_eq!(row.log.as_ref(), Some(&file.canonicalize().unwrap()));

    // Codex unpacks it to go on, and goes by the plain file when both are there.
    let line = |value: Value| value.to_string() + "\n";
    let said = |text: &str| {
        line(json!({"type":"event_msg","payload":{"type":"user_message","message":text}}))
    };
    let mut text = line(
        json!({"type":"session_meta","timestamp":"2026-02-05T20:10:01.000Z",
        "payload":{"id":ID,"cwd":"/work","source":"cli"}}),
    );
    text += &said("Unpacked");
    let plain = file.with_extension("");
    fs::write(&plain, &text).unwrap();
    assert_eq!(titles(&scan(&roots)), ["Unpacked"]);
    fs::remove_file(&plain).unwrap();

    // A long one gives its two ends, as a plain file does.
    text += &said(&"middle ".repeat(40)).repeat(4000);
    text += &said("The end");
    let pack = |text: &str| compress_to_vec(text.as_bytes(), CompressionLevel::Fastest);
    fs::write(&file, pack(&text)).unwrap();
    let rows = scan(&roots);
    assert!(rows[0].partial && rows[0].messages < 2000);
    assert_eq!(rows[0].preview[4].1, "The end");

    // One past the limit gives only its start, dated by the file.
    text += &"\0".repeat(64 * 1024 * 1024);
    let small = pack(&text);
    assert!(small.len() < 256 * 1024, "{}", small.len());
    fs::write(&file, small).unwrap();
    let rows = scan(&roots);
    assert_eq!(titles(&rows), ["Unpacked"]);
    let at = fs::metadata(&file).unwrap().modified().unwrap();
    let at = at.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    assert_eq!((rows[0].updated_ms, rows[0].preview.len()), (at, 0));
    assert!(rows[0].partial);
}

/// A session's preview in the tables of both releases, with its title from the first prompt.
fn previews(messages: &[(&str, Value)]) -> [(String, Vec<String>); 2] {
    let temp = tempfile::tempdir().unwrap();
    let (path, store) = store(temp.path());
    store.execute_batch(SECOND).unwrap();
    session(&store, "ses_1", "", 2000);
    store
        .execute(
            "INSERT INTO session_v2 VALUES ('ses_2', NULL, ?1, NULL, NULL, 1000, 1000, NULL)",
            [WORK],
        )
        .unwrap();
    for (at, (role, data)) in messages.iter().enumerate() {
        let at = at as i64 + 1;
        // OpenCode 1 has every text in a part.
        let parts = data["content"].as_array().cloned().unwrap_or_else(|| {
            let mut part = data.clone();
            part["type"] = "text".into();
            vec![part]
        });
        message(&store, "ses_1", at, role, &parts);
        store
            .execute(
                "INSERT INTO session_message VALUES (?1, 'ses_2', ?2, ?3, 1, 1, ?4)",
                (format!("m{at}"), role, at, data.to_string()),
            )
            .unwrap();
    }
    let rows = scan(&[("opencode", path)]);
    assert_eq!(rows.len(), 2);
    [0, 1].map(|n| {
        let said = rows[n].preview.iter().map(|(_, text)| text.clone());
        (rows[n].title.clone(), said.collect())
    })
}

#[test]
fn both_roles_are_read_in_either_layout() {
    let block = |text: &str| json!({"content": [{"type": "text", "text": text}]});
    let messages = [
        ("user", block("asked in a block")),
        ("assistant", json!({"text": "answered plainly"})),
        ("user", json!({"text": "asked plainly"})),
        ("assistant", block("answered in a block")),
    ];
    let said = [
        "asked in a block",
        "answered plainly",
        "asked plainly",
        "answered in a block",
    ];
    for (title, preview) in previews(&messages) {
        assert_eq!(title, "asked in a block");
        assert_eq!(preview, said);
    }
}

#[test]
fn hidden_text_is_left_out_and_takes_no_place() {
    let hidden = ["synthetic", "ignored", "hidden", "summary", "thought"];
    let block = |flag: &str| json!({"type": "text", "text": flag, flag: true});
    let blocks: Vec<Value> = hidden.iter().map(|flag| block(flag)).collect();
    let mut shown = blocks.clone();
    shown.push(json!({"type": "text", "text": "Shown"}));
    let mut messages = vec![("user", json!({"content": blocks}))];
    messages.push(("user", json!({"content": shown})));
    for flag in hidden {
        messages.push(("assistant", json!({"text": flag, flag: true})));
        messages.push(("assistant", json!({"content": [block(flag)]})));
    }
    for (title, preview) in previews(&messages) {
        assert_eq!((title.as_str(), preview), ("Shown", vec!["Shown".into()]));
    }
}

#[test]
fn hidden_messages_and_hidden_parts_of_their_own_table_are_left_out() {
    let temp = tempfile::tempdir().unwrap();
    let (path, store) = store(temp.path());
    store.execute_batch(SECOND).unwrap();
    session(&store, "ses_1", "First", 2000);
    message(
        &store,
        "ses_1",
        1,
        "assistant",
        &[json!({"type": "text", "text": "summary"})],
    );
    store
        .execute_batch(
            r#"UPDATE message SET data = '{"role":"assistant","summary":true}';
            INSERT INTO session_v2 VALUES ('ses_2', NULL, '/', 'Second', NULL, 1000, 1000, NULL);
            INSERT INTO session_message VALUES
                ('m1', 'ses_2', 'assistant', 1, 1, 1, '{"content":[]}'),
                ('m2', 'ses_2', 'assistant', 2, 1, 1, '{"content":[],"hidden":true}');
            INSERT INTO session_part VALUES
                ('m1', 'ses_2', 0, 'text', '{"type":"text","text":"note","synthetic":true}'),
                ('m1', 'ses_2', 1, 'text', '{"type":"text","text":"Part"}'),
                ('m2', 'ses_2', 0, 'text', '{"type":"text","text":"hidden"}');"#,
        )
        .unwrap();
    let rows = scan(&[("opencode", path)]);
    assert!(rows[0].preview.is_empty());
    assert_eq!(rows[1].preview, [("assistant".into(), "Part".into())]);
}
