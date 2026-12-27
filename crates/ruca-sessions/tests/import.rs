use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const ID: &str = "019f0000-1111-7222-8333-444444444444";
const START: &str = "2026-05-01T10:00:00.000Z";

struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        c.current_dir(self.0.path())
            .env("RUCA_HOME", self.path("profile"))
            .arg("chat");
        c
    }
    fn output(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }
    fn run(&self, args: &[&str]) -> String {
        let o = self.output(args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().into()
    }
    fn history(&self, id: &str) -> Vec<Value> {
        serde_json::from_str(&self.run(&["history", id])).unwrap()
    }
}

fn jsonl(path: &Path, rows: &[Value]) {
    fs::write(
        path,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
}

#[test]
fn claude_archive_is_read_only_and_reimports_atomically_even_when_source_grows() {
    let fixture = Fixture::new();
    let file = fixture.path("fixture.jsonl");
    // Same envelope as upstream native-chat-transcript-fixture.ts, including optional assistant role.
    let mut rows = vec![
        json!({"sessionId":ID,"uuid":"u1","timestamp":START,"type":"user","message":{"role":"user","content":[{"type":"text","text":"first"}]}}),
        json!({"sessionId":ID,"uuid":"a1","timestamp":START,"type":"assistant","message":{"model":"claude","content":[{"type":"thinking","thinking":"private metadata"},{"type":"text","text":"saved reply"}]}}),
        json!({"type":"user","sessionId":ID,"timestamp":START,"message":{"role":"user","content":[{"type":"tool_result","content":"tool-only"}]}}),
    ];
    jsonl(&file, &rows);
    let args = ["import", "fixture.jsonl", "--provider", "claude"];
    let mut first = fixture.cmd();
    first.args(args).stdout(std::process::Stdio::piped());
    let child = first.spawn().unwrap();
    let chat = fixture.run(&args);
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), chat);
    let initial = fixture.history(&chat);
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0]["answer"], "saved reply");
    assert_eq!(initial[0]["state"], "imported");
    let reject = fixture.output(&["send", &chat, "--prompt", "test", "--wait"]);
    assert!(!reject.status.success());
    assert!(String::from_utf8_lossy(&reject.stderr).contains("read-only"));
    rows.push(json!({"sessionId":ID,"uuid":"u2","timestamp":START,"type":"user","message":{"content":"second"}}));
    rows.push(json!({"sessionId":ID,"uuid":"a2","timestamp":START,"type":"assistant","message":{"content":"next reply"}}));
    jsonl(&file, &rows);
    let bytes = fs::read(&file).unwrap();
    assert_eq!(chat, fixture.run(&args));
    assert_eq!(fs::read(&file).unwrap(), bytes);
    let turns = fixture.history(&chat);
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0], initial[0]);
    assert_eq!(turns[1]["prompt"], "second");
    // A malformed final record and a rewritten earlier answer each preserve the original archive.
    let mut broken = bytes;
    broken.extend_from_slice(b"{");
    fs::write(&file, broken).unwrap();
    assert!(!fixture.output(&args).status.success());
    assert_eq!(turns, fixture.history(&chat));
    rows[1]["message"]["content"] = json!("changed");
    jsonl(&file, &rows);
    assert!(!fixture.output(&args).status.success());
    assert_eq!(turns, fixture.history(&chat));
    // Force a destination failure after one row was inserted. Neither a ledger entry nor a partial new chat may survive.
    let db = Connection::open(fixture.path("profile/sessions/chats.sqlite3")).unwrap();
    db.execute_batch("CREATE TRIGGER fail_import BEFORE INSERT ON turns WHEN NEW.prompt='second' BEGIN SELECT RAISE(ABORT,'injected failure'); END;").unwrap();
    let new_id = "a784d6b3-840e-461e-aeff-9283ad4df502";
    for r in &mut rows {
        r["sessionId"] = json!(new_id);
    }
    jsonl(&file, &rows);
    assert!(!fixture.output(&args).status.success());
    let chats: Vec<Value> = serde_json::from_str(&fixture.run(&["list"])).unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0]["imported"]["provider_session_id"], ID);
    assert_eq!(
        db.query_row("SELECT count(*) FROM chat_imports", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn codex_rollout_and_both_gemini_stores_project_only_visible_text() {
    let f = Fixture::new();
    let meta = json!({"timestamp":START,"type":"session_meta","payload":{"id":ID,"history_mode":"paginated","cwd":"/repo/app"}});
    let evt = |item: Value| json!({"timestamp":START,"type":"event_msg","payload":{"type":"item_completed","thread_id":ID,"item":item}});
    jsonl(
        &f.path("rollout.jsonl"),
        &[
            meta,
            evt(json!({"type":"UserMessage","content":[{"type":"text","text":"ask"}]})),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":"duplicate response row"}}),
            evt(
                json!({"type":"AgentMessage","content":[{"type":"Text","text":"answer"}],"phase":"final_answer"}),
            ),
        ],
    );
    let id = f.run(&["import", "rollout.jsonl", "--provider", "codex"]);
    assert_eq!(f.history(&id)[0]["answer"], "answer");
    let user = json!({"id":"u","type":"user","timestamp":START,"content":[{"text":"question"}]});
    let assistant = json!({"id":"a","type":"gemini","timestamp":START,"content":"old","thoughts":[{"subject":"private"}]});
    jsonl(
        &f.path("gemini.jsonl"),
        &[
            json!({"sessionId":ID,"projectHash":"test","startTime":START,"kind":"main"}),
            user.clone(),
            json!({"$set":{"lastUpdated":START}}),
            assistant.clone(),
            json!({"$patch":{"updates":[{"id":"a","content":[{"text":"answer"}]}]}}),
            json!({"id":"removed","type":"user","timestamp":START,"content":"rewound"}),
            json!({"$rewindTo":"removed"}),
        ],
    );
    let gemini = f.run(&["import", "gemini.jsonl", "--provider", "gemini"]);
    let history = f.history(&gemini);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["prompt"], "question");
    assert_eq!(history[0]["answer"], "answer");
    let document = json!({"sessionId":ID,"startTime":START,"messages":[user,{"content":"answer","type":"gemini","timestamp":START}]});
    fs::write(f.path("older.json"), document.to_string()).unwrap();
    assert_eq!(
        gemini,
        f.run(&["import", "older.json", "--provider", "gemini"])
    );
    assert!(
        f.output(&["import", "older.json", "--provider", "codex"])
            .status
            .code()
            .is_some_and(|s| s != 0)
    );
}

#[test]
fn a_codex_import_has_the_plans_also_where_an_earlier_one_left_them_out() {
    let f = Fixture::new();
    let meta = json!({"timestamp":START,"type":"session_meta","payload":{"id":ID,"history_mode":"paginated"}});
    let event = |item: Value| json!({"timestamp":START,"type":"event_msg","payload":{"type":"item_completed","item":item}});
    let said = |kind: &str, text: &str| {
        event(json!({"type":kind,"content":[{"type":"Text","text":text}]}))
    };
    // As Codex writes it: the plan first, then the message it was taken out of.
    let plan = |text: &str| event(json!({"type":"Plan","id":"turn-plan","text":text}));
    let mut rows = vec![
        meta,
        said("UserMessage", "one"),
        plan("# First"),
        said("AgentMessage", "Shall I?"),
        said("UserMessage", "two"),
        plan("# Only a plan"),
        said("UserMessage", "three"),
        said("AgentMessage", "Done"),
    ];
    jsonl(&f.path("rollout.jsonl"), &rows);
    let import = ["import", "rollout.jsonl", "--provider", "codex"];
    let id = f.run(&import);
    let db = Connection::open(f.path("profile/sessions/chats.sqlite3")).unwrap();
    let answers = || -> Vec<String> {
        let mut turns = db
            .prepare("SELECT answer FROM turns ORDER BY number")
            .unwrap();
        let rows = turns.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let whole = ["# First\n\nShall I?", "# Only a plan", "Done"];
    assert_eq!(answers(), whole);
    // As an earlier Ruca stored it. The session went on since.
    for (prompt, answer) in [("one", "Shall I?"), ("two", "")] {
        let changed = "UPDATE turns SET answer=?2 WHERE prompt=?1";
        assert_eq!(db.execute(changed, [prompt, answer]).unwrap(), 1);
    }
    rows.push(said("AgentMessage", "More"));
    jsonl(&f.path("rollout.jsonl"), &rows);
    assert_eq!(f.run(&import), id);
    assert_eq!(answers(), [whole[0], whole[1], "Done\n\nMore"]);
    // Anything else that differs is still another history.
    db.execute("UPDATE turns SET answer='other' WHERE prompt='one'", [])
        .unwrap();
    assert!(!f.output(&import).status.success());
}

#[test]
fn native_orca_journal_import_reads_current_visible_epoch_and_joins_recorded_text_tails() {
    let f = Fixture::new();
    let path = f.path("snapshot #1.sqlite");
    let db = Connection::open(&path).unwrap();
    // Columns used by Orca's domain schema, text-tail schema and agentSessionRecordFixture.
    db.execute_batch("CREATE TABLE agent_session_records(session_id TEXT PRIMARY KEY,record_json TEXT NOT NULL);
    CREATE TABLE journal_chat_state(session_id TEXT PRIMARY KEY,workspace_id TEXT,epoch TEXT);
    CREATE TABLE journal_items(session_id TEXT,epoch TEXT,item_id TEXT,ordinal INTEGER,sequence INTEGER,sequence_index INTEGER,hidden INTEGER,root INTEGER,subagent_row INTEGER,kind TEXT,message_role TEXT,payload_json TEXT);
    CREATE TABLE journal_text_tail(session_id TEXT,epoch TEXT,item_id TEXT,seq INTEGER,text TEXT);").unwrap();
    let id = "session-alpha-1";
    let record = json!({"sessionId":id,"provider":"claude","providerHandleChain":[{"handle":{"provider":"claude","sessionId":ID,"leafUuid":null}}],"createdAt":1000,"accountHome":{"variable":"CLAUDE_CONFIG_DIR","path":"/private-config"},"conversationName":"Archived chat"});
    db.execute(
        "INSERT INTO agent_session_records VALUES(?,?)",
        params![id, record.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO journal_chat_state VALUES(?,'workspace','current')",
        [id],
    )
    .unwrap();
    for (n, epoch, hidden, role, text) in [
        (1, "prior", 0, "user", "old"),
        (2, "current", 1, "assistant", "removed"),
        (3, "current", 0, "user", "question"),
        (4, "current", 0, "assistant", "ans"),
    ] {
        let key = format!("message-{n}");
        let payload = json!({"itemId":key,"revision":4,"sequence":n,"observedAt":1001,"turnScope":{"kind":"thread"},"body":{"kind":"message","role":role,"blocks":[{"type":"text","text":text}]}});
        db.execute(
            "INSERT INTO journal_items VALUES(?,?,?,?,?,0,?,1,0,'message',?,?)",
            params![
                id,
                epoch,
                key,
                n,
                n,
                hidden,
                role,
                payload.to_string().replace("question", "question \\ud83d")
            ],
        )
        .unwrap();
    }
    db.execute("INSERT INTO journal_text_tail VALUES(?,'current','message-4',4,'stale'),(?,'current','message-4',5,'wer')",[id,id]).unwrap();
    drop(db);
    let bytes = fs::read(&path).unwrap();
    let args = ["import", "snapshot #1.sqlite", "--journal-session", id];
    let chat = f.run(&args);
    assert_eq!(chat, f.run(&args));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(!f.path("snapshot #1.sqlite-shm").exists());
    assert!(!f.path("snapshot #1.sqlite-wal").exists());
    let history = f.history(&chat);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["prompt"], "question \u{fffd}");
    assert_eq!(history[0]["answer"], "answer");
    let list: Vec<Value> = serde_json::from_str(&f.run(&["list"])).unwrap();
    assert_eq!(list[0]["title"], "Archived chat");
    assert_eq!(list[0]["imported"]["session_id"], id);
    assert_eq!(list[0]["imported"]["provider_session_id"], ID);
    fs::write(f.path("snapshot #1.sqlite-wal"), b"uncheckpointed").unwrap();
    assert!(!f.output(&args).status.success());
}

const NATIVE: &str = "ses_Fixture01";
const OTHER: &str = "ses_Other02";
const OPENCODE: [&str; 6] = [
    "import",
    "provider.db",
    "--provider",
    "opencode",
    "--source-session",
    NATIVE,
];

fn v2_source(f: &Fixture) -> Connection {
    let db = Connection::open(f.path("provider.db")).unwrap();
    db.execute_batch("CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,time_created INTEGER,parent_id TEXT,fork_session_id TEXT,fork_boundary TEXT,revert TEXT,time_busy INTEGER,time_idle INTEGER);
        CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,seq INTEGER,type TEXT,time_created INTEGER,data TEXT);
        CREATE INDEX transcript_order ON session_message(session_id,seq);").unwrap();
    for sid in [NATIVE, OTHER] {
        db.execute("INSERT INTO session_v2(id,title,time_created,time_busy,time_idle) VALUES(?,'Fixture',1,12,20)",[sid]).unwrap();
    }
    db
}

fn message(db: &Connection, seq: i64, role: &str, data: Value) {
    db.execute(
        "INSERT INTO session_message VALUES(?,?,?,?,?,?)",
        params![
            format!("msg_{seq}"),
            NATIVE,
            seq,
            role,
            seq,
            data.to_string()
        ],
    )
    .unwrap();
}

fn failed(f: &Fixture, args: &[&str], contains: &str) {
    let o = f.output(args);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains(contains), "{err}");
}

#[test]
fn opencode2_archive_is_scoped_read_only_and_atomic_on_reimport() {
    let f = Fixture::new();
    let db = v2_source(&f);
    // The source contains an unreadable record from a different session, with an overlapping seq.
    db.execute(
        "INSERT INTO session_message VALUES('other',?,1,'user',1,'bad json')",
        [OTHER],
    )
    .unwrap();
    message(
        &db,
        1,
        "system",
        json!({"text":"private service instruction"}),
    );
    message(
        &db,
        4,
        "user",
        json!({"text":"first","files":[{"data":"attachment credential"}]}),
    );
    message(
        &db,
        5,
        "assistant",
        json!({"parentID":"msg_4","content":[{"type":"reasoning","text":"private"},{"type":"text","text":"a"},{"type":"tool","text":"private"},{"type":"text","synthetic":true,"text":"private"},{"type":"text","thought":true,"text":"private"},{"type":"text","text":"b"}]}),
    );
    message(&db, 10, "idle", json!({"outcome":"succeeded"}));
    message(
        &db,
        14,
        "user",
        json!({"content":[{"type":"file","text":"attachment credential"}]}),
    );
    message(
        &db,
        15,
        "assistant",
        json!({"text":"hidden attachment response"}),
    );
    message(&db, 19, "idle", json!({"outcome":"succeeded"}));
    drop(db);
    let path = f.path("provider.db");
    let before = fs::read(&path).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let chat = f.run(&OPENCODE);
    assert_eq!(f.run(&OPENCODE), chat);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(!f.path(&format!("provider.db{suffix}")).exists());
    }
    let initial = f.history(&chat);
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0]["prompt"], "first");
    assert_eq!(initial[0]["answer"], "a\nb");
    assert_eq!(initial[0]["state"], "imported");
    failed(
        &f,
        &["send", &chat, "--prompt", "new", "--wait"],
        "read-only",
    );
    let db = Connection::open(&path).unwrap();
    message(
        &db,
        22,
        "user",
        json!({"content":[{"type":"text","text":"next"}]}),
    );
    failed(&f, &OPENCODE, "incomplete");
    assert_eq!(f.history(&chat), initial);
    message(&db, 23, "assistant", json!({"text":"continued"}));
    message(&db, 29, "idle", json!({"outcome":"succeeded"}));
    assert_eq!(f.run(&OPENCODE), chat);
    let extended = f.history(&chat);
    assert_eq!(extended.len(), 2);
    assert_eq!(extended[1]["prompt"], "next");
    assert_eq!(extended[1]["answer"], "continued");
    db.execute(
        "UPDATE session_message SET data=? WHERE seq=23",
        [json!({"text":"continued and rewritten"}).to_string()],
    )
    .unwrap();
    failed(&f, &OPENCODE, "diverges");
    assert_eq!(f.history(&chat), extended);
    db.execute(
        "UPDATE session_message SET data=? WHERE seq=23",
        [json!({"text":"continued"}).to_string()],
    )
    .unwrap();
    db.execute(
        "UPDATE session_message SET data=? WHERE seq=4",
        [json!({"text":"rewritten"}).to_string()],
    )
    .unwrap();
    failed(&f, &OPENCODE, "diverges");
    assert_eq!(f.history(&chat), extended);
}

#[test]
fn opencode2_rejects_incomplete_or_unverifiable_snapshots() {
    let f = Fixture::new();
    let db = v2_source(&f);
    message(&db, 1, "user", json!({"text":"question"}));
    message(&db, 3, "assistant", json!({"text":"answer"}));
    message(&db, 9, "idle", json!({"outcome":"failed"}));
    failed(&f, &OPENCODE, "unsuccessful");
    db.execute(
        "UPDATE session_message SET data=? WHERE seq=9",
        [json!({"outcome":"succeeded"}).to_string()],
    )
    .unwrap();
    for field in ["parent_id", "fork_session_id", "fork_boundary", "revert"] {
        db.execute(
            &format!("UPDATE session_v2 SET {field}='value' WHERE id=?"),
            [NATIVE],
        )
        .unwrap();
        failed(&f, &OPENCODE, "lineage");
        db.execute(
            &format!("UPDATE session_v2 SET {field}=NULL WHERE id=?"),
            [NATIVE],
        )
        .unwrap();
    }
    db.execute("UPDATE session_v2 SET time_busy=21 WHERE id=?", [NATIVE])
        .unwrap();
    failed(&f, &OPENCODE, "incomplete");
    db.execute("UPDATE session_v2 SET time_busy=12 WHERE id=?", [NATIVE])
        .unwrap();
    db.execute("UPDATE session_message SET seq=1 WHERE seq=3", [])
        .unwrap();
    failed(&f, &OPENCODE, "ordering");
    db.execute(
        "UPDATE session_message SET seq=3,data=? WHERE id='msg_3'",
        [json!({"parentID":"another_user","text":"answer"}).to_string()],
    )
    .unwrap();
    failed(&f, &OPENCODE, "parent");
    db.execute(
        "UPDATE session_message SET data=? WHERE id='msg_3'",
        [json!({"sessionID":OTHER,"text":"answer"}).to_string()],
    )
    .unwrap();
    failed(&f, &OPENCODE, "identity");
    failed(
        &f,
        &["import", "provider.db", "--provider", "opencode"],
        "--source-session",
    );
    let mut args = OPENCODE;
    args[5] = "ses_Absent";
    failed(&f, &args, "not found");
    args[5] = "not_a_native_id";
    failed(&f, &args, "invalid OpenCode");
    args = OPENCODE;
    args[3] = "claude";
    failed(&f, &args, "only with --provider opencode");
    db.execute_batch(
        "CREATE TABLE session(id TEXT PRIMARY KEY); INSERT INTO session VALUES('ses_Fixture01')",
    )
    .unwrap();
    failed(&f, &OPENCODE, "both OpenCode");
    db.execute_batch(
        "DROP TABLE session; PRAGMA journal_mode=WAL; UPDATE session_message SET data='{}'",
    )
    .unwrap();
    let wal = f.path("provider.db-wal");
    let bytes = fs::read(&wal).unwrap();
    assert!(!bytes.is_empty());
    failed(&f, &OPENCODE, "checkpointed");
    assert_eq!(fs::read(wal).unwrap(), bytes);
    let list: Vec<Value> = serde_json::from_str(&f.run(&["list"])).unwrap();
    assert!(list.is_empty());
}

#[test]
fn classic_opencode_import_joins_only_visible_local_parts_and_completed_turns() {
    let f = Fixture::new();
    let db = Connection::open(f.path("provider.db")).unwrap();
    db.execute_batch("CREATE TABLE session(id TEXT PRIMARY KEY,parent_id TEXT,revert TEXT,title TEXT,time_created INTEGER);
        CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,data TEXT);
        CREATE TABLE part(id INTEGER PRIMARY KEY,session_id TEXT,message_id TEXT,data TEXT);").unwrap();
    for sid in [NATIVE, OTHER] {
        db.execute(
            "INSERT INTO session VALUES(?,NULL,NULL,'fixture',123)",
            [sid],
        )
        .unwrap();
    }
    for (id, data) in [
        ("usr1", json!({"role":"user"})),
        (
            "as1",
            json!({"role":"assistant","parentID":"usr1","time":{"completed":2},"finish":"tool-calls"}),
        ),
        (
            "as2",
            json!({"role":"assistant","parentID":"usr1","time":{"completed":4},"finish":"stop"}),
        ),
    ] {
        db.execute(
            "INSERT INTO message VALUES(?,?,1,?)",
            params![id, NATIVE, data.to_string()],
        )
        .unwrap();
    }
    for (sid, msg, data) in [
        (OTHER, "usr1", json!({"type":"text","text":"other session"})),
        (NATIVE, "usr1", json!({"type":"text","text":"ask"})),
        (
            NATIVE,
            "usr1",
            json!({"type":"file","url":"private","text":"private"}),
        ),
        (
            NATIVE,
            "usr1",
            json!({"type":"text","synthetic":true,"text":"system reminder"}),
        ),
        (
            NATIVE,
            "as1",
            json!({"type":"tool","text":"secret tool output"}),
        ),
        (NATIVE, "as1", json!({"type":"text","text":"intro HALF"})),
        (NATIVE, "as2", json!({"type":"reasoning","text":"private"})),
        (NATIVE, "as2", json!({"type":"text","text":"answer"})),
        (NATIVE, "as2", json!({"type":"text","text":"last line"})),
    ] {
        db.execute(
            "INSERT INTO part(session_id,message_id,data) VALUES(?,?,?)",
            // JavaScript also writes half of an emoji that was cut in two.
            params![sid, msg, data.to_string().replace("HALF", "\\ud83d")],
        )
        .unwrap();
    }
    let chat = f.run(&OPENCODE);
    let turns = f.history(&chat);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["prompt"], "ask");
    assert_eq!(turns[0]["answer"], "intro \u{fffd}\n\nanswer\nlast line");
    assert_eq!(f.run(&OPENCODE), chat);
    db.execute(
        "INSERT INTO part(session_id,message_id,data) VALUES(?,'orphan','{}')",
        [NATIVE],
    )
    .unwrap();
    failed(&f, &OPENCODE, "missing its message");
    db.execute("DELETE FROM part WHERE message_id='orphan'", [])
        .unwrap();
    db.execute(
        "UPDATE message SET data=? WHERE id='as2'",
        [json!({"role":"assistant","finish":"stop"}).to_string()],
    )
    .unwrap();
    failed(&f, &OPENCODE, "incomplete");
    db.execute("DELETE FROM part WHERE message_id='as2'", [])
        .unwrap();
    db.execute("DELETE FROM message WHERE id='as2'", [])
        .unwrap();
    failed(&f, &OPENCODE, "incomplete");
    assert_eq!(f.history(&chat), turns);
}

#[test]
fn opencode_bounds_include_filtered_rows_and_payloads() {
    let f = Fixture::new();
    let db = v2_source(&f);
    db.execute("INSERT INTO session_message VALUES('large',?,0,'system',0,CAST(zeroblob(4194305) AS TEXT))",[NATIVE]).unwrap();
    failed(&f, &OPENCODE, "too large");
    db.execute_batch(
        "DELETE FROM session_message;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001)
        INSERT INTO session_message SELECT 'msg_'||i,'ses_Fixture01',i,'system',0,'{}' FROM n;",
    )
    .unwrap();
    failed(&f, &OPENCODE, "100000 rows");
}

fn opencode_event(db: &Connection, sid: &str, id: &str, seq: i64, role: &str, payload: Value) {
    db.execute(
        "INSERT INTO session_message VALUES(?,?,?,?,?,?)",
        params![id, sid, seq, role, seq, payload.to_string()],
    )
    .unwrap();
}

fn fork_source(f: &Fixture) -> Connection {
    let db = v2_source(f);
    opencode_event(
        &db,
        OTHER,
        "msg_first",
        4,
        "user",
        json!({"text":"original"}),
    );
    opencode_event(
        &db,
        OTHER,
        "msg_answer",
        7,
        "assistant",
        json!({"content":[
        {"type":"tool","text":"raw tool result"},{"type":"reasoning","text":"internal"},
        {"type":"text","text":"visible answer"}]}),
    );
    opencode_event(
        &db,
        OTHER,
        "msg_done",
        10,
        "idle",
        json!({"outcome":"succeeded"}),
    );
    // Both branches may use the same sequence number after the boundary.
    opencode_event(
        &db,
        OTHER,
        "msg_followup",
        14,
        "user",
        json!({"text":"parent only"}),
    );
    db.execute(
        "UPDATE session_v2 SET fork_session_id=?,fork_boundary=? WHERE id=?",
        params![
            OTHER,
            json!({"type":"before","messageID":"msg_followup"}).to_string(),
            NATIVE
        ],
    )
    .unwrap();
    db.execute("INSERT INTO session_message SELECT 'msg_fork_'||seq,?,seq,type,time_created,data FROM session_message WHERE session_id=? AND seq<14",params![NATIVE,OTHER]).unwrap();
    opencode_event(
        &db,
        NATIVE,
        "msg_local",
        14,
        "user",
        json!({"text":"own turn"}),
    );
    opencode_event(
        &db,
        NATIVE,
        "msg_agent",
        15,
        "assistant",
        json!({"text":"own answer"}),
    );
    opencode_event(
        &db,
        NATIVE,
        "msg_idle",
        22,
        "idle",
        json!({"outcome":"succeeded"}),
    );
    db
}

#[test]
fn opencode_fork_validates_materialized_records_and_reimports_atomically() {
    let f = Fixture::new();
    let db = fork_source(&f);
    let before = fs::read(f.path("provider.db")).unwrap();
    let chat = f.run(&OPENCODE);
    assert_eq!(chat, f.run(&OPENCODE));
    assert_eq!(fs::read(f.path("provider.db")).unwrap(), before);
    let turns = f.history(&chat);
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["prompt"], "original");
    assert_eq!(turns[0]["answer"], "visible answer");
    assert_eq!(turns[1]["prompt"], "own turn");
    let list: Vec<Value> = serde_json::from_str(&f.run(&["list"])).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0]["imported"]["lineage"],
        json!([{"kind":"fork","parent_session_id":OTHER,"boundary":{"type":"before","messageID":"msg_followup"}}])
    );
    // A later ancestor message can contain unfinished or unreadable data without changing the fork.
    db.execute(
        "UPDATE session_message SET data='bad json' WHERE id='msg_followup'",
        [],
    )
    .unwrap();
    assert_eq!(f.run(&OPENCODE), chat);
    drop(db);
    let path = f.path("provider.db");
    let baseline = fs::read(&path).unwrap();
    for (change, problem) in [
        (
            "UPDATE session_message SET data='{}' WHERE id='msg_fork_7'",
            "differs",
        ),
        (
            "DELETE FROM session_message WHERE id='msg_fork_10'",
            "lineage",
        ),
        (
            "UPDATE session_message SET id='msg_another_7' WHERE id='msg_fork_7'",
            "lineage",
        ),
        (
            "UPDATE session_message SET time_created=99 WHERE id='msg_fork_7'",
            "lineage",
        ),
        (
            "UPDATE session_message SET id='msg_fork_14' WHERE id='msg_local'",
            "boundary",
        ),
        (
            "UPDATE session_v2 SET fork_boundary='{\"type\":\"through\",\"messageID\":\"msg_idle\"}' WHERE fork_session_id IS NOT NULL",
            "lineage",
        ),
        (
            "UPDATE session_v2 SET parent_id='ses_Fixture01' WHERE id='ses_Other02'",
            "cyclic",
        ),
        (
            r#"UPDATE session_v2 SET fork_boundary='{"type":"through","messageID":"msg_first"}' WHERE fork_session_id IS NOT NULL;
             DELETE FROM session_message WHERE id IN ('msg_fork_7','msg_fork_10')"#,
            "incomplete turn",
        ),
        (
            "UPDATE session_v2 SET revert='{}' WHERE id='ses_Other02'",
            "reverted",
        ),
    ] {
        fs::write(&path, &baseline).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(change).unwrap();
        drop(db);
        failed(&f, &OPENCODE, problem);
        assert_eq!(f.history(&chat), turns);
    }
}

#[test]
fn nested_fork_and_delegated_child_keep_distinct_scoped_lineage() {
    let f = Fixture::new();
    let db = fork_source(&f);
    let nested = "ses_Descendant";
    let child = "ses_Child";
    for sid in [nested, child] {
        db.execute(
            "INSERT INTO session_v2(id,title,time_created) VALUES(?,'selected',1)",
            [sid],
        )
        .unwrap();
    }
    db.execute(
        "UPDATE session_v2 SET fork_session_id=?,fork_boundary=? WHERE id=?",
        params![
            NATIVE,
            r#"{"type":"through","messageID":"msg_fork_10"}"#,
            nested
        ],
    )
    .unwrap();
    db.execute("INSERT INTO session_message SELECT 'msg_again_'||seq,?,seq,type,time_created,data FROM session_message WHERE session_id=? AND seq<=10",params![nested,NATIVE]).unwrap();
    db.execute(
        "UPDATE session_v2 SET parent_id=? WHERE id=?",
        params![nested, child],
    )
    .unwrap();
    for (sid, prompt) in [(nested, "nested only"), (child, "child only")] {
        opencode_event(
            &db,
            sid,
            &format!("msg_u{sid}"),
            20,
            "user",
            json!({"text":prompt}),
        );
        opencode_event(
            &db,
            sid,
            &format!("msg_a{sid}"),
            21,
            "assistant",
            json!({"text":"reply"}),
        );
        opencode_event(
            &db,
            sid,
            &format!("msg_i{sid}"),
            30,
            "idle",
            json!({"outcome":"succeeded"}),
        );
    }
    let mut args = OPENCODE;
    args[5] = child;
    let child_chat = f.run(&args);
    assert_eq!(child_chat, f.run(&args));
    let turns = f.history(&child_chat);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["prompt"], "child only");
    args[5] = nested;
    let nested_chat = f.run(&args);
    assert_ne!(nested_chat, child_chat);
    let turns = f.history(&nested_chat);
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["answer"], "visible answer");
    assert_eq!(turns[1]["prompt"], "nested only");
    let records: Vec<Value> = serde_json::from_str(&f.run(&["list"])).unwrap();
    let origins = records.iter().find(|r| r["id"] == child_chat).unwrap()["imported"]["lineage"]
        .as_array()
        .unwrap();
    assert_eq!(origins.len(), 3);
    assert_eq!(
        origins[0],
        json!({"kind":"child","parent_session_id":nested})
    );
    assert_eq!(origins[1]["boundary"]["type"], "through");
    assert_eq!(origins[2]["boundary"]["type"], "before");
    db.execute(
        "UPDATE session_v2 SET parent_id=? WHERE id=?",
        params![OTHER, child],
    )
    .unwrap();
    args[5] = child;
    failed(&f, &args, "lineage changed");
    assert_eq!(f.history(&child_chat).len(), 1);
}

#[test]
fn empty_fork_prefix_preserves_parent_and_depth_is_bounded() {
    let f = Fixture::new();
    let db = fork_source(&f);
    db.execute(
        "DELETE FROM session_message WHERE session_id=? AND seq<14",
        [NATIVE],
    )
    .unwrap();
    db.execute(
        "UPDATE session_v2 SET fork_boundary=? WHERE id=?",
        params![r#"{"type":"before","messageID":"msg_first"}"#, NATIVE],
    )
    .unwrap();
    db.execute(
        "UPDATE session_message SET data='bad json' WHERE session_id=?",
        [OTHER],
    )
    .unwrap();
    let chat = f.run(&OPENCODE);
    assert_eq!(f.history(&chat).len(), 1);
    assert_eq!(f.history(&chat)[0]["prompt"], "own turn");
    let records: Vec<Value> = serde_json::from_str(&f.run(&["list"])).unwrap();
    assert_eq!(
        records[0]["imported"]["lineage"][0]["parent_session_id"],
        OTHER
    );
    for i in 0..32 {
        let ancestor = format!("ses_Level{i}");
        let child = if i == 0 {
            OTHER.to_owned()
        } else {
            format!("ses_Level{}", i - 1)
        };
        db.execute(
            "INSERT INTO session_v2(id,title,time_created) VALUES(?,'ancestor',1)",
            [&ancestor],
        )
        .unwrap();
        db.execute(
            "UPDATE session_v2 SET parent_id=? WHERE id=?",
            params![ancestor, child],
        )
        .unwrap();
    }
    failed(&f, &OPENCODE, "lineage");
    assert_eq!(f.history(&chat).len(), 1);
}

#[test]
fn owner_vault_indexes_stored_text_and_writes_an_isolated_static_handoff() {
    let f = Fixture::new();
    let value = |args: &[&str]| serde_json::from_str::<Value>(&f.run(args)).unwrap();
    let hits = |args: &[&str]| value(args)["hits"].as_array().unwrap().clone();
    let mut rows = vec![
        json!({"sessionId":ID,"timestamp":START,"type":"user","message":{"content":"first common phrase"}}),
        json!({"sessionId":ID,"timestamp":START,"type":"assistant","message":{"content":"한글 단어"}}),
    ];
    let args = ["import", "one.jsonl", "--provider", "claude"];
    jsonl(&f.path("one.jsonl"), &rows);
    let one = f.run(&args);
    assert_eq!(value(&["search-index"])["initialized"], false);
    assert_eq!(hits(&["search", "한글 단어"])[0]["chat"], one);
    rows[1]["message"]["content"] = json!("한글 단어 extended");
    rows.extend([
        json!({"sessionId":ID,"timestamp":START,"type":"user","message":{"content":"another common phrase"}}),
        json!({"sessionId":ID,"timestamp":START,"type":"assistant","message":{"content":format!("{} suffix","界".repeat(2200))}})
    ]);
    jsonl(&f.path("one.jsonl"), &rows);
    assert_eq!(f.run(&args), one);
    assert_eq!(value(&["search-index"])["dirty_turns"], 2);
    let second_id = "74cc8f16-c92d-4f96-924c-032bf0d75dc5";
    fs::create_dir(f.path("other")).unwrap();
    jsonl(
        &f.path("two.jsonl"),
        &[
            json!({"sessionId":second_id,"timestamp":START,"type":"user","message":{"content":"other common phrase opaque"}}),
            json!({"sessionId":second_id,"timestamp":START,"type":"assistant","message":{"content":"foreign chat text"}}),
        ],
    );
    let two = f.run(&[
        "import",
        "two.jsonl",
        "--provider",
        "claude",
        "--cwd",
        "other",
    ]);
    assert_eq!(value(&["search-index"])["dirty_turns"], 3);
    let all = value(&["search", "common phrase", "--limit", "1"]);
    assert_eq!(all["hits"][0]["chat"], two);
    let cursor = all["next_before"].to_string();
    let page = hits(&["search", "common phrase", "--before", &cursor]);
    assert_eq!(page.len(), 2);
    assert!(page.iter().all(|r| r["chat"] == one));
    assert!(hits(&["search", "common OR opaque"]).is_empty());
    assert!(!f.output(&["search", "***"]).status.success());
    assert_eq!(hits(&["search", "extended"]).len(), 1);
    assert!(hits(&["search", "common", "--provider", "gemini"]).is_empty());
    assert_eq!(
        hits(&["search", "common", "--cwd", "other"])[0]["chat"],
        two
    );
    assert_eq!(hits(&["search", "common", "--path", "."]).len(), 2);
    assert_eq!(value(&["search-index"])["dirty_turns"], 0);
    let another = Fixture::new();
    assert!(
        serde_json::from_str::<Value>(&another.run(&["search", "common"])).unwrap()["hits"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!another.output(&["handoff", &one]).status.success());
    let receipt = value(&["handoff", &one, "--limit", "1"]);
    let path = Path::new(receipt["snapshot"].as_str().unwrap());
    assert!(
        receipt["prompt"]
            .as_str()
            .unwrap()
            .contains(path.to_str().unwrap())
    );
    let saved = fs::read_to_string(path).unwrap();
    let snapshot: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(snapshot["chat"], one);
    assert_eq!(snapshot["omitted_older_turns"], 1);
    assert_eq!(snapshot["turns"][0]["state"], "imported");
    assert_eq!(
        snapshot["turns"][0]["messages"][0]["text"],
        "another common phrase"
    );
    assert_eq!(snapshot["turns"][0]["messages"][1]["truncated"], true);
    assert_eq!(
        snapshot["turns"][0]["messages"][1]["text"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        2048
    );
    assert!(!saved.contains(ID) && !saved.contains("foreign chat"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }
    let db = Connection::open(f.path("profile/sessions/chats.sqlite3")).unwrap();
    db.execute("INSERT INTO turns(chat,session,prompt,state,answer,error,created) VALUES(?,?,?,'failed',?,'private process diagnostic',1)",
        params![one,uuid::Uuid::new_v4().to_string(),"Unfinished work","partial provider answer"]).unwrap();
    let recent = value(&["handoff", &one]);
    assert_eq!(recent["omitted_unfinished_turns"], 1);
    let full = value(&["handoff", &one, "--full"]);
    let whole = fs::read_to_string(full["snapshot"].as_str().unwrap()).unwrap();
    let snapshot: Value = serde_json::from_str(&whole).unwrap();
    assert_eq!(snapshot["scope"], "full");
    assert_eq!(snapshot["turns"].as_array().unwrap().len(), 3);
    assert_eq!(snapshot["turns"][2]["state"], "failed");
    assert_eq!(
        snapshot["turns"][2]["messages"][1]["text"],
        "partial provider answer"
    );
    assert_eq!(snapshot["turns"][1]["messages"][1]["truncated"], false);
    assert!(
        snapshot["turns"][1]["messages"][1]["text"]
            .as_str()
            .unwrap()
            .ends_with(" suffix")
    );
    assert!(!whole.contains("private process diagnostic") && !whole.contains("foreign chat"));
    assert!(
        !f.output(&["handoff", &one, "--full", "--limit", "1"])
            .status
            .success()
    );
    assert_eq!(value(&["search-index", "--clear"])["initialized"], false);
    assert_eq!(f.history(&one).len(), 3);
    assert_eq!(hits(&["search", "common"]).len(), 3);
    assert_eq!(fs::read_to_string(path).unwrap(), saved);
}

#[test]
fn title_lookup_ranks_names_refreshes_on_reimport_and_keeps_user_fallbacks_short() {
    let f = Fixture::new();
    let file = f.path("titles.jsonl");
    let mut rows = vec![
        json!({"type":"user","timestamp":START,"sessionId":ID,"message":{"content":format!("<current_datetime>hidden</current_datetime>{}","🐟".repeat(52))}}),
    ];
    let args = ["import", "titles.jsonl", "--provider", "claude"];
    jsonl(&file, &rows);
    let chat = f.run(&args);
    let titles = || {
        serde_json::from_str::<Value>(&f.run(&["titles","--agent","claude",ID,ID])).unwrap()["titles"].clone()
    };
    assert_eq!(
        titles(),
        json!([{"agent":"claude","sessionId":ID,"title":format!("{}...","🐟".repeat(46)),"kind":"fallback"}])
    );
    rows.push(json!({"type":"ai-title","aiTitle":"generated"}));
    jsonl(&file, &rows);
    assert_eq!(f.run(&args), chat);
    assert_eq!(titles()[0]["title"], "generated");
    rows.extend([
        json!({"type":"custom-title","customTitle":"  사용자  제목 "}),
        json!({"type":"ai-title","aiTitle":"later suggestion"}),
    ]);
    jsonl(&file, &rows);
    f.run(&args);
    assert_eq!(
        titles(),
        json!([{"agent":"claude","sessionId":ID,"title":"사용자 제목","kind":"named"}])
    );
    jsonl(
        &file,
        &[
            json!({"timestamp":START,"type":"session_meta","payload":{"id":ID,"thread_name":"", "threadName":"Codex name"}}),
            json!({"timestamp":START,"type":"event_msg","payload":{"type":"user_message","message":"fallback"}}),
        ],
    );
    f.run(&["import", "titles.jsonl", "--provider", "codex"]);
    let out: Value = serde_json::from_str(&f.run(&["titles", "--agent", "codex", ID])).unwrap();
    assert_eq!(out["titles"][0]["title"], "Codex name");
}

#[test]
fn saved_search_consent_drops_only_derived_text_and_reports_reconciled_counts() {
    let f = Fixture::new();
    let status = |args: &[&str]| serde_json::from_str::<Value>(&f.run(args)).unwrap();
    assert_eq!(status(&["search-consent"])["enabled"], false);
    let file = f.path("one.jsonl");
    let mut rows = vec![
        json!({"sessionId":ID,"timestamp":START,"type":"user","message":{"content":"one query"}}),
    ];
    jsonl(&file, &rows);
    let import = ["import", "one.jsonl", "--provider", "claude"];
    let chat = f.run(&import);
    assert_eq!(status(&["search", "query"])["hits"][0]["chat"], chat);
    assert_eq!(status(&["search-consent"])["filesIndexed"], 0);
    let enabled = status(&["search-consent", "--enable"]);
    assert_eq!(enabled["enabled"], true);
    assert_eq!(enabled["phase"], "current");
    assert_eq!(enabled["filesIndexed"], 1);
    assert_eq!(enabled["messagesIndexed"], 1);
    assert_eq!(enabled["sessionsByAgent"]["claude"], 1);
    assert_eq!(status(&["search-consent", "--enable"]), enabled);
    rows.push(json!({"sessionId":ID,"timestamp":START,"type":"assistant","message":{"content":"use the index"}}));
    jsonl(&file, &rows);
    f.run(&import);
    assert_eq!(status(&["search-consent"])["filesDue"], 1);
    assert_eq!(status(&["search", "index"])["hits"][0]["chat"], chat);
    let fresh = status(&["search-consent"]);
    assert_eq!(fresh["messagesIndexed"], 2);
    assert!(fresh["generation"].as_u64() > enabled["generation"].as_u64());
    let off = status(&["search-consent", "--disable"]);
    assert_eq!(off["messagesIndexed"], 0);
    assert_eq!(off["lastReconcileAt"], Value::Null);
    assert_eq!(status(&["search-consent", "--disable"]), off);
    assert_eq!(status(&["search-index"])["initialized"], false);
    assert!(!f.output(&["search", "index"]).status.success());
    assert_eq!(f.history(&chat)[0]["answer"], "use the index");
    let next = status(&["search-consent", "--enable"]);
    assert_eq!(next["messagesIndexed"], 2);
    assert!(next["generation"].as_u64() > fresh["generation"].as_u64());
}
