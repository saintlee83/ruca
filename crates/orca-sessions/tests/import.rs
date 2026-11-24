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
