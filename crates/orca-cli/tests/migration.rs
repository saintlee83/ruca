use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> (bool, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .current_dir(root)
        .env("RUCA_HOME", root.join("profile"))
        .args(["--json", "migration"])
        .args(args)
        .output()
        .unwrap();
    let result = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.success(), result)
}

#[test]
fn operator_can_verify_apply_retry_and_list_an_offline_capture() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    // SHA-256 of the canonical version-1 manifest, computed independently with Node.js.
    let manifest = json!({
        "createdAt":"2025-01-01T00:00:00Z","migrationId":"test-cli",
        "payload":{"folderWorkspaces":[],"projectGroups":[],"repositories":[]},
        "source":{"sshTargetGeneration":null,"sshTargetId":"source","targetLabel":"source"},
        "version":1,"manifestSha256":"0d904827c46283946358ae6bd639e3891f33c8efb3bf5f7b75a3ab54412bed64"
    });
    let stage = json!({"method":"orcad.migration.stageCatalog","params":{"manifest":manifest}});
    let commit = json!({"method":"orcad.migration.commitCatalog","params":{"manifest":manifest}});
    let path = root.join("capture");
    fs::write(&path, stage.to_string()).unwrap();
    assert!(!run(root, &["apply", "capture"]).0);
    assert!(!root.join("profile/projects.json").exists());
    let bytes = format!("{stage}\n{commit}\n");
    fs::write(&path, &bytes).unwrap();
    let (ok, verified) = run(root, &["verify", "capture"]);
    assert!(ok, "{verified}");
    assert!(!root.join("profile/projects.json").exists());
    let (ok, applied) = run(root, &["apply", "capture"]);
    assert!(ok, "{applied}");
    let receipt = &applied["result"]["migration"];
    assert_eq!(receipt, &verified["result"]["migration"]);
    assert_eq!(receipt["migrationId"], "test-cli");
    assert_eq!(run(root, &["apply", "capture"]), (true, applied.clone()));
    let (ok, list) = run(root, &["list"]);
    assert!(ok, "{list}");
    assert_eq!(&list["result"]["migrations"]["test-cli"], receipt);
    assert_eq!(fs::read_to_string(path).unwrap(), bytes);
}
