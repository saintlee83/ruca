use super::*;
use crate::right_sidebar::RowAsk;

#[test]
fn an_inherited_directory_is_checked_when_the_worker_starts() -> io::Result<()> {
    use std::fs;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let startup = root.join("initial");
    let reported = root.join("reported");
    fs::create_dir(&startup)?;
    fs::create_dir(&reported)?;
    let candidate = || StartDirectory::Inherit {
        startup: startup.clone(),
        reported: Some(reported.clone()),
    };
    let workspace = ruca_workspace::canonical_path(&root)?;
    assert_eq!(candidate().resolve(&workspace)?, reported);
    let launch = candidate();
    fs::remove_dir(&reported)?;
    assert_eq!(launch.resolve(&root)?, startup);
    let launch = candidate();
    fs::remove_dir(&startup)?;
    assert_eq!(launch.resolve(&workspace)?, root);
    Ok(())
}

#[cfg(unix)]
#[test]
fn explorer_uses_the_configured_arguments_in_the_literal_folder_and_active_strip() -> io::Result<()>
{
    use std::fs;
    let root = tempfile::tempdir()?;
    let (mut app, workspace) = window(root.path())?;
    let ctx = egui::Context::default();
    let folder = workspace.join("한글 'folder' $(touch unexpected)");
    fs::create_dir(&folder)?;
    fs::write(
        folder.join("probe.sh"),
        "printf 'actual-shell:<%s><%s>' \"$1\" \"$2\"\n",
    )?;
    app.settings.terminal_shell = "/bin/sh".to_owned();
    app.settings.shell_arguments = "-f probe.sh --sample 한글".to_owned();
    app.benches.get_mut(&workspace).unwrap().focus(2);
    assert!(app.active_group(&workspace));
    app.explorer_action(&ctx, &workspace, RowAsk::Terminal(folder.clone()));
    assert!(app.active_group(&workspace));
    assert!(matches!(
        app.benches[&workspace].front(),
        Some(Tab::Starting(_))
    ));
    finish(&mut app, 0);
    assert!(app.error.is_none(), "{:?}", app.error);
    let tabs = &app.benches[&workspace];
    assert_eq!(tabs.list.len(), 4);
    assert!(tabs.in_group(tabs.front));
    let Some(Tab::Terminal(split)) = tabs.front() else {
        panic!("expected an Explorer terminal")
    };
    let pane = split.focused();
    let id = pane.id();
    assert_eq!(pane.startup_cwd(), folder.canonicalize()?);
    assert_eq!(pane.reported_dir(), None);
    // A second shell inherits that folder even with no OSC 7 report.
    app.start_session(&ctx, workspace.clone(), vec![], Some((id, false)));
    finish(&mut app, 0);
    assert!(app.error.is_none(), "{:?}", app.error);
    let Some(Tab::Terminal(split)) = app.benches[&workspace].front() else {
        panic!("expected a split terminal")
    };
    assert_eq!(split.leaves().len(), 2);
    for terminal in split.leaves() {
        let session = app.sessions.open(terminal.id())?;
        session.wait_stopped(Instant::now() + Duration::from_secs(15))?;
        assert_eq!(terminal.startup_cwd(), folder.canonicalize()?);
        assert_eq!(session.info()?.exit_code, Some(0));
        let output = ruca_sessions::plain_transcript(&session.transcript()?);
        assert!(
            output.contains("actual-shell:<--sample><한글>"),
            "{output:?}"
        );
    }
    assert!(!workspace.join("unexpected").exists());
    let owners = app.terminal_owners();
    assert_eq!(owners.in_workspace(&app.sessions, &workspace)?.len(), 2);
    assert!(owners.in_workspace(&app.sessions, &folder)?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_setup_script_that_is_started_again_still_has_its_variables() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, workspace) = window(root.path())?;
    let ctx = egui::Context::default();
    std::fs::write(workspace.join("print.sh"), "printf '<%s>' \"$ROOT\"\n")?;
    let script = ["/bin/sh".into(), "print.sh".into()];
    let variables = vec![("ROOT".into(), "a 한글".into())];
    app.start_with_variables(&ctx, workspace.clone(), script.to_vec(), variables);
    // Restart gives the ended terminal's own command, and a new pane beside it has none.
    app.settings.terminal_shell = "/bin/sh".to_owned();
    app.settings.shell_arguments = "-e print.sh".to_owned();
    let mut last = None;
    let mut seen = vec![];
    for (again, printed) in [(true, "<a 한글>"), (true, "<a 한글>"), (false, "<>")] {
        if let Some((pane, argv)) = last {
            let argv = if again { argv } else { vec![] };
            app.start_session(&ctx, workspace.clone(), argv, Some((pane, false)));
        }
        finish(&mut app, 0);
        assert!(app.error.is_none(), "{:?}", app.error);
        let Some(Tab::Terminal(split)) = app.benches[&workspace].front() else {
            panic!("expected a terminal")
        };
        let mut panes = split.leaves().into_iter();
        let pane = panes.find(|pane| !seen.contains(&pane.id())).unwrap();
        seen.push(pane.id());
        let session = app.sessions.open(pane.id())?;
        session.wait_stopped(Instant::now() + Duration::from_secs(90))?;
        let output = ruca_sessions::plain_transcript(&session.transcript()?);
        assert_eq!(output.trim(), printed);
        last = Some((pane.id(), pane.restart_argv(&[])));
    }
    Ok(())
}

#[test]
fn explorer_reports_a_missing_configured_shell_without_creating_a_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, workspace) = window(root.path())?;
    let ctx = egui::Context::default();
    let folder = workspace.join("folder");
    std::fs::create_dir(&folder)?;
    app.settings.terminal_shell = root.path().join("not-a-program").display().to_string();
    // An old build would schedule a worker even after the missing shell.
    // Intercept that path to avoid running a user's default shell in the test.
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("next-test-shell"), Uuid::new_v4()));
    app.benches.get_mut(&workspace).unwrap().focus(2);
    app.explorer_action(&ctx, &workspace, RowAsk::Terminal(folder));
    assert!(
        app.error
            .as_deref()
            .is_some_and(|error| error.contains("Shell not found"))
    );
    assert!(app.session_starts.is_empty());
    let tabs = &app.benches[&workspace];
    assert_eq!((tabs.front, tabs.list.len()), (2, 3));
    assert!(app.sessions.list()?.is_empty());
    Ok(())
}
