//! Exercise the same detached terminal worker used by the desktop. The
//! stand-ins only inspect their own color flags and never start a provider.
#![cfg(unix)]

use ruca_sessions::{State, Store, Uuid};
use ruca_terminal::{Color, Parser};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[test]
fn managed_terminals_isolate_parent_log_preferences_and_keep_startup_overrides() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let profile = root.join("profile");
    let store = Store::at(&profile).unwrap();
    ruca_sessions::agent_report::set_plugin(&profile, true).unwrap();
    for name in ["login-shell", "codex", "claude"] {
        let file = root.join(name);
        fs::write(
            &file,
            r#"#!/bin/sh
test -t 0 && test -t 1 && test -t 2 || exit 21
test "$TERM" = xterm-256color && test "$COLORTERM" = truecolor || exit 22
if test "${NO_COLOR+x}" = x || test "$FORCE_COLOR" = 0 || test "$CLICOLOR" = 0 || test "${CODEX_CI+x}" = x; then
    printf 'plain'
    exit 0
fi
test "$TERM_PROGRAM" = Ruca && test -n "$TERM_PROGRAM_VERSION" || exit 23
test "$OPENCODE_TUI_CONFIG" = "$RUCA_HOME/agent-hooks/opencode-tui.json" || exit 24
printf '\033[38;2;12;34;56mA\033[38;5;141mB\033[0m|%s|%s' "$FORCE_COLOR" "$CLICOLOR"
"#,
        )
        .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let launch = |name: &str, force: &str, cli: &str, override_after_launch: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        command
            .env("HOME", root)
            .env("RUCA_HOME", &profile)
            .env("SHELL", root.join("login-shell"))
            .env("NO_COLOR", "1")
            .env("CODEX_CI", "1")
            .env("FORCE_COLOR", force)
            .env("CLICOLOR", cli)
            .env("TERM", "dumb")
            .env("TERM_PROGRAM", "parent")
            .env_remove("TERM_PROGRAM_VERSION")
            .args(["start", "--cwd"])
            .arg(root);
        if name != "login-shell" {
            command.arg("--");
            if override_after_launch {
                command.args(["/usr/bin/env", "NO_COLOR=1"]);
            }
            command.arg(root.join(name));
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let id: Uuid = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let session = store.open(id).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while session.info().unwrap().state == State::Running {
            assert!(Instant::now() < deadline, "PTY fixture timed out");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(session.info().unwrap().exit_code, Some(0));
        let mut parser = Parser::default();
        parser.process(&session.screen().unwrap().bytes);
        parser
    };
    for name in ["login-shell", "codex", "claude"] {
        let parser = launch(name, "0", "0", false);
        let screen = parser.screen();
        assert_eq!(screen.contents(), "AB||", "{name}");
        assert_eq!(screen.cell(0, 0).unwrap().fgcolor(), Color::Rgb(12, 34, 56));
        assert_eq!(screen.cell(0, 1).unwrap().fgcolor(), Color::Idx(141));
        assert_eq!(screen.cell(0, 2).unwrap().fgcolor(), Color::Default);
    }
    assert_eq!(
        launch("codex", "3", "1", false).screen().contents(),
        "AB|3|1"
    );
    assert_eq!(
        launch("claude", "3", "1", true).screen().contents(),
        "plain"
    );
}
