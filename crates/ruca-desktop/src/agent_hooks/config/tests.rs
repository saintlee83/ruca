use super::{super::CLAUDE_EVENTS, *};
use serde_json::Value;
use std::os::unix::fs::{PermissionsExt, symlink};

fn on(text: &str) -> io::Result<Option<String>> {
    edit(text, CLAUDE_EVENTS, |_| Some(true))
}

fn off(text: &str) -> io::Result<Option<String>> {
    edit(text, CLAUDE_EVENTS, |_| Some(false))
}

/// With the user's own hooks and Orca's, and spellings a rewrite would lose.
const CONFIG: &str = r#"{
  "zeta": 1.50,
  "env": {"B": "\u00e9", "A": "2"},
  "hooks": {
    "Stop": [
      {
        "hooks": [
          { "type": "command",   "command": "say done" }
        ]
      },
      {
        "hooks": [
          {
            "type": "command",
            "command": "/bin/sh \"${HOME-}/.orca/agent-hooks/claude-hook.sh\"",
            "timeout": 10
          }
        ]
      }
    ],
    "PreCompact": [{"hooks": []}]
  },
  "alpha": true
}"#;

#[test]
fn installing_and_removing_gives_the_same_bytes_back() -> io::Result<()> {
    for config in [CONFIG, "{\n  \"model\": \"opus\"\n}\n", "{}"] {
        let with = on(config)?.expect("it was not there");
        assert_eq!(on(&with)?, None, "nothing to write a second time");
        let read: Value = serde_json::from_str(&with)?;
        for event in CLAUDE_EVENTS {
            let last = read["hooks"][event.name].as_array().unwrap().last();
            let hook = &last.unwrap()["hooks"][0];
            assert!(is_ruca(&hook.to_string()), "{}", event.name);
        }
        assert_eq!(off(&with)?.as_deref(), Some(config));
        assert_eq!(off(config)?, None);
    }
    let with = on(CONFIG)?.unwrap();
    for kept in ["1.50", r"\u00e9", r#""type": "command",   "command""#] {
        assert!(with.contains(kept), "{kept}");
    }
    let at = |text: &str| with.find(text).unwrap();
    assert!(at("say done") < at(".orca/") && at("\"zeta\"") < at("\"alpha\""));
    Ok(())
}

#[test]
fn an_old_or_shared_entry_is_replaced_once_and_the_user_s_stays() -> io::Result<()> {
    let stop = CLAUDE_EVENTS.iter().find(|e| e.name == "Stop").unwrap();
    let command = Value::from(agent_report::command("claude", stop.state)).to_string();
    // The user added a hook to Ruca's group, and a second copy came from somewhere.
    let mixed = format!(
        r#"{{"hooks":{{"Stop":[{{"matcher":"x","hooks":[{{"type":"command","command":{command}}},{{"type":"command","command":"mine"}}]}},{}]}}}}"#,
        entry(stop)
    );
    let with = on(&mixed)?.unwrap();
    let read: Value = serde_json::from_str(&with)?;
    let groups = read["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["matcher"], "x");
    assert_eq!(groups[0]["hooks"].as_array().unwrap().len(), 1);
    assert_eq!(groups[0]["hooks"][0]["command"], "mine");
    let read: Value = serde_json::from_str(&off(&with)?.unwrap())?;
    assert_eq!(read["hooks"]["Stop"].as_array().unwrap().len(), 1);
    assert_eq!(read["hooks"].as_object().unwrap().len(), 1);
    Ok(())
}

#[test]
fn a_config_that_cannot_be_read_is_left_alone() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("settings.json");
    for bad in [
        "{ // a comment\n}",
        "[]",
        r#"{"hooks": []}"#,
        r#"{"hooks": {"Stop": {}}}"#,
        r#"{"hooks": {}, "hooks": {}}"#,
        "\0\0\0",
    ] {
        fs::write(&path, bad)?;
        assert!(update(&path, on).is_err(), "{bad}");
        assert_eq!(fs::read_to_string(&path)?, bad);
    }
    assert_eq!(temp.path().read_dir()?.count(), 1, "nothing left beside it");
    Ok(())
}

#[test]
fn a_file_keeps_its_permissions_and_its_link() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let real = temp.path().join("dotfiles.json");
    let folder = temp.path().join("claude");
    let path = folder.join("settings.json");
    fs::create_dir(&folder)?;
    fs::write(&real, CONFIG)?;
    fs::set_permissions(&real, fs::Permissions::from_mode(0o640))?;
    symlink(&real, &path)?;
    update(&path, on)?;
    assert!(path.symlink_metadata()?.is_symlink());
    assert_eq!(real.metadata()?.permissions().mode() & 0o777, 0o640);
    let written = real.metadata()?.modified()?;
    update(&path, on)?;
    assert_eq!(real.metadata()?.modified()?, written);
    update(&path, off)?;
    assert_eq!(fs::read_to_string(&real)?, CONFIG);
    // One that leads nowhere is not replaced by a file.
    fs::remove_file(&real)?;
    assert!(update(&path, on).is_err());
    assert!(path.symlink_metadata()?.is_symlink());
    // Without a config or its folder there is one afterwards, for this user only.
    let new = temp.path().join("new/settings.json");
    update(&new, off)?;
    assert!(!new.exists());
    update(&new, on)?;
    assert_eq!(new.metadata()?.permissions().mode() & 0o777, 0o600);
    Ok(())
}

#[test]
fn a_save_in_between_is_kept() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("settings.json");
    fs::write(&path, "{}")?;
    let first = std::cell::Cell::new(true);
    update(&path, |text| {
        let after = on(text);
        if first.take() {
            fs::write(&path, r#"{"model": "new"}"#)?;
        }
        after
    })?;
    let read: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    assert_eq!(read["model"], "new");
    assert!(read["hooks"]["Stop"].is_array());
    // It gives up on one that never rests.
    fs::write(&path, "{}")?;
    let count = std::cell::Cell::new(0);
    let restless = update(&path, |text| {
        count.set(count.get() + 1);
        fs::write(&path, format!("{{\"n\": {}}}", count.get()))?;
        on(text)
    });
    assert!(restless.is_err());
    // Two at once end with one set of entries.
    fs::write(&path, "{}")?;
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| update(&path, on).unwrap());
        }
    });
    let text = fs::read_to_string(&path)?;
    assert_eq!(on(&text)?, None);
    assert_eq!(off(&text)?.as_deref(), Some("{}"));
    Ok(())
}
