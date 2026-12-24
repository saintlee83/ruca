//! Exercise the strip, launch job and actual keyboard events. Only the
//! worker is substituted, with a session record in the disposable profile.
use super::*;
use egui::{Event, Id, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};

fn layout(root: &Path, down: bool, chat: bool) -> io::Result<(SplitWindow, PathBuf)> {
    let (mut app, path) = window(root)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.autosave = false;
    app.settings.terminal_first = false;
    let mut tabs = Tabs::default();
    for file in ["left.rs", "right.rs"] {
        std::fs::write(path.join(file), "")?;
        app.explorer.as_mut().unwrap().preview(file.into())?;
        tabs.reveal(Tab::File(file.into()));
    }
    tabs.move_to_group(1, true, down, false);
    if chat {
        tabs.insert_in_group(Tab::new_chat(), true, None);
    }
    app.benches.insert(path.clone(), tabs);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    if !chat {
        click_editor(&mut h, "right.rs");
    }
    Ok((h, path))
}

fn click_editor(h: &mut SplitWindow, file: &str) {
    h.get_by_role_and_label(Role::MultilineTextInput, file)
        .click();
    h.run_steps(3);
    assert!(
        h.get_by_role_and_label(Role::MultilineTextInput, file)
            .is_focused()
    );
}

fn type_text(h: &mut SplitWindow, text: &str) {
    h.input_mut().events.push(Event::Text(text.to_owned()));
    h.run_steps(2);
}

fn new_shell(h: &mut SplitWindow, path: &Path, menu: bool) -> io::Result<Id> {
    let shell = terminal(h.state(), path)?;
    let input = shell.input_id();
    h.ctx
        .data_mut(|d| d.insert_temp(Id::new("next-test-shell"), shell.id()));
    if menu {
        let down = h.state().benches[path].group.as_ref().unwrap().down;
        h.get_all_by_label("New tab")
            .max_by(|a, b| {
                if down {
                    a.rect().top().total_cmp(&b.rect().top())
                } else {
                    a.rect().left().total_cmp(&b.rect().left())
                }
            })
            .unwrap()
            .click();
        h.run_steps(3);
        assert_eq!(h.state().plus_target, Some((path.to_owned(), true)));
        h.get_by_label("New Terminal").click();
    } else {
        h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    }
    h.run_steps(2);
    finish(h.state_mut(), 0);
    h.run_steps(4);
    let tabs = &h.state().benches[path];
    assert!(tabs.in_group(tabs.front));
    assert!(tabs.front().unwrap().has_session(shell.id()));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    Ok(input)
}

#[test]
fn terminal_close_returns_to_the_same_source_cursor() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), false, false)?;
    type_text(&mut h, "abc");
    press(&mut h, Modifiers::NONE, Key::ArrowLeft);
    let input = h.ctx.memory(|m| m.focused()).unwrap();
    new_shell(&mut h, &path, false)?;
    press(&mut h, Modifiers::COMMAND, Key::W);
    assert_eq!(h.state().front_tab().unwrap().key(), "file:right.rs");
    type_text(&mut h, "한");
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[1].text,
        "ab한c"
    );
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    Ok(())
}

#[test]
fn closing_a_shell_from_the_plus_menu_returns_to_the_current_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), true, true)?;
    let Tab::Draft(id) = *h.state().front_tab().unwrap() else {
        unreachable!()
    };
    type_text(&mut h, "first");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&id].composer(),
        "first"
    );
    let input = h.ctx.memory(|m| m.focused()).unwrap();
    new_shell(&mut h, &path, true)?;
    press(&mut h, Modifiers::COMMAND, Key::W);
    assert!(matches!(h.state().front_tab(),Some(Tab::Draft(now)) if *now==id));
    type_text(&mut h, " second");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&id].composer(),
        "first second"
    );
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    Ok(())
}

#[test]
fn opening_from_an_inactive_plus_returns_to_that_group_after_confirmation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), true, false)?;
    click_editor(&mut h, "left.rs");
    type_text(&mut h, "left");
    new_shell(&mut h, &path, true)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.pin(tabs.front);
    h.run_steps(3);
    press(&mut h, Modifiers::COMMAND, Key::W);
    h.get_by_label("Close pinned tab?");
    assert!(matches!(h.state().front_tab(), Some(Tab::Terminal(_))));
    type_text(&mut h, "not for a document");
    let y = h.get_by_label("Cancel").rect().center().y;
    h.get_all_by_label("Close")
        .find(|button| (button.rect().center().y - y).abs() < 2.)
        .expect("the close confirmation beside Cancel")
        .click();
    h.run_steps(5);
    type_text(&mut h, "right");
    let docs = &h.state().explorer.as_ref().unwrap().documents;
    assert_eq!(docs[0].text, "left");
    assert_eq!(docs[1].text, "right");
    Ok(())
}

#[test]
fn background_close_does_not_redirect_typing_to_its_successor() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), false, false)?;
    new_shell(&mut h, &path, false)?;
    let at = h.state().benches[&path].front;
    click_editor(&mut h, "left.rs");
    type_text(&mut h, "one");
    h.state_mut().close_or_ask(&path, at);
    h.run_steps(4);
    type_text(&mut h, " two");
    let docs = &h.state().explorer.as_ref().unwrap().documents;
    assert_eq!(docs[0].text, "one two");
    assert!(docs[1].text.is_empty());
    assert_eq!(h.state().front_tab().unwrap().key(), "file:left.rs");
    Ok(())
}

#[test]
fn a_busy_terminal_only_yields_input_after_accepting_the_stop() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), false, false)?;
    type_text(&mut h, "before");
    let input = new_shell(&mut h, &path, false)?;
    let at = h.state().benches[&path].front;
    pretend_active(&mut h, 0, false);
    h.state_mut().close_or_ask(&path, at);
    h.run_steps(4);
    h.get_by_label("Stop the running command?");
    type_text(&mut h, "ignored");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    pretend_active(&mut h, 0, false);
    h.state_mut().close_or_ask(&path, at);
    h.run_steps(4);
    h.get_by_label("Stop and close").click();
    h.run_steps(4);
    type_text(&mut h, " after");
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[1].text,
        "before after"
    );
    Ok(())
}

#[test]
fn a_different_split_selected_before_redraw_keeps_the_keyboard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), false, false)?;
    new_shell(&mut h, &path, false)?;
    let at = h.state().benches[&path].front;
    h.state_mut().close_or_ask(&path, at);
    h.step();
    assert_eq!(h.state().front_tab().unwrap().key(), "file:right.rs");
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.focus(0);
    let left = tabs.editor_id(&path, Path::new("left.rs")).with("source");
    h.ctx.memory_mut(|m| m.request_focus(left));
    type_text(&mut h, "left");
    let docs = &h.state().explorer.as_ref().unwrap().documents;
    assert_eq!(docs[0].text, "left");
    assert!(docs[1].text.is_empty());
    Ok(())
}

#[test]
fn the_close_button_returns_to_the_draft_even_after_a_split_collapses() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), false, true)?;
    let Tab::Draft(id) = *h.state().front_tab().unwrap() else {
        unreachable!()
    };
    type_text(&mut h, "one");
    new_shell(&mut h, &path, false)?;
    h.get_by_label("Close left.rs").click();
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert!(tabs.group.is_none());
    h.get_by_label(&format!("Close {}", tabs.title(tabs.front)))
        .click();
    h.run_steps(3);
    type_text(&mut h, " two");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&id].composer(),
        "one two"
    );
    Ok(())
}

#[test]
fn a_palette_opened_while_the_successor_mounts_keeps_input() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), false, false)?;
    new_shell(&mut h, &path, false)?;
    let at = h.state().benches[&path].front;
    h.state_mut().close_or_ask(&path, at);
    h.step();
    assert_eq!(h.state().front_tab().unwrap().key(), "file:right.rs");
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::JumpPalette);
    h.run_steps(4);
    type_text(&mut h, "project");
    assert_eq!(h.state().palette.as_deref(), Some("project"));
    assert!(
        h.state().explorer.as_ref().unwrap().documents[1]
            .text
            .is_empty()
    );
    Ok(())
}

#[test]
fn closing_before_launch_finishes_returns_input_without_reviving_the_slot() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = layout(root.path(), false, false)?;
    type_text(&mut h, "before");
    let tx = request(h.state_mut(), &path, true);
    h.run_steps(4);
    assert!(matches!(h.state().front_tab(), Some(Tab::Starting(_))));
    press(&mut h, Modifiers::COMMAND, Key::W);
    assert!(tx.send(Ok(terminal(h.state(), &path)?)).is_ok());
    finish(h.state_mut(), 0);
    h.run_steps(3);
    assert_eq!(h.state().front_tab().unwrap().key(), "file:right.rs");
    type_text(&mut h, " after");
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[1].text,
        "before after"
    );
    Ok(())
}

/// Both a shell that waits at its prompt and one that runs something quiet print nothing.
#[cfg(unix)]
#[test]
fn only_a_quiet_command_asks_before_its_pane_closes() -> io::Result<()> {
    struct Stop(ruca_sessions::Session);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let mut started = Vec::new();
    let mut tabs = Tabs::default();
    for script in ["echo ready; read -r _", "echo ready; sleep 600; :"] {
        let argv = ["/bin/sh", "-c", script].map(std::ffi::OsString::from);
        let session = app
            .sessions
            .start(&path, &argv, &std::env::current_exe()?)?;
        started.push(Stop(app.sessions.open(session.id())?));
        tabs.insert_in_group(
            Tab::Terminal(Split::Leaf(Terminal::attach(session)?)),
            false,
            None,
        );
    }
    app.benches.insert(path.clone(), tabs);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !started[1].0.inspect_process(true)?.has_child_processes {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200., 700.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    for (session, asks) in [(1, true), (0, false)] {
        let id = started[session].0.id();
        let index = h.state().benches[&path]
            .list
            .iter()
            .position(|tab| tab.has_session(id))
            .unwrap();
        h.state_mut().close_or_ask(&path, index);
        h.run_steps(4);
        let asked = h.query_by_label("Stop the running command?").is_some();
        assert_eq!(asked, asks);
        assert_eq!(
            h.state().benches[&path]
                .list
                .iter()
                .any(|tab| tab.has_session(id)),
            asks
        );
        if asks {
            h.get_by_label("Cancel").click();
            h.run_steps(4);
        }
    }
    Ok(())
}

#[test]
fn a_pane_that_runs_again_keeps_the_name_it_was_given() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let mut old = terminal(&app, &path)?;
    old.name = Some("Dev server".into());
    let pane = old.id();
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Terminal(Split::Leaf(old))], 0),
    );
    let fresh = terminal(&app, &path)?;
    let id = fresh.id();
    let job = Job::start(&egui::Context::default(), move || Ok(fresh));
    app.queue_terminal(path.clone(), Some((pane, false)), false, None, job);
    app.session_starts[0].replaces = true;
    finish(&mut app, 0);
    let tabs = &app.benches[&path];
    assert!(tabs.list[0].has_session(id) && !tabs.list[0].has_session(pane));
    assert_eq!(tabs.title(0), "Dev server");
    Ok(())
}
