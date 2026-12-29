//! What a bot's agent changes with Ruca's own command names the chat it did it in.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{
        Provider,
        bots::{Role, record::What},
    },
};
use std::{fs, process::Command};

#[path = "fixtures/program.rs"]
mod program;

#[test]
fn an_agent_s_commands_are_recorded_in_its_own_chat_and_the_owner_s_in_none() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("bin")).unwrap();
    let claude = root.join("bin/claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
cat >/dev/null
"$TEST_CLI" bot memory --bot "$TEST_BOT" edit --text 'Learned here' >&2 || exit 1
"$TEST_CLI" bot schedule "$TEST_BOT" --saved nightly --every-seconds 3600 --start-now >&2 || exit 1
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"e518e93e-8598-42f3-91aa-8a04f1b490f7","result":"done"}\n'
"#,
    )
    .unwrap();
    program::executable(&claude).unwrap();
    let chats = Store::at(&root.join("profile")).unwrap().chats().unwrap();
    let role = Role {
        name: "Planner".into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(root, Provider::Claude, role).unwrap();
    chats.save_prompt(bot, "nightly", "Check it").unwrap();
    let id = bot.to_string();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(root)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", root.join("bin").display()),
            )
            .env("HOME", root)
            .env("RUCA_HOME", root.join("profile"))
            .env("TEST_CLI", env!("CARGO_BIN_EXE_ruca-session"))
            .env("TEST_BOT", &id)
            .env_remove("RUCA_CHAT_ID")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    run(&[
        "bot",
        "memory",
        "--bot",
        &id,
        "edit",
        "--text",
        "Typed by the owner",
    ]);
    let task = run(&["bot", "run", &id, "--prompt", "Learn", "--wait"]);
    let task: serde_json::Value = serde_json::from_str(&task).unwrap();
    let chat = task["chat"].as_str().unwrap().parse().unwrap();
    let turn = chats.history(chat, None, 1).unwrap().pop().unwrap();
    assert_eq!(turn.state, "completed", "{turn:?}");
    let job = chats.schedules(Some(bot)).unwrap().pop().unwrap();
    assert!(!job.enabled && job.proposed.is_some());
    let record = chats.bot_record(chat, Some(turn.number..=turn.number));
    let entries = record.unwrap().entries;
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!(entries.iter().all(|entry| entry.turn == Some(turn.number)));
    assert!(
        matches!(&entries[0].what, What::Memory { old: None, new: Some(new) } if new.text == "Learned here")
    );
    assert!(
        matches!(&entries[1].what, What::Automation { name, exists: true, .. } if name == "nightly")
    );

    // Named by hand, the chat has to be the bot's.
    let side = chats.open_bot_thread(bot, "side").unwrap();
    let named = side.to_string();
    run(&[
        "bot",
        "memory",
        "--bot",
        &id,
        "--chat",
        &named,
        "forget",
        "--fact",
        "Learned here",
    ]);
    assert_eq!(chats.bot_record(side, None).unwrap().entries.len(), 1);
}

#[test]
fn a_run_names_the_chat_whose_agent_created_it_whatever_the_agent_says() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("bin")).unwrap();
    let claude = root.join("bin/claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
cat >/dev/null
printf %s "$RUCA_TURN" > proof
"$TEST_CLI" run --cwd . create --objective Own >&2 || exit 1
RUCA_CHAT_ID=$TEST_OTHER "$TEST_CLI" run --cwd . create --objective Claimed >&2 || exit 1
RUCA_TURN=$TEST_OTHER RUCA_CHAT_ID=$TEST_OTHER "$TEST_CLI" run --cwd . create --objective Forged >&2 || exit 1
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"e518e93e-8598-42f3-91aa-8a04f1b490f7","result":"done"}\n'
"#,
    )
    .unwrap();
    program::executable(&claude).unwrap();
    let chats = Store::at(&root.join("profile")).unwrap().chats().unwrap();
    let chat = chats.create(root, Provider::Claude).unwrap().to_string();
    let other = chats.create(root, Provider::Claude).unwrap().to_string();
    let run = |proof: Option<&str>, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        command
            .current_dir(root)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", root.join("bin").display()),
            )
            .env("HOME", root)
            .env("RUCA_HOME", root.join("profile"))
            .env("TEST_CLI", env!("CARGO_BIN_EXE_ruca-session"))
            .env("TEST_OTHER", &other)
            .env_remove("RUCA_CHAT_ID")
            .env_remove("RUCA_TURN")
            .args(args);
        if let Some(proof) = proof {
            command.env("RUCA_TURN", proof);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    run(
        None,
        &["chat", "send", &chat, "--prompt", "Coordinate", "--wait"],
    );
    let turn = chats
        .history(chat.parse().unwrap(), None, 1)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(turn.state, "completed", "{turn:?}");
    let proof = fs::read_to_string(root.join("proof")).unwrap();
    assert!(proof.starts_with(&turn.session.to_string()));
    let create = ["run", "--cwd", ".", "create", "--objective"];
    run(Some(&proof), &[&create[..], &["Too late"]].concat());
    run(None, &[&create[..], &["Owner"]].concat());

    let db = rusqlite::Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    let mut query = db
        .prepare("SELECT r.objective,c.chat FROM local_runs r LEFT JOIN run_chats c ON c.run=r.id ORDER BY r.seq")
        .unwrap();
    let runs: Vec<(String, Option<String>)> = query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let expected = [
        ("Own", true),
        ("Claimed", true),
        ("Forged", false),
        ("Too late", false),
        ("Owner", false),
    ];
    let expected = expected.map(|(run, own)| (run.to_owned(), own.then(|| chat.clone())));
    assert_eq!(runs, expected);
}

#[test]
fn a_database_of_an_earlier_ruca_gains_the_tables_and_keeps_its_version_and_facts() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let chats = store.chats().unwrap();
    let role = Role {
        name: "Planner".into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats
        .register_bot(temp.path(), Provider::Claude, role)
        .unwrap();
    let home = chats.open_bot_thread(bot, "home").unwrap();
    chats.edit_memory(bot, None, Some("Before"), None).unwrap();
    let db = rusqlite::Connection::open(temp.path().join("sessions/chats.sqlite3")).unwrap();
    let version = || {
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    db.execute_batch(
        "DROP TRIGGER bot_memory_chat_removed; DROP TABLE bot_memory_chats; DROP TABLE bot_schedule_chats;",
    )
    .unwrap();
    // As an earlier Ruca writes: it knows none of this.
    db.execute("UPDATE bot_memory_history SET at=at-1", [])
        .unwrap();
    let chats = store.chats().unwrap();
    assert_eq!(version(), before);
    assert!(chats.bot_record(home, None).unwrap().entries.is_empty());
    chats
        .edit_memory_in(Some(home), bot, None, Some("After"), None)
        .unwrap();
    assert_eq!(chats.bot_record(home, None).unwrap().entries.len(), 1);
}
