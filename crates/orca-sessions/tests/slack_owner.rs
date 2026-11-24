//! The owner CLI uses only an existing exact saved binding and validates it before seeking a token.
use std::{path::Path, process::Command};
#[test]
fn persisted_trigger_scope_and_revocation_precede_network() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str], ok: bool| {
        let out = Command::new(Path::new(env!("CARGO_BIN_EXE_ruca-session")))
            .current_dir(dir.path())
            .env("RUCA_HOME", dir.path().join("profile"))
            .env_remove("SLACK_BOT_TOKEN")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(if ok { out.stdout } else { out.stderr })
            .unwrap()
            .trim()
            .to_owned()
    };
    let bot = run(
        &[
            "bot",
            "register",
            "--name",
            "QA",
            "--purpose",
            "Test scope",
            "--provider",
            "claude",
        ],
        true,
    );
    run(
        &[
            "bot",
            "save-prompt",
            &bot,
            "--name",
            "work",
            "--prompt",
            "Saved work",
        ],
        true,
    );
    let create = |kind: &str, subject: Option<&str>| {
        let mut a = vec!["bot", "trigger", &bot, "--saved", "work", "--on", kind];
        if let Some(s) = subject {
            a.extend(["--subject", s]);
        }
        run(&a, true)
    };
    let bound = create("slack.message", Some("T001:C002:1770000000.000001"));
    let wide = create("slack.message", None);
    let other = create("linear.assigned", Some("T001:C002:1770000000.000001"));
    let item = create("slack.reaction", Some("T001:C002:1770000000.000001"));
    assert!(
        run(&["slack", "reply", &wide, "--text", "sample"], false)
            .contains("exact Slack trigger subject")
    );
    assert!(run(&["slack", "react", &other, "eyes"], false).contains("saved slack trigger"));
    assert!(
        run(&["slack", "reply", &item, "--text", "sample"], false).contains("saved slack trigger")
    );
    assert!(
        run(&["slack", "reply", &bound, "--text", "sample"], false).contains("Set SLACK_BOT_TOKEN")
    );
    assert!(run(&["slack", "react", &item, "eyes"], false).contains("Set SLACK_BOT_TOKEN"));
    run(&["bot", "disable", &bound], true);
    assert!(run(&["slack", "react", &bound, "eyes"], false).contains("disabled"));
}
