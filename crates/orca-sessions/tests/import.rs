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
        let mut c = Command::new(env!("CARGO_BIN_EXE_orca-session"));
        c.current_dir(self.0.path())
            .env("ORCA_RUST_HOME", self.path("profile"))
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
            params![id, epoch, key, n, n, hidden, role, payload.to_string()],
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
    assert_eq!(history[0]["prompt"], "question");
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
        (NATIVE, "as1", json!({"type":"text","text":"intro"})),
        (NATIVE, "as2", json!({"type":"reasoning","text":"private"})),
        (NATIVE, "as2", json!({"type":"text","text":"answer"})),
        (NATIVE, "as2", json!({"type":"text","text":"last line"})),
    ] {
        db.execute(
            "INSERT INTO part(session_id,message_id,data) VALUES(?,?,?)",
            params![sid, msg, data.to_string()],
        )
        .unwrap();
    }
    let chat = f.run(&OPENCODE);
    let turns = f.history(&chat);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["prompt"], "ask");
    assert_eq!(turns[0]["answer"], "intro\n\nanswer\nlast line");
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
