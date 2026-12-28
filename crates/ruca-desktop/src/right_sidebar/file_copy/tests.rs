use super::*;
use crate::{Store, Tab, configure_style, sidebar::Prompt, tabs::Tabs};
use egui::{PointerButton, accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn window(root: &Path) -> io::Result<(Window, PathBuf)> {
    let dir = root.join("project");
    fs::create_dir_all(dir.join("target"))?;
    fs::write(dir.join("alpha.rs"), "alpha")?;
    fs::write(dir.join("beta.rs"), "beta")?;
    fs::write(dir.join("note.md"), "# Note")?;
    let store = Store::new(root.join("profile"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = true;
    app.settings.preview_tabs = true;
    app.settings.autosave = false;
    app.activity = super::super::Activity::Explorer;
    let path = app.workspace.clone().unwrap();
    app.benches.insert(path.clone(), Tabs::default());
    let mut h = Harness::builder()
        .with_size(vec2(1560., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(4);
    crate::tests::tree_read(&mut h);
    Ok((h, path))
}

fn click(h: &mut Window, label: &str, button: PointerButton, modifiers: Modifiers) {
    let pos = h
        .get_all_by_label(label)
        .find(|n| n.rect().left() > 1000.)
        .unwrap_or_else(|| panic!("tree row {label}"))
        .rect()
        .center();
    for pressed in [true, false] {
        let input = h.input_mut();
        input.modifiers = modifiers;
        input.events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button,
                modifiers,
                pressed,
            },
        ]);
        h.step();
    }
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(3);
}

fn context(h: &mut Window, name: &str) {
    click(h, name, PointerButton::Secondary, Modifiers::NONE);
}

fn select(h: &mut Window, name: &str) {
    click(h, name, PointerButton::Primary, Modifiers::COMMAND);
    assert!(h.state().search.tree_focused(&h.ctx));
}

fn copied(h: &Window) -> Option<&str> {
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        })
}

fn paste(h: &mut Window) {
    let event =
        egui_winit::clipboard::paste_event(&h.ctx, None, false).expect("focused file paste");
    h.input_mut().events.push(event);
    finish(h);
}

fn finish(h: &mut Window) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.step();
        if h.state().file_copy.pending.is_none() {
            break;
        }
        assert!(Instant::now() < until, "paste worker did not finish");
        std::thread::yield_now();
    }
    h.run_steps(3);
    h.state_mut().explorer.as_mut().unwrap().settle().unwrap();
    h.run_steps(1);
}

#[test]
fn explorer_file_menu_copies_in_row_order_and_pastes_into_a_folder() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    select(&mut h, "beta.rs");
    select(&mut h, "alpha.rs");
    context(&mut h, "beta.rs");
    h.get_by_label("Copy Paths");
    h.get_by_label("Copy Relative Paths");
    assert!(h.query_by_label("Download").is_none());
    h.get_by_role_and_label(Role::Button, "Copy").click();
    h.run_steps(3);
    assert_eq!(
        h.state().file_copy.native.files,
        [dir.join("alpha.rs"), dir.join("beta.rs")]
    );
    context(&mut h, "target");
    assert!(h.query_by_label("View File").is_none());
    assert_eq!(h.state().tree_selection, [PathBuf::from("target")]);
    h.get_by_label("Paste").click();
    finish(&mut h);
    assert_eq!(fs::read_to_string(dir.join("target/alpha.rs"))?, "alpha");
    assert_eq!(fs::read_to_string(dir.join("target/beta.rs"))?, "beta");
    assert_eq!(
        h.state().tree_selection,
        [
            PathBuf::from("target/alpha.rs"),
            PathBuf::from("target/beta.rs")
        ]
    );
    assert!(h.state().search.tree_focused(&h.ctx));
    paste(&mut h);
    assert_eq!(
        fs::read_to_string(dir.join("target/alpha copy.rs"))?,
        "alpha"
    );
    assert_eq!(fs::read_to_string(dir.join("target/beta copy.rs"))?, "beta");
    Ok(())
}

#[test]
fn explorer_native_keyboard_copy_paste_uses_the_tree_and_preserves_text_input() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    select(&mut h, "alpha.rs");
    let event = egui_winit::clipboard::copy_cut_event(
        &h.ctx,
        Key::C,
        Some(Key::C),
        Modifiers::COMMAND,
        false,
    )
    .unwrap();
    h.input_mut().events.push(event);
    h.run_steps(3);
    assert_eq!(h.state().file_copy.native.files, [dir.join("alpha.rs")]);
    paste(&mut h);
    assert_eq!(fs::read_to_string(dir.join("alpha copy.rs"))?, "alpha");
    click(&mut h, "note.md", PointerButton::Primary, Modifiers::NONE);
    h.get_by_role_and_label(Role::MultilineTextInput, "note.md")
        .click();
    h.run_steps(2);
    assert!(egui_winit::clipboard::paste_event(&h.ctx, None, false).is_none());
    h.input_mut().events.push(Event::Paste("plain text".into()));
    h.run_steps(3);
    assert!(
        h.state()
            .explorer
            .as_ref()
            .unwrap()
            .documents
            .iter()
            .any(|d| d.text.contains("plain text"))
    );
    assert!(!dir.join("alpha copy 2.rs").exists());
    assert!(!dir.join("note copy.md").exists());
    Ok(())
}

#[test]
fn a_paste_right_after_another_finds_the_folder_before_it_is_listed() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    select(&mut h, "alpha.rs");
    h.state_mut().copy_entries(&ctx, &["alpha.rs".into()])?;
    // As the first paste leaves it: picked in a folder that the tree does not show yet.
    fs::write(dir.join("target/alpha.rs"), "alpha")?;
    let app = h.state_mut();
    app.tree_anchor = Some("target/alpha.rs".into());
    app.explorer.as_mut().unwrap().reveal(Path::new("target/x"));
    app.paste_from_tree_menu(&ctx);
    assert!(h.state().file_copy.pasting());
    finish(&mut h);
    assert!(dir.join("target/alpha copy.rs").is_file());
    // One that is not there is no reason to paste somewhere else.
    let app = h.state_mut();
    app.tree_anchor = Some("target/gone".into());
    app.explorer.as_mut().unwrap().refresh();
    app.paste_from_tree_menu(&ctx);
    assert!(!h.state().file_copy.pasting());
    Ok(())
}

#[test]
fn explorer_path_shortcuts_use_highlighted_rows_and_replace_file_copy() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    select(&mut h, "beta.rs");
    select(&mut h, "alpha.rs");
    h.key_press_modifiers(Modifiers::COMMAND, Key::C);
    h.run_steps(2);
    assert!(h.state().file_copy.can_paste());
    for relative in [true, false] {
        let held = path_modifiers(relative);
        let event =
            egui_winit::clipboard::copy_cut_event(&h.ctx, Key::C, Some(Key::C), held, false)
                .unwrap_or(Event::Key {
                    key: Key::C,
                    physical_key: None,
                    modifiers: held,
                    pressed: true,
                    repeat: false,
                });
        h.input_mut().events.push(event);
        h.step();
        let expected = if relative {
            "alpha.rs\nbeta.rs".to_owned()
        } else {
            format!(
                "{}\n{}",
                dir.join("alpha.rs").display(),
                dir.join("beta.rs").display()
            )
        };
        assert_eq!(copied(&h), Some(expected.as_str()));
        assert!(!h.state().file_copy.can_paste());
        // A key that is still down when it is pressed again only repeats.
        h.input_mut().events.push(Event::Key {
            key: Key::C,
            physical_key: None,
            modifiers: held,
            pressed: false,
            repeat: false,
        });
        h.step();
    }
    Ok(())
}

#[test]
fn explorer_keyboard_paste_discards_an_outdated_native_file_reference() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    select(&mut h, "alpha.rs");
    h.key_press_modifiers(Modifiers::COMMAND, Key::C);
    h.run_steps(2);
    h.state_mut().file_copy.native.files = vec![dir.join("beta.rs")];
    paste(&mut h);
    assert!(!h.state().file_copy.can_paste());
    assert!(!dir.join("alpha copy.rs").exists());
    assert!(!dir.join("beta copy.rs").exists());
    Ok(())
}

#[test]
fn explorer_view_file_uses_preview_and_name_search_opens_a_permanent_tab() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    context(&mut h, "alpha.rs");
    h.get_by_label("View File").click();
    h.run_steps(4);
    assert_eq!(
        h.state().benches[&dir].preview.as_deref(),
        Some(Path::new("alpha.rs"))
    );
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::F);
    h.run_steps(3);
    h.input_mut().events.push(Event::Text("beta".into()));
    let until = Instant::now() + Duration::from_secs(10);
    // The unfiltered tree can already contain beta.rs. Wait until the
    // query is visible before opening a keyboard menu on the result.
    while h.query_by_label("Explorer background").is_some() || h.query_by_label("beta.rs").is_none()
    {
        h.step();
        assert!(Instant::now() < until, "Explorer name search");
    }
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(4);
    h.get_by_label("View File").click();
    h.run_steps(4);
    assert!(matches!(h.state().front_tab(),Some(Tab::File(path)) if path==Path::new("beta.rs")));
    assert_ne!(
        h.state().benches[&dir].preview.as_deref(),
        Some(Path::new("beta.rs"))
    );
    assert_eq!(h.state().explorer.as_ref().unwrap().documents.len(), 2);
    Ok(())
}

#[test]
fn explorer_background_paste_targets_the_new_workspace_and_clears_old_selection() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut h, first) = window(tmp.path())?;
    select(&mut h, "alpha.rs");
    h.input_mut().events.push(Event::Copy);
    h.run_steps(2);
    let other = tmp.path().join("second");
    fs::create_dir(&other)?;
    h.state_mut().benches.insert(other.clone(), Tabs::default());
    h.state_mut().select_workspace(other.clone());
    h.run_steps(4);
    assert!(h.state().tree_selection.is_empty());
    assert!(h.state().tree_anchor.is_none());
    h.get_by_label("Explorer background").click_secondary();
    h.run_steps(3);
    h.get_by_label("Paste").click();
    finish(&mut h);
    assert_eq!(fs::read_to_string(other.join("alpha.rs"))?, "alpha");
    assert!(!first.join("alpha copy.rs").exists());
    Ok(())
}

#[test]
fn explorer_pending_paste_cannot_displace_a_new_selection_or_another_workspace() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    select(&mut h, "alpha.rs");
    h.state_mut().copy_entries(&ctx, &["alpha.rs".into()])?;
    h.state_mut().paste_entries(&ctx, Path::new("target"))?;
    h.state_mut().tree_selection = vec!["beta.rs".into()];
    h.state_mut().tree_anchor = Some("beta.rs".into());
    finish(&mut h);
    assert_eq!(h.state().tree_selection, [PathBuf::from("beta.rs")]);
    h.state_mut().paste_entries(&ctx, Path::new("target"))?;
    let other = tmp.path().join("another");
    fs::create_dir(&other)?;
    h.state_mut().benches.insert(other.clone(), Tabs::default());
    h.state_mut().select_workspace(other.clone());
    finish(&mut h);
    assert!(h.state().tree_selection.is_empty());
    assert!(dir.join("target/alpha copy.rs").is_file());
    assert!(!other.join("alpha.rs").exists());
    Ok(())
}

#[test]
fn explorer_handles_pure_wayland_without_publishing_a_fake_text_path() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    let display = Id::new(("wayland-clipboard", h.ctx.viewport_id()));
    h.ctx.data_mut(|data| data.insert_temp(display, true));
    h.state_mut().file_copy.native.unavailable = true;
    select(&mut h, "alpha.rs");
    h.input_mut().events.push(Event::Copy);
    h.run_steps(2);
    assert!(h.state().file_copy.window_only.is_some());
    egui_winit::clipboard::capture_requested_text(&ctx, || None);
    assert!(h.state().file_copy.native.files.is_empty());
    assert_eq!(copied(&h), None);
    paste(&mut h);
    assert!(dir.join("alpha copy.rs").is_file());
    Ok(())
}

#[test]
fn explorer_escape_releases_the_anchor_before_a_later_copy_or_paste() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    select(&mut h, "alpha.rs");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().tree_anchor.is_none());
    h.input_mut().events.push(Event::Copy);
    h.run_steps(3);
    assert!(h.state().file_copy.native.files.is_empty());
    assert!(egui_winit::clipboard::paste_event(&h.ctx, None, false).is_none());
    assert!(!dir.join("alpha copy.rs").exists());
    Ok(())
}

#[test]
fn explorer_window_only_paste_rejects_text_and_expires_on_focus_loss() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    let display = Id::new(("wayland-clipboard", ctx.viewport_id()));
    ctx.data_mut(|data| data.insert_temp(display, true));
    h.state_mut().file_copy.native.unavailable = true;
    select(&mut h, "alpha.rs");
    for event in [
        Event::Paste("ordinary text".into()),
        Event::WindowFocused(false),
        Event::Cut,
    ] {
        h.state_mut().copy_entries(&ctx, &["alpha.rs".into()])?;
        assert!(h.state().file_copy.window_only.is_some());
        egui_winit::clipboard::capture_requested_text(&ctx, || None);
        h.input_mut().events.push(event);
        finish(&mut h);
        assert!(!dir.join("alpha copy.rs").exists());
        assert!(!h.state().file_copy.can_paste());
    }
    Ok(())
}

#[test]
fn explorer_folder_copy_cannot_be_pasted_before_the_manifest_is_ready() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    fs::write(dir.join("target/inside"), "original")?;
    let ctx = h.ctx.clone();
    h.state_mut().copy_entries(&ctx, &["target".into()])?;
    assert!(!h.state().file_copy.can_paste());
    assert!(h.state().file_copy.native.files.is_empty());
    h.state_mut().paste_entries(&ctx, Path::new(""))?;
    assert!(h.state().file_copy.pending.is_none());
    let until = Instant::now() + Duration::from_secs(10);
    while !h.state().file_copy.can_paste() {
        h.step();
        assert!(Instant::now() < until, "folder preparation stalled");
    }
    assert_eq!(h.state().file_copy.native.files, [dir.join("target")]);
    fs::write(dir.join("target/inside"), "changed after copy")?;
    h.state_mut().paste_entries(&ctx, Path::new(""))?;
    finish(&mut h);
    assert!(!dir.join("target copy").exists());
    Ok(())
}

#[test]
fn explorer_close_and_restart_are_deferred_during_an_active_paste() -> io::Result<()> {
    use crate::navigation::Navigation;
    use egui::{ViewportCommand, ViewportEvent, ViewportId};
    for restart in [false, true] {
        let tmp = tempfile::tempdir()?;
        let (mut h, dir) = window(tmp.path())?;
        let (release, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            (vec![], Ok(()))
        });
        h.state_mut().file_copy.pending = Some(Pending {
            workspace: dir,
            selection: vec![],
            anchor: None,
            importing: None,
            began: Instant::now(),
            told: false,
            worker,
        });
        if restart {
            h.state_mut().next = Some(Navigation::Restart);
        } else {
            h.input_mut()
                .viewports
                .entry(ViewportId::ROOT)
                .or_default()
                .events
                .push(ViewportEvent::Close);
        }
        h.step();
        let commands = &h.output().viewport_output[&ViewportId::ROOT].commands;
        if !restart {
            assert!(commands.contains(&ViewportCommand::CancelClose));
        }
        assert!(!commands.contains(&ViewportCommand::Close));
        assert!(matches!(
            h.state().next,
            Some(Navigation::Close | Navigation::Restart)
        ));
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while h.state().file_copy.pasting() {
            h.step();
            assert!(Instant::now() < until);
        }
        assert!(
            h.output().viewport_output[&ViewportId::ROOT]
                .commands
                .contains(&ViewportCommand::Close)
        );
        assert!(h.state().next.is_none());
    }
    Ok(())
}

#[test]
fn explorer_a_superseded_folder_scan_cannot_replace_the_new_clipboard() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    h.state_mut().copy_entries(&ctx, &["target".into()])?;
    assert!(h.state().file_copy.preparing.is_some());
    h.state_mut().file_copy.native.files = vec![dir.join("beta.rs")];
    let until = Instant::now() + Duration::from_secs(10);
    while h.state().file_copy.preparing.is_some() {
        h.step();
        assert!(Instant::now() < until);
    }
    assert_eq!(h.state().file_copy.native.files, [dir.join("beta.rs")]);
    assert!(!h.state().file_copy.can_paste());
    h.state_mut().copy_entries(&ctx, &["target".into()])?;
    h.state_mut().copy_entries(&ctx, &["alpha.rs".into()])?;
    h.run_steps(3);
    assert_eq!(h.state().file_copy.native.files, [dir.join("alpha.rs")]);
    Ok(())
}

#[test]
fn explorer_native_quit_and_drop_join_writes_including_rollback() -> io::Result<()> {
    for via_exit in [false, true] {
        for failure in [false, true] {
            let tmp = tempfile::tempdir()?;
            let (mut h, dir) = window(tmp.path())?;
            let ctx = h.ctx.clone();
            h.state_mut()
                .copy_entries(&ctx, &["alpha.rs".into(), "beta.rs".into()])?;
            if failure {
                // The first file will have been created when the second fails.
                fs::remove_file(dir.join("beta.rs"))?;
            }
            h.state_mut().paste_entries(&ctx, Path::new("target"))?;
            assert!(h.state().file_copy.pasting());
            if via_exit {
                eframe::App::on_exit(h.state_mut(), None);
                assert!(!h.state().file_copy.pasting());
            }
            drop(h);
            if failure {
                assert_eq!(fs::read_dir(dir.join("target"))?.count(), 0);
            } else {
                assert_eq!(fs::read_to_string(dir.join("target/alpha.rs"))?, "alpha");
                assert_eq!(fs::read_to_string(dir.join("target/beta.rs"))?, "beta");
            }
        }
    }
    Ok(())
}

#[test]
fn explorer_application_text_copy_supersedes_the_window_only_fallback() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, _) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    let display = Id::new(("wayland-clipboard", ctx.viewport_id()));
    ctx.data_mut(|data| data.insert_temp(display, true));
    h.state_mut().file_copy.native.unavailable = true;
    h.state_mut().copy_entries(&ctx, &["alpha.rs".into()])?;
    assert!(h.state().file_copy.window_only.is_some());
    egui_winit::clipboard::capture_requested_text(&ctx, || None);
    ctx.copy_text("a copied selection".to_owned());
    h.state_mut().file_copy.finish_frame(&ctx);
    assert!(!h.state().file_copy.can_paste());
    Ok(())
}

#[test]
fn explorer_wayland_existing_text_survives_copy_but_later_text_supersedes_it() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    let display = Id::new(("wayland-clipboard", ctx.viewport_id()));
    ctx.data_mut(|data| data.insert_temp(display, true));
    h.state_mut().file_copy.native.unavailable = true;
    select(&mut h, "alpha.rs");
    h.input_mut().events.push(Event::Copy);
    h.run_steps(2);
    // Simulate the native clipboard's pre-existing synthetic text.
    egui_winit::clipboard::capture_requested_text(&ctx, || Some("unchanged\r\n테스트".to_owned()));
    egui_winit::clipboard::capture_requested_text(&ctx, || panic!("unexpected second read"));
    for (old, expected) in [(true, true), (true, true), (false, false)] {
        let text = if old {
            "unchanged\r\n테스트"
        } else {
            "different"
        };
        let event = egui_winit::clipboard::paste_event(&ctx, Some(text.to_owned()), false).unwrap();
        h.input_mut().events.push(event);
        finish(&mut h);
        assert_eq!(h.state().file_copy.can_paste(), expected);
    }
    assert_eq!(fs::read_to_string(dir.join("alpha copy.rs"))?, "alpha");
    assert_eq!(fs::read_to_string(dir.join("alpha copy 2.rs"))?, "alpha");
    assert!(!dir.join("alpha copy 3.rs").exists());
    Ok(())
}

#[test]
fn explorer_wayland_cancelled_fingerprint_never_reads_the_clipboard() {
    use egui_winit::clipboard::{TextFingerprint, capture_requested_text};
    let ctx = Context::default();
    let stale = TextFingerprint::request(&ctx);
    let active = TextFingerprint::request(&ctx);
    capture_requested_text(&ctx, || Some("short".to_owned()));
    assert!(!stale.matches("short"));
    assert!(active.matches("short"));
    assert!(!active.matches("other"));
    assert!(!active.matches(""));
    drop(TextFingerprint::request(&ctx));
    capture_requested_text(&ctx, || panic!("cancelled read"));
}

#[test]
fn files_dropped_from_the_system_are_copied_in_off_the_ui_thread() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("alpha.rs"), "theirs")?;
    fs::write(outside.join("new.txt"), "new")?;
    let at = h
        .get_all_by_label("target")
        .find(|n| n.rect().left() > 1000.)
        .unwrap()
        .rect()
        .center();
    let drop = |h: &mut Window, names: &[&str]| {
        h.input_mut().events.push(Event::PointerMoved(at));
        h.step();
        h.input_mut().dropped_files = names
            .iter()
            .map(|name| egui::DroppedFile {
                path: Some(outside.join(name)),
                ..Default::default()
            })
            .collect();
        h.step();
        assert!(h.state().file_copy.pasting());
        finish(h);
    };
    drop(&mut h, &["alpha.rs", "new.txt"]);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("target/alpha.rs"))?, "theirs");
    assert_eq!(fs::read_to_string(dir.join("target/new.txt"))?, "new");
    assert_eq!(fs::read_to_string(dir.join("alpha.rs"))?, "alpha");
    fs::write(outside.join("alpha.rs"), "later")?;
    fs::write(outside.join("other.txt"), "other")?;
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().change_entry(Prompt::Rename {
        workspace,
        path: "alpha.rs".into(),
        name: "gamma.rs".into(),
    })?;
    // One that is refused leaves the steps of Undo alone. One that comes in beside it ends them.
    for (names, undo) in [(&["gone"][..], true), (&["other.txt", "gone"], false)] {
        drop(&mut h, names);
        assert!(h.state_mut().error.take().is_some(), "{names:?}");
        assert_eq!(h.state().tree_can_undo(), undo, "{names:?}");
    }
    assert_eq!(fs::read_to_string(dir.join("target/other.txt"))?, "other");
    // A name that is taken stays with what has it.
    drop(&mut h, &["alpha.rs"]);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("target/alpha.rs"))?, "theirs");
    let copy = fs::read_to_string(dir.join("target/alpha copy.rs"))?;
    assert_eq!(copy, "later");
    Ok(())
}

#[test]
fn a_folder_stays_while_dropped_files_are_copied_into_it() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let (done, wait) = std::sync::mpsc::channel::<()>();
    h.state_mut().file_copy.pending = Some(Pending {
        workspace: dir.clone(),
        selection: Default::default(),
        anchor: None,
        began: Instant::now() - 2 * SLOW,
        told: false,
        importing: Some("target/deep".into()),
        worker: std::thread::spawn(move || {
            let _ = wait.recv();
            (vec![], Ok(()))
        }),
    });
    let workspace = h.state().workspace.clone().unwrap();
    let rename = |path: &str, name: &str| Prompt::Rename {
        workspace: workspace.clone(),
        path: path.into(),
        name: name.into(),
    };
    let trash = Prompt::Trash {
        workspace: workspace.clone(),
        path: "target".into(),
    };
    let ctx = h.ctx.clone();
    let refused = [
        h.state_mut().change_entry(rename("target", "moved")),
        h.state_mut().throw_away(&ctx, trash),
    ];
    for refused in refused {
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("still being copied"), "{refused}");
    }
    assert!(dir.join("target").is_dir());
    h.state_mut().change_entry(rename("alpha.rs", "gamma.rs"))?;
    // A copy that takes long says so until it ends.
    h.run_steps(2);
    h.get_by_label("Copying files…");
    drop(done);
    finish(&mut h);
    assert!(h.query_by_label("Copying files…").is_none());
    h.state_mut().change_entry(rename("target", "moved"))?;
    assert!(dir.join("moved").is_dir());
    Ok(())
}

/// Files copied in the Finder, whose names it adds as text, and a key press for them.
fn copied_outside(h: &Window, files: &[PathBuf]) -> Option<Event> {
    image_paste::copy_files(&h.ctx, files);
    // Of several files the clipboard gives the first name only.
    let name = files[0].file_name().unwrap().to_string_lossy();
    egui_winit::clipboard::paste_event(&h.ctx, Some(name.into_owned()), false)
}

#[test]
fn files_copied_in_another_app_are_pasted_beside_what_is_there_and_stay_there() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let outside = tmp.path().join("outside");
    fs::create_dir_all(outside.join("kit 1"))?;
    fs::write(outside.join("alpha.rs"), "theirs")?;
    fs::write(outside.join("kit 1/in.txt"), "in")?;
    let files = ["alpha.rs", "kit 1"].map(|name| outside.join(name));
    select(&mut h, "alpha.rs");
    for (file, folder) in [
        ("alpha copy.rs", "kit 1"),
        ("alpha copy 2.rs", "kit 1 copy"),
    ] {
        let event = copied_outside(&h, &files);
        assert_eq!(event, Some(Event::Paste(String::new())));
        h.input_mut().events.push(event.unwrap());
        h.step();
        assert!(h.state().file_copy.pasting());
        finish(&mut h);
        assert_eq!(h.state().error, None);
        assert_eq!(fs::read_to_string(dir.join(file))?, "theirs");
        assert_eq!(fs::read_to_string(dir.join(folder).join("in.txt"))?, "in");
        let picked = [file, folder].map(PathBuf::from);
        assert_eq!(h.state().tree_selection, picked);
        // Beside the picked file, not in the folder that was pasted too.
        h.state_mut().tree_anchor = Some("alpha.rs".into());
        h.run_steps(2);
    }
    assert_eq!(fs::read_to_string(dir.join("alpha.rs"))?, "alpha");
    assert!(files.iter().all(|file| file.exists()));
    let held = egui_winit::clipboard::paste_event(&h.ctx, Some("alpha.rs".into()), true);
    assert_eq!(held, None, "a held key pastes once");

    // One that is gone is named, and the others still come.
    let gone = ["gone.txt", "lost.txt"].map(|name| outside.join(name));
    let event = copied_outside(&h, &[&gone[..], &files[..1]].concat());
    h.input_mut().events.push(event.unwrap());
    finish(&mut h);
    let error = h.state().error.clone().unwrap_or_default();
    assert!(
        error.contains("gone.txt") && error.contains("1 more item was not"),
        "{error}"
    );
    assert!(dir.join("alpha copy 3.rs").exists());

    // The field of a rename has the keyboard, so the name is typed there.
    h.state_mut().renaming_entry = Some(("beta.rs".into(), "beta.rs".into()));
    h.run_steps(3);
    let event = copied_outside(&h, &files).unwrap();
    assert_eq!(event, Event::Paste("alpha.rs".into()));
    h.input_mut().events.push(event);
    h.run_steps(2);
    assert!(!h.state().file_copy.pasting());
    Ok(())
}

#[test]
fn a_paste_takes_what_was_copied_last_here_or_in_another_app() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, dir) = window(tmp.path())?;
    let ctx = h.ctx.clone();
    let theirs = [tmp.path().join("theirs.txt")];
    fs::write(&theirs[0], "theirs")?;
    h.state_mut().copy_entries(&ctx, &["alpha.rs".into()])?;
    select(&mut h, "beta.rs");
    // What Ruca copied itself is on the clipboard as files too.
    image_paste::copy_files(&ctx, &[dir.join("alpha.rs")]);
    paste(&mut h);
    assert!(dir.join("alpha copy.rs").exists());
    h.state_mut().tree_anchor = Some("beta.rs".into());
    h.run_steps(2);
    h.state_mut().file_copy.native.files.clear();
    let event = copied_outside(&h, &theirs).unwrap();
    h.input_mut().events.push(event);
    finish(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("theirs.txt"))?, "theirs");
    assert!(!dir.join("alpha copy 2.rs").exists());
    assert!(!h.state().file_copy.can_paste(), "its own copy is over");

    // The menu reads the clipboard as Paste is chosen.
    context(&mut h, "target");
    h.get_by_label("Paste").click();
    finish(&mut h);
    assert!(dir.join("target/theirs.txt").exists());
    image_paste::copy_files(&ctx, &[]);
    context(&mut h, "target");
    h.get_by_label("Paste").click();
    h.run_steps(3);
    assert!(!h.state().file_copy.pasting() && h.state().error.is_none());
    h.get_by_label("There are no copied files to paste");

    // Where the clipboard could not take Ruca's own copy, older files there do not replace it.
    let display = Id::new(("wayland-clipboard", ctx.viewport_id()));
    ctx.data_mut(|data| data.insert_temp(display, true));
    h.state_mut().file_copy.native.unavailable = true;
    h.state_mut().copy_entries(&ctx, &["note.md".into()])?;
    let old = "/away/theirs.txt";
    egui_winit::clipboard::capture_requested_text(&ctx, || Some(old.into()));
    image_paste::copy_files(&ctx, &theirs);
    for (text, name) in [(old, "note copy.md"), ("/away/new.txt", "theirs copy.txt")] {
        h.state_mut().tree_anchor = Some("beta.rs".into());
        select(&mut h, "beta.rs");
        let event = egui_winit::clipboard::paste_event(&ctx, Some(text.into()), false);
        h.input_mut().events.push(event.unwrap());
        finish(&mut h);
        assert!(dir.join(name).exists(), "{name}");
    }
    assert!(!dir.join("note copy 2.md").exists());
    assert!(!dir.join("theirs copy 2.txt").exists());
    Ok(())
}

#[test]
fn a_paste_never_waits_for_itself_while_another_thread_asks_for_a_frame() {
    let ctx = Context::default();
    let tree = Id::new("tree");
    let _ = ctx.run(Default::default(), |ctx| {
        ctx.memory_mut(|m| m.request_focus(tree));
        let key = target(ctx);
        ctx.data_mut(|d| d.insert_temp(key, (0_u64, tree, Own::Files)));
    });
    std::thread::scope(|s| {
        let other = s.spawn(|| (0..100_000).for_each(|_| ctx.request_repaint()));
        while !other.is_finished() {
            armed(&ctx);
        }
    });
}

#[cfg(unix)]
#[test]
fn quitting_waits_for_a_copy_unless_its_disk_does_not_answer() -> io::Result<()> {
    use crate::reach::tests::{Away, profile, quickly};
    let root = tempfile::tempdir()?;
    profile(root.path(), &["alpha"], "alpha")?;
    let workspace = root.path().join("alpha");
    let copying = |work: Box<dyn FnOnce() + Send>| {
        let mut copy = FileCopy::default();
        copy.pending = Some(Pending {
            workspace: workspace.clone(),
            selection: vec![],
            anchor: None,
            importing: None,
            began: Instant::now(),
            told: false,
            worker: std::thread::spawn(move || {
                work();
                (vec![], Ok(()))
            }),
        });
        copy
    };
    let copied = root.path().join("copied");
    let target = copied.clone();
    let mut slow = copying(Box::new(move || {
        std::thread::sleep(crate::reach::LIMIT + Duration::from_secs(1));
        fs::write(target, "").unwrap();
    }));
    slow.finish_writes();
    assert!(copied.exists());

    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (go_on, waits) = std::sync::mpsc::channel::<()>();
    let mut ending = copying(Box::new(move || _ = wait.recv()));
    let asked = copying(Box::new(move || _ = waits.recv()));
    quickly(|| {
        let app = Desktop::new(Store::new(root.path().join("state")))?;
        let mut h = Harness::builder().build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        let away = Away::new(&workspace)?;
        ending.finish_writes();
        h.state_mut().workspace = Some(workspace.clone());
        h.state_mut().file_copy = asked;
        let mut waits = || {
            h.state_mut().next = Some(crate::Navigation::Quit);
            h.run_steps(3);
            h.state_mut().next.take().is_some()
        };
        assert!(!waits(), "nothing goes on there");
        away.end()?;
        while ruca_workspace::reach::silent(&workspace) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(waits());
        drop((go, go_on));
        Ok(())
    })
}
