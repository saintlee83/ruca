use super::*;
use std::{fs, os::unix::fs::symlink};

#[test]
fn ruca_s_file_comes_and_goes_beside_the_user_s() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("copilot");
    let folder = root.join("hooks");
    let file = folder.join("ruca.json");
    apply(&root, false)?;
    assert!(!root.exists());
    apply(&root, true)?;
    fs::write(folder.join("mine.json"), "{ broken")?;
    let read: Value = serde_json::from_str(&fs::read_to_string(&file)?)?;
    assert_eq!(read["version"], 1);
    for (name, matcher, state) in EVENTS {
        let hook = &read["hooks"][name][0];
        let command = agent_report::command("copilot", *state);
        assert_eq!(hook["bash"], command, "{name}");
        assert_eq!(hook["matcher"].as_str(), *matcher, "{name}");
    }
    // Without it a chat would take the conversation of the last prompt for the one that is open.
    assert!(read["hooks"]["sessionStart"].is_array());
    let written = file.metadata()?.modified()?;
    apply(&root, true)?;
    assert_eq!(file.metadata()?.modified()?, written, "nothing to write");
    // An older release of Ruca wrote less.
    let command = Value::from(agent_report::command("copilot", State::Done));
    fs::write(
        &file,
        format!(r#"{{"hooks":{{"agentStop":[{{"bash":{command}}}]}}}}"#),
    )?;
    apply(&root, true)?;
    assert_eq!(fs::read_to_string(&file)?, whole());
    // Several Rucas at once.
    std::thread::scope(|scope| {
        for on in [true, false, true, false] {
            let root = &root;
            scope.spawn(move || (0..20).for_each(|_| apply(root, on).unwrap()));
        }
    });
    apply(&root, false)?;
    let left: Vec<_> = fs::read_dir(&folder)?
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["mine.json"]);
    Ok(())
}

#[test]
fn a_file_of_that_name_that_is_the_user_s_stays() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let file = root.join("hooks/ruca.json");
    fs::create_dir(root.join("hooks"))?;
    let mut mixed: Value = serde_json::from_str(&whole())?;
    mixed["hooks"]["agentStop"][0]["bash"] = json!("say done");
    let mut closed: Value = serde_json::from_str(&whole())?;
    closed["disableAllHooks"] = json!(true);
    let mut extended: Value = serde_json::from_str(&whole())?;
    extended["hooks"]["agentStop"][0]["powershell"] = json!("say done");
    let mut slower: Value = serde_json::from_str(&whole())?;
    slower["hooks"]["agentStop"][0]["timeoutSec"] = json!(60);
    for text in [
        "{ broken",
        "[]",
        r#"{"version":1,"hooks":{}}"#,
        &mixed.to_string(),
        &closed.to_string(),
        &extended.to_string(),
        &slower.to_string(),
    ] {
        fs::write(&file, text)?;
        let problem = apply(root, true).unwrap_err().to_string();
        assert!(problem.contains("not Ruca’s"), "{problem}");
        // Turned off, it matters only when hooks of Ruca's are left in it.
        assert_eq!(apply(root, false).is_err(), text.contains("status.sh"));
        assert_eq!(fs::read_to_string(&file)?, text);
    }
    // Nor is a link followed, whatever it leads to.
    let real = root.join("dotfiles.json");
    fs::write(&real, whole())?;
    fs::remove_file(&file)?;
    symlink(&real, &file)?;
    for on in [true, false] {
        assert!(apply(root, on).is_err());
    }
    assert!(file.is_symlink());
    assert_eq!(fs::read_to_string(&real)?, whole());
    Ok(())
}
