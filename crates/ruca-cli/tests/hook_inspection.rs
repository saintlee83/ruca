use serde_json::Value;
use std::{fs, path::Path, process::Command};
fn cli(root: &Path, args: &[&str]) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .current_dir(root)
        .env("RUCA_HOME", root.join("profile"))
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice::<Value>(&result.stdout).unwrap()["result"].clone()
}
#[test]
fn owner_hooks_inspect_a_registered_folder_without_importing_its_tab_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    cli(
        r,
        &["repo", "create", "--kind", "folder", "--path", "sample"],
    );
    fs::write(r.join("sample/orca.yaml"),"scripts: { setup: do-nothing }\ndefaultTabs: [{ title: ignored, command: secret-tab }]\nissueCommand: issue-private\n").unwrap();
    let query = |what| cli(r, &["repo", "settings", "--repo", "sample", what])["hooks"].clone();
    let read = query("hooks-read");
    assert_eq!(read["setupConfig"]["kind"], "setup");
    assert_eq!(read["setupTrust"]["scriptContent"], "do-nothing");
    let check = query("hooks-check");
    assert_eq!(check["hooks"]["scripts"]["setup"], "do-nothing");
    assert!(check["hooks"]["defaultTabs"].is_null());
    assert!(!format!("{read}{check}").contains("secret-tab"));
    assert!(!format!("{read}{check}").contains("issue-private"));
}
