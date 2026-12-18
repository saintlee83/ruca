use serde_json::Value;
use std::{
    path::Path,
    process::{Command, Output, Stdio},
};
use uuid::Uuid;

fn command(home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
    c.current_dir(home)
        .env("RUCA_HOME", home.join("profile"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}
fn success(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_owned()
}
fn call(home: &Path, args: &[&str]) -> String {
    success(command(home, args).output().unwrap())
}
fn register(home: &Path, name: &str) -> String {
    call(
        home,
        &[
            "bot",
            "register",
            "--name",
            name,
            "--purpose",
            "Record work on this host.",
            "--provider",
            "claude",
        ],
    )
}
fn item(home: &Path, bot: &str, action: &[&str]) -> Command {
    let mut args = vec!["bot", "item", "--bot", bot];
    args.extend_from_slice(action);
    command(home, &args)
}
#[test]
fn owner_board_tracks_chat_scope_states_comments_retries_and_competing_edits() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let bot = register(home, "one");
    let other = register(home, "two");
    let json = |args: &[&str]| {
        serde_json::from_str::<Value>(&success(item(home, &bot, args).output().unwrap())).unwrap()
    };
    let fail = |bot: &str, args: &[&str]| {
        assert!(!item(home, bot, args).output().unwrap().status.success())
    };
    let thread = |bot: &str, name: &str| call(home, &["bot", "thread", "--bot", bot, "open", name]);
    let home_id = thread(&bot, "home");
    let review = thread(&bot, "review");
    assert_eq!(thread(&bot, "review"), review);
    assert_ne!(thread(&other, "review"), review);
    let list: Vec<Value> = serde_json::from_str(&call(
        home,
        &[
            "bot", "thread", "--bot", &bot, "list", "--after", "home", "--limit", "1",
        ],
    ))
    .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["chat"], review);
    let plain = call(home, &["chat", "new", "--provider", "codex"]);
    for id in [&plain, &thread(&other, "home")] {
        fail(&bot, &["add", "--chat", id, "--title", "foreign"])
    }
    let req = Uuid::new_v4().to_string();
    let args = [
        "add",
        "--title",
        "Ship",
        "--request-id",
        &req,
        "--description",
        "Scope",
        "--done-means",
        "Tests pass.",
    ];
    let p = item(home, &bot, &args).spawn().unwrap();
    let first = json(&args);
    let second: Value = serde_json::from_str(&success(p.wait_with_output().unwrap())).unwrap();
    assert_eq!(first, second);
    assert_eq!(first["revision"], 1);
    fail(&bot, &["add", "--title", "Different", "--request-id", &req]);
    fail(&other, &args);
    let n = first["number"].to_string();
    let selected = json(&[
        "add",
        "--title",
        "Review",
        "--chat",
        &review,
        "--status",
        "in-progress",
    ]);
    let page = json(&["list", "--limit", "1"]);
    assert_eq!(page["items"][0]["number"], selected["number"]);
    assert_eq!(
        json(&["list", "--before", &page["next_before"].to_string()])["items"][0]["chat"],
        home_id
    );
    assert_eq!(
        json(&["list", "--chat", &review])["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    fail(&other, &["show", &n]);
    fail(&other, &["comment", &n, "--text", "foreign"]);
    fail(&bot, &["set", &n, "--status", "waiting"]);
    let a = item(
        home,
        &bot,
        &[
            "set",
            &n,
            "--status",
            "waiting",
            "--note",
            "CI",
            "--expected-revision",
            "1",
        ],
    )
    .spawn()
    .unwrap();
    let b = item(
        home,
        &bot,
        &[
            "set",
            &n,
            "--title",
            "Concurrent",
            "--expected-revision",
            "1",
        ],
    )
    .output()
    .unwrap();
    assert_ne!(
        a.wait_with_output().unwrap().status.success(),
        b.status.success()
    );
    let comment = json(&["comment", &n, "--text", "Owner update"]);
    assert_eq!(comment["revision"], 3);
    json(&["done", &n, "--note", "Shipped"]);
    assert_eq!(json(&["list"])["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        json(&["list", "--status", "done"])["items"][0]["number"],
        first["number"]
    );
    fail(&bot, &["set", &n, "--title", "Closed"]);
    json(&["comment", &n, "--text", "Follow up"]);
    json(&["set", &n, "--status", "planned", "--title", "Reopened"]);
    json(&["cancel", &n, "--reason", "Owner canceled"]);
    let detail = json(&["show", &n, "--after", "5", "--limit", "1"]);
    assert_eq!(detail["item"]["status"], "canceled");
    assert_eq!(detail["item"]["revision"], 7);
    assert_eq!(detail["next_after"], 6);
    let last = json(&["show", &n, "--after", "6"]);
    assert_eq!(
        last["events"][0]["operation"]["change"]["reason"],
        "Owner canceled"
    );
    let empty = tempfile::tempdir().unwrap();
    assert!(
        !item(empty.path(), &bot, &["show", &n])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[cfg(unix)]
#[test]
fn named_bot_thread_runs_in_workspace_with_its_role_and_is_searchable() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    fs::create_dir(home.join("bin")).unwrap();
    let script = home.join("bin/claude");
    fs::write(&script,r#"#!/bin/sh
set -eu
cat > captured-prompt
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"18236ff9-edfa-4ba3-9b54-6130c83ab620","result":"offline fixture response"}'
"#).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let bot = register(home, "thread role");
    let foreign = register(home, "other role");
    call(
        home,
        &[
            "bot",
            "memory",
            "--bot",
            &bot,
            "edit",
            "--text",
            "Use the fixture protocol.",
        ],
    );
    call(
        home,
        &[
            "bot",
            "memory",
            "--bot",
            &foreign,
            "edit",
            "--text",
            "Private other bot fact.",
        ],
    );
    let id = call(home, &["bot", "thread", "--bot", &bot, "open", "review"]);
    let path = std::env::join_paths([
        home.join("bin").as_path(),
        Path::new("/usr/bin"),
        Path::new("/bin"),
    ])
    .unwrap();
    let mut cmd = command(
        home,
        &[
            "chat",
            "send",
            &id,
            "--prompt",
            "Read the fixture",
            "--wait",
        ],
    );
    cmd.env_clear()
        .env("RUCA_HOME", home.join("profile"))
        .env("HOME", home)
        .env("PATH", path);
    let turn: Value = serde_json::from_str(&success(cmd.output().unwrap())).unwrap();
    assert_eq!(turn["answer"], "offline fixture response");
    assert!(
        fs::read_to_string(home.join("captured-prompt"))
            .unwrap()
            .contains("Your name is thread role.")
    );
    let prompt = fs::read_to_string(home.join("captured-prompt")).unwrap();
    assert!(
        prompt.contains("Use the fixture protocol.") && !prompt.contains("Private other bot fact.")
    );
    let hits: Value =
        serde_json::from_str(&call(home, &["chat", "search", "fixture response"])).unwrap();
    assert_eq!(hits["hits"][0]["chat"], id);
    let receipt: Value = serde_json::from_str(&call(home, &["chat", "handoff", &id])).unwrap();
    let snap: Value =
        serde_json::from_slice(&fs::read(receipt["snapshot"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(snap["turns"][0]["messages"][0]["text"], "Read the fixture");
}

#[test]
fn memory_edit_forget_undo_guard_current_revisions_isolate_bots_and_expire_logs() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let a = register(home, "a");
    let b = register(home, "b");
    let cmd = |bot: &str, args: &[&str]| {
        let mut c = command(home, &["bot", "memory", "--bot", bot]);
        c.args(args);
        c
    };
    let ok = |args: &[&str]| {
        serde_json::from_str::<Value>(&success(cmd(&a, args).output().unwrap())).unwrap()
    };
    let fails =
        |bot: &str, args: &[&str]| assert!(!cmd(bot, args).output().unwrap().status.success());
    let first = ok(&["edit", "--text", "one"]);
    let one = first["sequence"].to_string();
    assert_eq!(ok(&["edit", "--text", "one"])["changed"], false);
    let second = ok(&[
        "edit",
        "--fact",
        "one",
        "--text",
        "two",
        "--expected-revision",
        &one,
    ]);
    let two = second["sequence"].to_string();
    fails(&a, &["undo", &one]);
    fails(
        &a,
        &["forget", "--fact", "two", "--expected-revision", &one],
    );
    fails(&b, &["undo", &two]);
    fails(&b, &["forget", "--fact", "two"]);
    let third = ok(&["forget", "--fact", "two", "--expected-revision", &two]);
    let three = third["sequence"].to_string();
    assert_eq!(ok(&["list"]).as_array().unwrap().len(), 0);
    let independent = ok(&["edit", "--text", "two"]);
    let duplicate = independent["sequence"].to_string();
    let count = ok(&["history"]).as_array().unwrap().len();
    fails(&a, &["undo", &three]); // Restoring the old fact would collide with a separate live fact.
    assert_eq!(ok(&["history"]).as_array().unwrap().len(), count);
    ok(&["undo", &duplicate]);
    let reversed = ok(&["undo", &three]);
    assert_eq!(ok(&["list"])[0]["version"], reversed["sequence"]);
    assert_eq!(ok(&["undo", &three])["changed"], false);
    fails(
        &a,
        &[
            "edit",
            "--fact",
            "two",
            "--text",
            "replacement",
            "--expected-revision",
            &two,
        ],
    );
    ok(&["undo", &two]);
    assert_eq!(ok(&["list"])[0]["text"], "one");
    for value in [
        "ANTHROPIC_API_KEY=example",
        "sk-0123456789a123456789b",
        "https://someone:example@loopback",
        "a\nsecond line",
    ] {
        fails(&a, &["edit", "--text", value]);
    }
    let current = ok(&["list"])[0]["version"].to_string();
    let p = cmd(
        &a,
        &[
            "edit",
            "--fact",
            "one",
            "--text",
            "left",
            "--expected-revision",
            &current,
        ],
    )
    .spawn()
    .unwrap();
    let q = cmd(
        &a,
        &[
            "edit",
            "--fact",
            "one",
            "--text",
            "right",
            "--expected-revision",
            &current,
        ],
    )
    .output()
    .unwrap();
    assert_ne!(
        q.status.success(),
        p.wait_with_output().unwrap().status.success()
    );
    assert_eq!(
        ok(&["history", "--before", &two, "--limit", "1"])[0]["seq"],
        first["sequence"]
    );
    let db = rusqlite::Connection::open(home.join("profile/sessions/chats.sqlite3")).unwrap();
    db.execute("UPDATE bot_memory_history SET at=0 WHERE seq=?", [one])
        .unwrap();
    let after = ok(&["history"]);
    assert!(
        !after
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["seq"] == first["sequence"])
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM bot_memory_history WHERE at=0",
            [],
            |r| r.get::<_, u64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn exported_profile_review_pins_file_destination_and_choices_before_atomic_registration() {
    use std::fs;
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let source = from.path();
    let dest = to.path();
    let id = register(source, "reviewer");
    call(
        source,
        &[
            "bot",
            "save-prompt",
            &id,
            "--name",
            "publish",
            "--prompt",
            "Review release notes.",
        ],
    );
    call(
        source,
        &[
            "bot",
            "save-prompt",
            &id,
            "--name",
            "internal",
            "--prompt",
            "Private other prompt",
        ],
    );
    call(
        source,
        &[
            "bot",
            "schedule",
            &id,
            "--saved",
            "publish",
            "--every-seconds",
            "60",
        ],
    );
    call(
        source,
        &[
            "bot",
            "memory",
            "--bot",
            &id,
            "edit",
            "--text",
            "Private local memory",
        ],
    );
    let transfer = dest.join("bot.json");
    let file = transfer.to_str().unwrap();
    call(
        source,
        &[
            "bot", "config", "export", &id, "--prompt", "publish", "--output", file,
        ],
    );
    assert!(
        !command(source, &["bot", "config", "export", &id, "--output", file])
            .output()
            .unwrap()
            .status
            .success()
    );
    let bytes = fs::read(&transfer).unwrap();
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(doc["format"], "ruca.bot.profile");
    assert_eq!(doc["saved_prompts"].as_array().unwrap().len(), 1);
    let text = String::from_utf8(bytes.clone()).unwrap();
    for excluded in [
        &id,
        "Private other prompt",
        "Private local memory",
        "schedule",
        "trigger",
        "workspace",
    ] {
        assert!(!text.contains(excluded), "unexpected {excluded}")
    }
    let value = |args: &[&str]| serde_json::from_str::<Value>(&call(dest, args)).unwrap();
    let fail = |args: &[&str]| assert!(!command(dest, args).output().unwrap().status.success());
    let preview = value(&["bot", "config", "preview", file]);
    assert_eq!(preview["action"], "create");
    let plan = preview["plan"].as_str().unwrap();
    assert_eq!(value(&["bot", "list"]).as_array().unwrap().len(), 0);
    fs::create_dir(dest.join("other")).unwrap();
    fail(&[
        "bot", "config", "apply", file, "--plan", plan, "--cwd", "other",
    ]);
    fail(&[
        "bot",
        "config",
        "apply",
        file,
        "--plan",
        plan,
        "--omit-prompts",
    ]);
    fs::write(&transfer, [bytes.as_slice(), b" "].concat()).unwrap();
    fail(&["bot", "config", "apply", file, "--plan", plan]); // semantically identical bytes were not reviewed.
    fs::write(&transfer, &bytes).unwrap();
    let args = ["bot", "config", "apply", file, "--plan", plan];
    let child = command(dest, &args).spawn().unwrap();
    let result = value(&args);
    let second: Value = serde_json::from_str(&success(child.wait_with_output().unwrap())).unwrap();
    assert_eq!(result["bot"], second["bot"]);
    assert_ne!(result["created"], second["created"]);
    let new = result["bot"].as_str().unwrap();
    assert_ne!(new, id);
    assert_eq!(value(&["bot", "prompts", new])[0][0], "publish");
    for args in [
        vec!["bot", "work", new],
        vec!["bot", "triggers", "--bot", new],
        vec!["bot", "schedules", "--bot", new],
        vec!["bot", "memory", "--bot", new, "list"],
        vec!["chat", "list"],
    ] {
        assert!(value(&args).as_array().unwrap().is_empty())
    }
    assert_eq!(
        value(&["bot", "config", "preview", file])["action"],
        "already_imported"
    );
    let mut hostile = doc.clone();
    hostile["on_import"] = serde_json::json!("run a command");
    fs::write(&transfer, hostile.to_string()).unwrap();
    fail(&["bot", "config", "preview", file]);
    let mut bad = doc.clone();
    bad["role"]["api_key"] = serde_json::json!("synthetic");
    fs::write(&transfer, bad.to_string()).unwrap();
    fail(&["bot", "config", "preview", file]);
    let mut secret = doc.clone();
    secret["saved_prompts"][0]["prompt"] = serde_json::json!("TOKEN=synthetic");
    fs::write(&transfer, secret.to_string()).unwrap();
    fail(&["bot", "config", "preview", file]);
    let mut changed = doc;
    changed["role"]["purpose"] = serde_json::json!("New role.");
    fs::write(&transfer, changed.to_string()).unwrap();
    let conflict = value(&["bot", "config", "preview", file]);
    assert_eq!(conflict["action"], "name_in_use");
    fail(&[
        "bot",
        "config",
        "apply",
        file,
        "--plan",
        conflict["plan"].as_str().unwrap(),
    ]);
    let rename = value(&[
        "bot",
        "config",
        "preview",
        file,
        "--name",
        "Other role",
        "--omit-prompts",
    ]);
    assert_eq!(rename["action"], "create");
    let other = value(&[
        "bot",
        "config",
        "apply",
        file,
        "--name",
        "Other role",
        "--omit-prompts",
        "--plan",
        rename["plan"].as_str().unwrap(),
    ]);
    assert!(
        value(&["bot", "prompts", other["bot"].as_str().unwrap()])
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn board_batch_checks_all_revisions_and_one_receipt_survives_retries() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let bot = register(home, "board");
    let query = |args: &[&str]| {
        serde_json::from_str::<Value>(&success(item(home, &bot, args).output().unwrap())).unwrap()
    };
    let refuse =
        |args: &[&str]| assert!(!item(home, &bot, args).output().unwrap().status.success());
    for title in ["one", "two", "three"] {
        query(&["add", "--title", title, "--description", "private details"]);
    }
    let initial = query(&["board", "--limit", "2"]);
    assert_eq!(initial["counts"]["open"], 3);
    assert_eq!(initial["boardRevision"], 3);
    assert_eq!(initial["nextBefore"], 2);
    assert_eq!(initial["items"][0]["review"], "3:1");
    assert!(!initial.to_string().contains("private details"));
    assert_eq!(query(&["opened", "--board-revision", "3"])["unseen"], false);
    let request = Uuid::new_v4().to_string();
    let batch = |b| {
        vec![
            "batch-status",
            "--request-id",
            request.as_str(),
            "--item",
            "1:1",
            "--item",
            b,
            "--status",
            "done",
            "--note",
            "checked",
        ]
    };
    for bad in ["1:1", "2:2", "2:0", "2:01", "2:-1", "4:1", "two:1"] {
        refuse(&batch(bad));
        let still = query(&["board"]);
        assert_eq!(still["boardRevision"], 3);
        assert_eq!(still["unseen"], false);
    }
    let a = item(home, &bot, &batch("2:1")).spawn().unwrap();
    let b = item(home, &bot, &batch("2:1")).spawn().unwrap();
    let first = success(a.wait_with_output().unwrap());
    assert_eq!(success(b.wait_with_output().unwrap()), first);
    let result: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(result["boardRevision"], 5);
    assert_eq!(result["items"][0]["request_id"], request);
    assert_eq!(result["items"][1]["revision"], 2);
    refuse(&["opened", "--board-revision", "3"]);
    refuse(&batch("3:1"));
    refuse(&[
        "done",
        "1",
        "--request-id",
        &request,
        "--expected-revision",
        "1",
        "--note",
        "checked",
    ]);
    let now = query(&["board", "--closed", "--limit", "1"]);
    assert_eq!(now["counts"]["closed"], 2);
    assert_eq!(now["unseen"], true);
    assert_eq!(now["items"][0]["item"], 2);
    let older = query(&["recent", "2", "--before", "2"]);
    assert_eq!(older["events"][0]["revision"], 1);
    let detail = query(&["recent", "2", "--limit", "1"]);
    assert_eq!(detail["events"][0]["revision"], 2);
    assert_eq!(detail["nextBefore"], 2);
    query(&[
        "set",
        "1",
        "--status",
        "planned",
        "--expected-revision",
        "2",
    ]);
    assert_eq!(query(&batch("2:1")), result);
    assert_eq!(query(&["board"])["counts"]["open"], 2);
}
