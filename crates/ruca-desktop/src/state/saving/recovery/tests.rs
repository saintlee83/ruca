use super::*;
use crate::{
    state::{QuickCommand, SavedTab, SavedTabs},
    tests::window,
};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::fs;

fn archived(profile: &Path) -> io::Result<Vec<Vec<u8>>> {
    let mut values = vec![];
    for entry in fs::read_dir(profile)? {
        let file = entry?;
        if file
            .file_name()
            .to_string_lossy()
            .starts_with("desktop.unreadable-")
        {
            values.push(fs::read(file.path())?);
        }
    }
    Ok(values)
}

fn copy_with_tabs() -> Saved {
    let mut state = Saved {
        page: Page::Settings,
        ..Default::default()
    };
    state.settings.terminal_font_size = 18.;
    state.settings.remember_chat_text = true;
    state.settings.quick_commands.push(QuickCommand {
        text: "cargo check".into(),
        ..Default::default()
    });
    let tabs = SavedTabs {
        tabs: vec![SavedTab::Chat, SavedTab::File("notes.md".into())],
        front: 1,
        group: vec!["file:notes.md".into()],
        ..Default::default()
    };
    state.workspaces.insert("project".to_owned(), tabs);
    state
}

#[test]
fn recovery_verifies_the_original_and_keeps_its_bytes_before_replacing_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let broken = b"{\xff partial";
    fs::write(dir.join(FILE), broken)?;
    fs::write(dir.join("projects.json"), b"project registrations")?;
    save_copy(dir, copy_with_tabs(), None)?;
    let stamp = backup_version(dir)?.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dir.join(BACKUP))?.permissions().mode() & 0o077,
            0
        );
    }
    repair(dir, version(broken), Repair::Backup(stamp))?;
    let (saved, locked) = Saved::load(dir);
    assert!(!locked);
    assert_eq!(saved.settings.terminal_font_size, 18.);
    assert_eq!(saved.settings.quick_commands[0].text, "cargo check");
    assert!(!saved.settings.remember_chat_text);
    assert_eq!(saved.page, Page::Workbench);
    assert!(saved.workspaces["project"] == copy_with_tabs().workspaces["project"]);
    assert_eq!(archived(dir)?, [broken.to_vec()]);
    assert_eq!(
        fs::read(dir.join("projects.json"))?,
        b"project registrations"
    );
    assert!(repair(dir, version(broken), Repair::Fresh).is_err());
    assert_eq!(archived(dir)?.len(), 1);
    Ok(())
}

#[test]
fn recovery_never_replaces_a_file_or_backup_changed_during_review() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    fs::write(dir.join(FILE), b"bad")?;
    save_copy(dir, Saved::default(), None)?;
    let first = backup_version(dir)?.unwrap();
    assert!(save_copy(dir, copy_with_tabs(), None).is_err());
    save_copy(dir, copy_with_tabs(), Some(first))?;
    assert!(save_copy(dir, Saved::default(), Some(first)).is_err());
    assert!(repair(dir, version(b"bad"), Repair::Backup(first)).is_err());
    assert_eq!(fs::read(dir.join(FILE))?, b"bad");
    fs::write(dir.join(FILE), b"new")?;
    assert!(repair(dir, version(b"bad"), Repair::Fresh).is_err());
    assert_eq!(fs::read(dir.join(FILE))?, b"new");
    assert!(archived(dir)?.is_empty());
    let guard = lock(dir)?;
    assert!(repair(dir, version(b"new"), Repair::Fresh).is_err());
    assert!(archived(dir)?.is_empty());
    drop(guard);
    repair(dir, version(b"new"), Repair::Fresh)?;
    assert_eq!(archived(dir)?, [b"new".to_vec()]);
    assert!(Saved::load(dir) == (Saved::default(), false));
    Ok(())
}

#[test]
fn recovery_rejects_invalid_or_linked_inputs_and_preserves_unknown_files() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    fs::write(dir.join(FILE), b"bad")?;
    fs::write(dir.join(BACKUP), b"unrelated")?;
    assert!(save_copy(dir, Saved::default(), None).is_err());
    assert_eq!(fs::read(dir.join(BACKUP))?, b"unrelated");
    fs::remove_file(dir.join(BACKUP))?;
    fs::hard_link(dir.join(FILE), dir.join(BACKUP))?;
    assert!(repair(dir, version(b"bad"), Repair::Fresh).is_err());
    fs::remove_file(dir.join(BACKUP))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        fs::rename(dir.join(FILE), dir.join("elsewhere"))?;
        symlink(dir.join("elsewhere"), dir.join(FILE))?;
        assert!(repair(dir, version(b"bad"), Repair::Fresh).is_err());
        assert_eq!(fs::read(dir.join("elsewhere"))?, b"bad");
    }
    assert_eq!(fs::read(dir.join(FILE))?, b"bad");
    assert!(archived(dir)?.is_empty());
    Ok(())
}

type Window = Harness<'static, Desktop>;
fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

#[test]
fn settings_copy_is_manual_and_excludes_open_edits_and_chat_composer_text() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = window(tmp.path())?;
    let profile = tmp.path().join("state");
    let ctx = h.ctx.clone();
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().settings.autosave = false;
    h.state_mut().next = Some(Navigation::File("notes".into()));
    h.run_steps(4);
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = "unwritten source value".into();
    h.state_mut().open_chat_draft(workspace).start_with(
        ruca_sessions::chat::Provider::Codex,
        None,
        None,
        "unwritten chat value".into(),
    );
    h.state_mut().open_settings(&ctx, None);
    h.state_mut().settings_target = Some(("Desktop recovery".into(), None));
    h.run_steps(6);
    assert!(!profile.join(BACKUP).try_exists()?);
    click(&mut h, "Save recovery copy…");
    click(&mut h, "Cancel");
    assert!(!profile.join(BACKUP).try_exists()?);
    click(&mut h, "Save recovery copy…");
    click(&mut h, "Save copy");
    let text = fs::read_to_string(profile.join(BACKUP))?;
    assert!(!text.contains("unwritten"));
    assert!(text.contains("notes"));
    assert!(h.state().has_edits());
    Ok(())
}

#[test]
fn a_locked_window_restarts_only_after_a_choice_and_the_dirty_file_gate() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("state");
    fs::create_dir_all(&profile)?;
    fs::write(profile.join(FILE), b"bad")?;
    save_copy(&profile, copy_with_tabs(), None)?;
    let mut h = window(tmp.path())?;
    h.state_mut().settings.autosave = false;
    h.state_mut().next = Some(Navigation::File("notes".into()));
    h.run_steps(5);
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = "unsaved".into();
    click(&mut h, "Review recovery");
    assert!(
        h.get_by_label("Repair and restart")
            .accesskit_node()
            .is_disabled()
    );
    controls::dialog_tests::fits_small(&mut h, "Repair and restart");
    click(&mut h, "Restore recovery copy");
    click(&mut h, "Repair and restart");
    h.get_by_label("Unsaved Changes");
    click(&mut h, "Cancel");
    assert!(h.state().has_edits());
    assert_eq!(fs::read(profile.join(FILE))?, b"bad");
    assert!(archived(&profile)?.is_empty());
    click(&mut h, "Review recovery");
    click(&mut h, "Restore recovery copy");
    click(&mut h, "Repair and restart");
    click(&mut h, "Don't Save");
    assert!(h.state().window_writes.recovery.applied);
    assert!(h.state().save_locked);
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    assert_eq!(Saved::load(&profile).0.settings.terminal_font_size, 18.);
    assert_eq!(archived(&profile)?, [b"bad".to_vec()]);
    assert_eq!(
        fs::read_to_string(tmp.path().join("project/notes"))?,
        "local-only"
    );
    Ok(())
}
