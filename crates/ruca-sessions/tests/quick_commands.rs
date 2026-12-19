use ruca_workspace::{ProjectKind, Store};
use serde_json::{Value, json};
use std::{fs, io, process::Command};

#[test]
fn exchange_reads_only_the_selected_scope_and_never_rewrites_desktop_state() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let repo = temp.path().join("repo");
    fs::create_dir(&repo)?;
    let root = repo.canonicalize()?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let source = profile.join("desktop.json");
    let entry = json!({"label":"Build","text":"Review\nthis","agent":true,"project":root,"append_enter":false});
    let original = serde_json::to_vec(
        &json!({"settings":{"quick_commands":["echo unrelated",entry]},"tabs":"private"}),
    )?;
    fs::write(&source, &original)?;
    let bin = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        cmd.env("RUCA_HOME", &profile);
        cmd
    };
    let import = || {
        let mut cmd = bin();
        cmd.args([
            "quick-import",
            "build",
            "--index",
            "2",
            "--agent",
            "codex",
            "--input",
        ])
        .arg(&source);
        cmd
    };
    assert!(!import().output()?.status.success());
    let row = import().arg("--repo").arg(&root).output()?;
    assert!(
        row.status.success(),
        "{}",
        String::from_utf8_lossy(&row.stderr)
    );
    let saved: Value = serde_json::from_slice(&row.stdout)?;
    assert_eq!(
        saved["terminalQuickCommands"][0]["command"]["agent"],
        "codex"
    );
    assert!(!saved.to_string().contains("unrelated"));
    let copy = temp.path().join("one.json");
    let export = || {
        bin()
            .args(["quick-export", "build", "--repo"])
            .arg(&root)
            .arg("--output")
            .arg(&copy)
            .output()
    };
    assert!(export()?.status.success());
    assert!(!export()?.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(copy)?)?,
        json!([entry])
    );
    let legacy = bin()
        .args(["quick-import", "greeting", "--input"])
        .arg(&source)
        .output()?;
    assert!(legacy.status.success());
    let row: Value = serde_json::from_slice(&legacy.stdout)?;
    assert_eq!(
        row["terminalQuickCommands"][0]["command"]["command"],
        "echo unrelated"
    );
    assert_eq!(fs::read(source)?, original);
    Ok(())
}
