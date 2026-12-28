use super::*;
use crate::login_path::tests::alone;
use ruca_sessions::chat::shell_env;

#[test]
fn a_shell_by_name_is_the_one_of_the_login_shell_s_path() -> io::Result<()> {
    let name = "workbench::terminal_launch::tests::named_shell::a_shell_by_name_is_the_one_of_the_login_shell_s_path";
    let Some(alone) = alone(name)? else {
        return Ok(());
    };
    let shell = alone.program("shell-bin/my-shell", "#!/bin/sh\necho \"this:$0:$1:\"\n")?;
    let (mut app, workspace) = window(&alone.root)?;
    alone.plant(&["my-shell", "theirs"])?;
    let ctx = egui::Context::default();
    app.settings.terminal_shell = "my-shell".into();
    app.settings.shell_arguments = "-l".into();

    // A tab that opens with the window waits for the shell, and the window does not.
    shell_env::read(|| {});
    app.start_session(&ctx, workspace.clone(), vec![], None);
    assert_eq!(app.error, None);
    assert_eq!(app.session_starts.len(), 1);
    alone.open_gate()?;
    finish(&mut app, 0);
    assert_eq!(app.error, None);
    let Some(Tab::Terminal(split)) = app.benches[&workspace].front() else {
        panic!("expected a terminal")
    };
    let session = app.sessions.open(split.focused().id())?;
    session.wait_stopped(Instant::now() + Duration::from_secs(90))?;
    let output = ruca_sessions::plain_transcript(&session.transcript()?);
    let this = format!("this:{}:-l:", shell.display());
    // The terminal can break a long line.
    let output = output.replace(['\r', '\n'], "");
    assert!(output.contains(&this), "{output:?}");

    // So does a setup script, which gets the PATH.
    std::fs::remove_file(alone.root.join("gate"))?;
    ruca_terminal::agents::set_search_path("/usr/bin:/bin".into());
    shell_env::read(|| {});
    let script = "command -v my-shell";
    app.start_script_terminal(&ctx, &workspace, &workspace, "Setup", script.into(), vec![]);
    alone.open_gate()?;
    finish(&mut app, 0);
    assert_eq!(app.error, None);
    let Some(Tab::Terminal(split)) = app.benches[&workspace].front() else {
        panic!("expected a terminal")
    };
    let session = app.sessions.open(split.focused().id())?;
    session.wait_stopped(Instant::now() + Duration::from_secs(90))?;
    let output = ruca_sessions::plain_transcript(&session.transcript()?);
    assert!(output.contains("my-shell"), "{output:?}");

    // One that is nowhere is said to be missing at once, and one of the project does not count.
    let tabs = app.benches[&workspace].list.len();
    for name in ["ruca-no-such-shell", "theirs"] {
        app.settings.terminal_shell = name.into();
        app.start_session(&ctx, workspace.clone(), vec![], None);
        finish(&mut app, 0);
        assert_eq!(app.error.take(), Some(format!("Shell not found: {name}")));
        assert_eq!(app.benches[&workspace].list.len(), tabs);
    }
    alone.nothing_planted_ran();
    Ok(())
}
