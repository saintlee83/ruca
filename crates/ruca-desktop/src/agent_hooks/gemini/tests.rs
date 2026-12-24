use super::*;
use std::fs;

#[test]
fn the_user_s_settings_get_the_hooks_and_come_back() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("settings.json");
    // Older releases keep options beside the events.
    let mine = r#"{
  "hooks": {
    "disabled": [
      "mine"
    ],
    "Notification": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "say hello"
          }
        ]
      }
    ]
  },
  "ui": {"theme": "Ayu"}
}
"#;
    fs::write(&file, mine)?;
    apply(temp.path(), true)?;
    let read: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file)?)?;
    for event in EVENTS {
        let last = read["hooks"][event.name].as_array().unwrap().last();
        let group = last.unwrap();
        assert!(group.get("matcher").is_none(), "{}", event.name);
        // In milliseconds, and named so that Gemini does not show the whole command.
        assert_eq!(group["hooks"][0]["timeout"], 5000);
        assert_eq!(group["hooks"][0]["name"], "ruca-status");
    }
    assert_eq!(read["hooks"]["Notification"].as_array().unwrap().len(), 2);
    apply(temp.path(), false)?;
    assert_eq!(fs::read_to_string(&file)?, mine);
    // Gemini allows comments, which a rewrite could lose.
    let commented = "{\n  // mine\n}";
    fs::write(&file, commented)?;
    let problem = apply(temp.path(), true).unwrap_err().to_string();
    assert!(problem.contains("take its comments out"), "{problem}");
    assert_eq!(fs::read_to_string(&file)?, commented);
    Ok(())
}
