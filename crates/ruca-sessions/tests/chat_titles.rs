use ruca_sessions::{
    Store, Uuid,
    chat::{Provider, titles::Change, vault_titles::TitleRequest},
};
use serde_json::json;
use std::{io, process::Command};
use tempfile::tempdir;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn labels_reach_conversations_vault_search_and_history_without_rewriting_turns() -> Result<()> {
    let root = tempdir()?;
    let profile = root.path().join("profile");
    let store = Store::at(&profile)?;
    let chats = store.chats()?;
    let second = store.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let neighbor = chats.create(root.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let user_version = || db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0));
    let version = user_version()?;
    assert_eq!(chats.chat_title(chat)?.revision, 0);
    assert!(chats.change_title(chat, 0, Change::Regenerate).is_err());
    let prompt = "<system-reminder>Hidden text</system-reminder> Review  this  page";
    for id in [chat, neighbor] {
        db.execute("INSERT INTO turns(chat,session,prompt,state,created,answer) VALUES(?,?,?,'completed',1000,'needle')",
           rusqlite::params![id.to_string(),Uuid::new_v4().to_string(),prompt])?;
    }
    let list = || chats.vault_list(json!({"afterFingerprint":null}), Some(&[chat]));
    let previous = list()?;
    chats.configure_vault_search(true)?;
    let search = |params| -> Result<serde_json::Value> {
        Ok(chats.runtime_search(serde_json::from_value(params)?, None)?)
    };
    let before = search(json!({"query":"needle","limit":1}))?;
    assert!(before["page"]["cursor"].is_string(), "{before}");
    let new = chats.change_title(chat, 0, Change::Rename(" 팀   점검 ".into()))?;
    assert_eq!(new.revision, 1);
    assert_eq!(new.title.as_deref(), Some("팀 점검"));
    assert!(second.change_title(chat, 0, Change::Clear).is_err());
    let name = second.info(chat)?.title;
    assert_eq!(name.as_deref(), Some("팀 점검"));
    assert_eq!(
        name,
        second
            .list()?
            .into_iter()
            .find(|x| x.id == chat)
            .unwrap()
            .title
    );
    let req = [TitleRequest {
        agent: "claude".to_owned(),
        session_id: chat.to_string(),
        transcript_path: None,
    }];
    let titles = json!(second.session_titles(&req, Some(&[chat]))?);
    assert_eq!(titles[0]["title"], "팀 점검");
    assert_eq!(titles[0]["kind"], "named");
    assert!(chats.session_titles(&req, Some(&[neighbor]))?.is_empty());
    let latest = list()?;
    assert_eq!(latest["sessions"][0]["title"], "팀 점검");
    assert_ne!(latest["fingerprint"], previous["fingerprint"]);
    assert_eq!(
        search(json!({"query":"needle","limit":1,"cursor":before["page"]["cursor"]}))?["kind"],
        "stale-cursor"
    );
    let found = search(json!({"query":"needle"}))?;
    assert_eq!(
        found["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["title"] == "팀 점검")
            .count(),
        1
    );
    let generated = chats.change_title(chat, 1, Change::Regenerate)?;
    assert_eq!(generated.title.as_deref(), Some("Review this page"));
    assert_eq!(chats.history(chat, None, 1)?[0].prompt, prompt);
    let clear = second.change_title(chat, 2, Change::Clear)?;
    assert_eq!(clear.revision, 3);
    assert_eq!(clear.title, None);
    assert_eq!(
        chats
            .list()?
            .into_iter()
            .find(|v| v.id == chat)
            .unwrap()
            .title
            .as_deref(),
        Some("Review this page")
    );
    assert!(
        chats
            .change_title(chat, 0, Change::Rename("old".into()))
            .is_err()
    );
    assert_eq!(store.chats()?.chat_title(chat)?.revision, 3);
    assert_eq!(user_version()?, version);
    Ok(())
}

#[test]
fn manual_names_are_bounded_and_read_only_imports_cannot_be_relabelled() -> Result<()> {
    let root = tempdir()?;
    let profile = root.path().join("profile");
    let chats = Store::at(&profile)?.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    for bad in [
        "".to_owned(),
        "   ".into(),
        "bad\nrow".into(),
        "<instructions>private".into(),
        "<current_datetime>hidden</current_datetime>".into(),
        "🎯".repeat(49),
    ] {
        assert!(chats.change_title(id, 0, Change::Rename(bad)).is_err());
    }
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .env("RUCA_HOME", &profile)
            .args(["chat", "title", &id.to_string()])
            .args(args)
            .output()
    };
    assert!(!cli(&["--clear"])?.status.success());
    assert!(
        !cli(&["--name", "test", "--regenerate", "--revision", "0"])?
            .status
            .success()
    );
    let out = cli(&["--name", "Check status", "--revision", "0"])?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&cli(&[])?.stdout)?["revision"],
        1
    );
    let imported = chats.create(root.path(), Provider::Codex)?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    db.execute("INSERT INTO chat_imports(chat,format,source_id,title) VALUES(?,'codex','source','Original')",[imported.to_string()])?;
    assert!(!chats.chat_title(imported)?.editable);
    let err = chats
        .change_title(imported, 0, Change::Rename("replace".into()))
        .err()
        .unwrap();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(chats.info(imported)?.title.as_deref(), Some("Original"));
    Ok(())
}

#[test]
fn an_agent_s_name_never_replaces_a_typed_one() -> Result<()> {
    let root = tempdir()?;
    let profile = root.path().join("profile");
    let chats = Store::at(&profile)?.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let turn = |prompt: &str| {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'completed',1000)",
            rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), prompt],
        )
    };
    assert!(chats.naming_prompt(id, true)?.is_none());
    turn(&format!(
        "<system-reminder>Hidden</system-reminder>Fix it {}",
        "x".repeat(9000)
    ))?;
    let (prompt, revision) = chats.naming_prompt(id, true)?.unwrap();
    assert!(prompt.starts_with("Fix it x") && prompt.len() == 4000);
    assert_eq!(revision, 0);

    let agent = |name: &str| Change::Generated(name.into());
    assert!(!chats.change_title(id, 0, agent("First"))?.typed);
    assert!(chats.naming_prompt(id, true)?.is_none());
    assert_eq!(chats.naming_prompt(id, false)?.unwrap().1, 1);
    assert_eq!(
        chats.change_title(id, 1, agent("Second"))?.title.as_deref(),
        Some("Second")
    );
    // Typing the very name the agent gave keeps it from then on.
    assert!(
        chats
            .change_title(id, 2, Change::Rename("Second".into()))?
            .typed
    );
    assert!(chats.change_title(id, 3, agent("Third")).is_err());
    assert!(chats.naming_prompt(id, false).is_err());
    // An older client moves only the label, and its name counts as typed too.
    chats.change_title(id, 3, Change::Clear)?;
    chats.change_title(id, 4, agent("Fourth"))?;
    db.execute(
        "UPDATE native_chat_titles SET label='Old client',revision=revision+1",
        [],
    )?;
    assert!(chats.change_title(id, 6, agent("Fifth")).is_err());
    assert_eq!(chats.info(id)?.title.as_deref(), Some("Old client"));
    assert!(
        chats
            .change_title(Uuid::new_v4(), 0, agent("Lost"))
            .is_err()
    );
    Ok(())
}

#[test]
fn the_work_is_what_the_first_message_that_tells_it_says() -> Result<()> {
    let root = tempdir()?;
    let profile = root.path().join("profile");
    let chats = Store::at(&profile)?.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let turn = |prompt: &str| {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'completed',1000)",
            rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), prompt],
        )
    };
    let work = || chats.work_prompt(id, |text| text.contains(' '));
    assert_eq!(work()?, None);
    // A queue handed over with the workspace starts with it.
    chats.queue_add(id, "Fix the queue".into())?;
    chats.queue_add(id, "Then test it".into())?;
    assert_eq!(work()?.as_deref(), Some("Fix the queue"));
    turn("/init")?;
    assert_eq!(work()?, None);
    turn("<system-reminder>Hidden words</system-reminder>hi")?;
    assert_eq!(work()?, None);
    turn("Fix the\nlogin page")?;
    assert_eq!(work()?.as_deref(), Some("Fix the login page"));
    turn("ok")?;
    assert_eq!(work()?, None);
    turn("Now the docs")?;
    assert_eq!(work()?, None);
    // To name the folder later on, its chats are looked through from the oldest on.
    let folder = root.path().canonicalize()?;
    let first = || chats.first_work_in(&folder, |text| text.contains(' '));
    assert_eq!(first()?.as_deref(), Some("Fix the login page"));
    let older = chats.create(root.path(), Provider::Claude)?;
    db.execute("UPDATE chats SET created=1 WHERE id=?", [older.to_string()])?;
    assert_eq!(first()?.as_deref(), Some("Fix the login page"));
    chats.queue_add(older, "Wait for it".into())?;
    assert_eq!(first()?.as_deref(), Some("Wait for it"));
    assert_eq!(
        chats.first_work_in(&profile.canonicalize()?, |_| true)?,
        None
    );
    Ok(())
}
