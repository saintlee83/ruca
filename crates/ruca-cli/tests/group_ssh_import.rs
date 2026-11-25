use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
fn call(profile: &Path, request: &Value) -> Output {
    let mut p = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .env("RUCA_HOME", profile)
        .args(["--json", "project", "group", "import", "--request-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    p.stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(request).unwrap())
        .unwrap();
    p.wait_with_output().unwrap()
}
fn list(profile: &Path, args: &[&str]) -> Value {
    let o = Command::new(env!("CARGO_BIN_EXE_ruca"))
        .env("RUCA_HOME", profile)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success());
    serde_json::from_slice::<Value>(&o.stdout).unwrap()["result"].clone()
}
#[test]
fn receiver_rescans_literal_selections_and_commits_all_or_none() {
    let t = tempfile::tempdir().unwrap();
    let profile = t.path().join("home");
    let root = t.path().join("projects QA");
    fs::create_dir(&root).unwrap();
    for name in ["wide name", "한글's", "ignored"] {
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .arg(root.join(name))
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
    let request = |paths: Value, mode: &str| json!({"parentPath":root,"projectPaths":paths,"mode":mode,"groupName":""});
    for req in [
        request(json!(["wide name", "ignored"]), "group"),
        request(json!(["../outside"]), "group"),
        request(json!([]), "group"),
        request(json!(["wide name"]), "other"),
        json!({"parentPath":"relative","projectPaths":["wide name"],"mode":"separate"}),
        json!({"parentPath":root,"projectPaths":["wide name"],"mode":"separate","command":"invalid"}),
    ] {
        assert!(!call(&profile, &req).status.success());
    }
    assert!(
        list(&profile, &["project", "group", "list"])["groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("wide name"), root.join("alias")).unwrap();
        assert!(
            !call(&profile, &request(json!(["alias"]), "group"))
                .status
                .success()
        );
    }
    let req = request(
        json!(["wide name", root.join("한글's"), "wide name"]),
        "group",
    );
    for _ in 0..2 {
        let o = call(&profile, &req);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(
            serde_json::from_slice::<Value>(&o.stdout).unwrap()["result"]["projects"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    let groups = list(&profile, &["project", "group", "list"]);
    assert_eq!(groups["groups"].as_array().unwrap().len(), 1);
    assert_eq!(groups["groups"][0]["name"], "projects QA");
    assert_eq!(groups["groups"][0]["projects"].as_array().unwrap().len(), 2);
    assert!(
        call(&profile, &request(json!(["wide name"]), "separate"))
            .status
            .success()
    );
    assert_eq!(groups, list(&profile, &["project", "group", "list"]));
}
