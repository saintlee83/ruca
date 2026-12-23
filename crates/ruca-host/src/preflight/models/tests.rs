use super::*;

#[test]
fn selects_the_same_model_and_effort_identifiers_as_native_chat() {
    for (agent, options) in [
        (Agent::Codex, codex::MODELS),
        (Agent::Claude, CLAUDE_MODELS),
        (Agent::Gemini, GEMINI_MODELS),
    ] {
        let result = catalog(agent);
        assert_eq!(result["origin"], "unknown");
        assert_eq!(result["source"], "built-in");
        let models = result["models"].as_array().unwrap();
        assert_eq!(models.len(), options.len());
        assert!(!models.is_empty());
        for (row, &(id, name)) in models.iter().zip(options) {
            assert_eq!(row["id"], id);
            assert_eq!(row["label"], name);
            assert_eq!(row["isDefault"], false);
            assert!(row.get("defaultEffort").is_none());
            let expected = if agent == Agent::Codex {
                codex::efforts(Some(id))
            } else {
                &[]
            };
            let actual = row["efforts"].as_array().unwrap();
            assert_eq!(actual.len(), expected.len());
            for (choice, &(value, label)) in actual.iter().zip(expected) {
                assert_eq!(choice["value"], value);
                assert_eq!(choice["label"], label);
            }
        }
    }
    for unsupported in [Agent::OpenCode, Agent::OpenCode2] {
        let result = catalog(unsupported);
        assert_eq!(result["models"], json!([]));
        assert!(result.get("fetchedAt").is_none());
    }
}

#[test]
fn rejects_relative_and_wsl_search_roots_before_discovery() {
    for path in [
        "",
        ".",
        "bin",
        r"\\wsl.localhost\Debian\bin",
        r"\\wsl$\Ubuntu\bin",
        r"\\?\UNC\wsl.localhost\host\tools",
        "//wsl.localhost/Ubuntu/bin",
    ] {
        assert!(!native(Path::new(path)), "{path}");
    }
    assert!(!installed(Agent::Codex, OsStr::new("")));
    assert!(!installed(Agent::Claude, OsStr::new("relative-bin")));
}

#[cfg(unix)]
#[test]
fn installed_checks_only_the_exact_native_executable_without_running_it() -> std::io::Result<()> {
    use std::{fs, os::unix::fs::PermissionsExt};
    let temp = tempfile::tempdir()?;
    let bin = temp.path();
    let script = bin.join("codex");
    let marker = bin.join("ran");
    fs::write(
        &script,
        format!("#!/bin/sh\necho invoked > '{}'\n", marker.display()),
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o600))?;
    assert!(!installed(Agent::Codex, bin.as_os_str()));
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
    assert!(installed(Agent::Codex, bin.as_os_str()));
    assert!(!installed(Agent::Claude, bin.as_os_str()));
    assert!(!marker.exists());
    Ok(())
}
