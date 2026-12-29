use super::*;
use crate::{Page, Store, tests::window};
use egui_kittest::kittest::Queryable;

/// The copies in the profile, oldest first.
pub(super) fn copies(profile: &Path) -> Vec<String> {
    let entries = fs::read_dir(profile).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.filter(|name| is_copy(name)).collect();
    names.sort_unstable();
    names
}

pub(super) fn only_copy(profile: &Path) -> String {
    let mut copies = copies(profile);
    assert_eq!(copies.len(), 1, "{copies:?}");
    copies.remove(0)
}

#[cfg(unix)]
#[test]
fn an_inherited_descriptor_does_not_extend_the_desktop_write_lock() -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    let first = lock(profile.path())?;
    let inherited = first.0.try_clone()?;
    assert!(matches!(lock(profile.path()), Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    drop(first);
    let next = lock(profile.path())?;
    drop(inherited);
    assert!(matches!(lock(profile.path()), Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    drop(next);
    let _last = lock(profile.path())?;
    Ok(())
}

#[test]
fn a_failed_save_keeps_the_last_snapshot_and_retry_writes_the_latest_tabs() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let profile = h.state().store.profile_dir().to_owned();
    h.state_mut().save_state(&ctx);
    let bytes = fs::read(profile.join(FILE))?;
    let saved = h.state().saved.clone();
    // No permission changes: what stands in the file's place cannot be written over.
    let held = profile.join("held");
    fs::rename(profile.join(FILE), &held)?;
    fs::create_dir(profile.join(FILE))?;
    h.state_mut().right_sidebar_open = saved.right_sidebar_hidden;
    h.state_mut().save_state(&ctx);
    assert!(h.state().saved == saved);
    h.run_steps(3);
    h.get_by_label("Saving stopped");
    let path = h.state().workspace.clone().unwrap();
    let id = ruca_sessions::Uuid::new_v4();
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .reveal(crate::tabs::Tab::Draft(id));
    fs::remove_dir(profile.join(FILE))?;
    fs::rename(&held, profile.join(FILE))?;
    assert_eq!(fs::read(profile.join(FILE))?, bytes);
    h.get_by_label("Retry saving").click();
    h.run_steps(4);
    assert!(h.query_by_label("Saving stopped").is_none());
    let (restored, locked) = Saved::load(&profile);
    assert!(!locked);
    assert_ne!(restored.right_sidebar_hidden, saved.right_sidebar_hidden);
    assert!(
        restored.workspaces[path.to_str().unwrap()]
            .tabs
            .iter()
            .any(|tab| { matches!(tab,crate::state::SavedTab::Draft(other) if *other == id) })
    );
    Ok(())
}

#[test]
fn an_older_window_cannot_overwrite_a_newer_state_and_leaves_its_own_beside_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    let ctx = h.ctx.clone();
    let mut second = Desktop::new(Store::new(profile.clone()))?;
    second.settings.show_whitespace = !second.settings.show_whitespace;
    second.save_state(&ctx);
    assert!(second.window_writes.trouble.is_none());
    let latest = fs::read(profile.join(FILE))?;
    h.state_mut().window_writes.remember_context(&ctx);
    h.state_mut().page = Page::Settings;
    h.state_mut().save_state(&ctx);
    h.run_steps(3);
    h.get_by_label("Saving stopped");
    // Trying again cannot help, so it is not offered.
    assert!(h.query_by_label("Retry saving").is_none());
    // As a process ends that the system did not let ask.
    h.state_mut().finish_window_writes();
    assert_eq!(fs::read(profile.join(FILE))?, latest);
    let copy = only_copy(&profile);
    let ours: Saved = serde_json::from_slice(&fs::read(profile.join(copy))?)?;
    assert_eq!(ours.page, Page::Settings);
    Ok(())
}

#[test]
fn quit_flushes_a_change_before_the_first_timer_and_respects_unreadable_state() -> io::Result<()> {
    for locked in [false, true] {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("state");
        if locked {
            fs::create_dir_all(&profile)?;
            fs::write(profile.join(FILE), b"broken")?;
        }
        let mut h = window(root.path())?;
        let ctx = h.ctx.clone();
        h.state_mut().window_writes.remember_context(&ctx);
        h.state_mut().page = Page::Tasks;
        h.state_mut().finish_window_writes();
        if locked {
            assert_eq!(fs::read(profile.join(FILE))?, b"broken");
            assert!(!profile.join(LOCK).exists());
        } else {
            assert_eq!(Saved::load(&profile).0.page, Page::Tasks);
        }
    }
    Ok(())
}

#[test]
fn unique_tempfiles_and_exact_bytes_protect_an_external_edit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::write(dir.join("desktop.json.partial"), b"unrelated")?;
    let (mut saved, locked, mut state) = WindowWrites::load(dir);
    assert!(!locked);
    state.store(dir, &saved).unwrap();
    assert_eq!(fs::read(dir.join("desktop.json.partial"))?, b"unrelated");
    let external = br#"{"unknownSetting":true}"#;
    fs::write(dir.join(FILE), external)?;
    saved.page = Page::Tasks;
    assert!(matches!(
        state.store(dir, &saved),
        Err(Trouble::Choice(Disk::Changed, _))
    ));
    assert_eq!(fs::read(dir.join(FILE))?, external);
    fs::remove_file(dir.join(FILE))?;
    assert!(matches!(
        state.store(dir, &saved),
        Err(Trouble::Choice(Disk::Gone, _))
    ));
    assert!(!dir.join(FILE).exists());
    Ok(())
}

#[test]
fn what_comes_while_the_new_file_is_written_is_not_written_over() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let writes = WindowWrites::default();
    writes.swap(dir, None, b"{}").unwrap();
    for (known, disk) in [(None, "{}"), (Some(&b"{}"[..]), r#"{"from_afar": 1}"#)] {
        fs::write(dir.join(FILE), disk)?;
        assert!(matches!(
            writes.swap(dir, known, b"[]"),
            Err(Trouble::Choice(Disk::Changed, _))
        ));
        assert_eq!(fs::read_to_string(dir.join(FILE))?, disk);
    }
    assert_eq!(fs::read_dir(dir)?.count(), 1);
    Ok(())
}

#[test]
fn a_failed_replacement_cleans_just_its_own_temporary_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::create_dir(dir.join(FILE))?;
    assert!(replace(dir, b"{}").is_err());
    assert_eq!(fs::read_dir(dir)?.count(), 1);
    assert!(dir.join(FILE).is_dir());
    Ok(())
}

#[test]
fn what_a_newer_ruca_wrote_survives_a_visit_of_this_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let profile = h.state().store.profile_dir().to_owned();
    h.state_mut().save_state(&ctx);
    let read = || {
        io::Result::Ok(serde_json::from_slice::<serde_json::Value>(&fs::read(
            profile.join(FILE),
        )?)?)
    };
    let mut state = read()?;
    state["from_tomorrow"] = serde_json::json!({"kept": [1, 2.5]});
    state["settings"]["choice_of_tomorrow"] = "blue".into();
    fs::write(profile.join(FILE), serde_json::to_vec(&state)?)?;
    let mut older = Desktop::new(Store::new(profile.clone()))?;
    older.settings.show_whitespace = !older.settings.show_whitespace;
    older.save_state(&ctx);
    assert!(older.window_writes.trouble.is_none());
    let written = read()?;
    assert_ne!(
        written["settings"]["show_whitespace"],
        state["settings"]["show_whitespace"]
    );
    assert_eq!(written["from_tomorrow"], state["from_tomorrow"]);
    assert_eq!(written["settings"]["choice_of_tomorrow"], "blue");
    // A name this version knows is never kept a second time.
    assert_eq!(older.settings.newer.len() + older.saved.newer.len(), 2);
    Ok(())
}

#[test]
fn a_printing_terminal_does_not_write_the_state_every_second() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let profile = h.state().store.profile_dir().to_owned();
    let path = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    app.window_writes.remember_context(&ctx);
    let active = |app: &mut Desktop, at: u64| {
        app.benches.get_mut(&path).unwrap().last_activity_at = Some(at);
        app.save_state(&ctx);
        Saved::load(&profile)
            .0
            .workspace_tabs(&path)
            .unwrap()
            .last_activity_at
    };
    app.window_writes.ahead = true;
    assert_eq!(active(app, 1), Some(1));
    assert_eq!(active(app, 2), Some(1));
    // It goes with the next change that counts, and with the last write of the window.
    app.page = Page::Tasks;
    assert_eq!(active(app, 3), Some(3));
    assert_eq!(active(app, 4), Some(3));
    app.finish_window_writes();
    assert_eq!(active(app, 4), Some(4));
    Ok(())
}

#[test]
fn quitting_saves_what_a_passing_failure_held_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let profile = h.state().store.profile_dir().to_owned();
    let app = h.state_mut();
    app.window_writes.remember_context(&ctx);
    let other = lock(&profile)?;
    app.page = Page::Tasks;
    app.save_state(&ctx);
    assert!(app.window_writes.trouble.is_some());
    // The other one ends its write while this window closes.
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(other);
    });
    app.finish_window_writes();
    writer.join().unwrap();
    assert_eq!(Saved::load(&profile).0.page, Page::Tasks);
    Ok(())
}

#[test]
fn a_tab_of_a_newer_ruca_stays_in_its_place_unseen() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let profile = h.state().store.profile_dir().to_owned();
    let path = h.state().workspace.clone().unwrap();
    h.state_mut().save_state(&ctx);
    let read = || {
        io::Result::Ok(serde_json::from_slice::<serde_json::Value>(&fs::read(
            profile.join(FILE),
        )?)?)
    };
    let mut state = read()?;
    let key = path.to_str().unwrap();
    let hologram = serde_json::json!({"Hologram": {"depth": 2.5, "pane": 7}});
    let strip = serde_json::json!({
        "tabs": ["Chat", hologram, "Browser", "Orbit"], "front": 2, "side": 0, "pinned": 2,
        "titles": {"orbit": "Mine"}, "mood": {"kept": [1]},
    });
    state["workspaces"][key] = strip.clone();
    fs::write(profile.join(FILE), serde_json::to_vec(&state)?)?;
    let mut older = Desktop::new(Store::new(profile.clone()))?;
    assert!(!older.save_locked);
    if !older.benches.contains_key(&path) {
        older.restore_sessions(&path)?;
    }
    assert_eq!(older.benches[&path].list.len(), 2);
    let save = |older: &mut Desktop| {
        older.settings.show_whitespace = !older.settings.show_whitespace;
        older.save_state(&ctx);
        assert!(older.window_writes.trouble.is_none());
        io::Result::Ok(read()?["workspaces"][key].take())
    };
    let written = save(&mut older)?;
    for (name, value) in strip.as_object().unwrap() {
        assert_eq!(&written[name], value, "{name}");
    }
    // It stays pinned when the tab pinned before it goes.
    let tabs = older.benches.get_mut(&path).unwrap();
    assert_eq!(tabs.pinned, 1);
    tabs.list.remove(0);
    (tabs.pinned, tabs.side, tabs.front) = (0, None, 0);
    tabs.settle_groups();
    let written = save(&mut older)?;
    let strip = serde_json::json!([hologram, "Browser", "Orbit"]);
    assert_eq!((&written["tabs"], &written["pinned"]), (&strip, &1.into()));
    // With its neighbours closed the rest still holds together.
    let tabs = older.benches.get_mut(&path).unwrap();
    (tabs.list, tabs.side) = (vec![], None);
    tabs.settle_groups();
    let written = save(&mut older)?;
    assert_eq!(written["tabs"], serde_json::json!([hologram, "Orbit"]));
    assert_eq!(written["front"], 0);
    Ok(())
}

#[test]
fn the_name_of_a_pane_leaves_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let profile = h.state().store.profile_dir().to_owned();
    let [kept, closed] = [(); 2].map(|()| ruca_sessions::Uuid::new_v4());
    let app = h.state_mut();
    for id in [kept, closed] {
        app.saved.pane_names.insert(id, "server".into());
    }
    // A workspace this window has not opened.
    let strip = crate::state::SavedTabs {
        tabs: vec![SavedTab::Terminal(crate::split::Split::Leaf(kept))],
        ..Default::default()
    };
    app.saved.workspaces.insert("/elsewhere".into(), strip);
    app.window_writes.ahead = true;
    app.save_state(&ctx);
    let names = Saved::load(&profile).0.pane_names;
    assert_eq!(names.into_keys().collect::<Vec<_>>(), [kept]);
    Ok(())
}

#[test]
fn only_what_was_read_since_waits_to_be_written() {
    let writes = WindowWrites {
        stored: Some(Instant::now()),
        ..Default::default()
    };
    let [chat, new] = [(); 2].map(|()| ruca_sessions::Uuid::new_v4());
    let saved = |read: &[(ruca_sessions::Uuid, Option<u64>)]| Saved {
        chats_read: read.iter().copied().collect(),
        ..Default::default()
    };
    let before = saved(&[(chat, Some(3))]);
    assert!(writes.can_wait(&before, &saved(&[(chat, Some(4))])));
    let mut told = before.clone();
    told.waited_told.insert(new, 1);
    assert!(writes.can_wait(&before, &told));
    // After a crash each of these would count as read.
    for now in [
        &[(chat, None)][..],
        &[(chat, Some(2))],
        &[(chat, Some(3)), (new, Some(0))],
    ] {
        assert!(!writes.can_wait(&before, &saved(now)), "{now:?}");
    }
}
