use super::{
    super::tests::{copies, only_copy},
    *,
};
use crate::{Page, Store, tests::window};
use egui::{ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::{Harness, kittest::Queryable};
use std::path::PathBuf;

type Window = Harness<'static, Desktop>;

/// A window that has saved once, and its profile.
fn saved(root: &Path) -> io::Result<(Window, PathBuf)> {
    let mut h = window(root)?;
    let profile = h.state().store.profile_dir().to_owned();
    let ctx = h.ctx.clone();
    h.state_mut().window_writes.remember_context(&ctx);
    h.state_mut().save_state(&ctx);
    assert!(h.state().window_writes.trouble.is_none());
    Ok((h, profile))
}

/// Changes something in the window and saves.
fn change(h: &mut Window, zoom: u16) {
    let ctx = h.ctx.clone();
    h.state_mut().settings.browser_default_zoom = zoom;
    h.state_mut().save_state(&ctx);
    h.run_steps(2);
}

/// The time to wait before the next try is over.
fn later(h: &mut Window) {
    let ctx = h.ctx.clone();
    let trouble = &mut h.state_mut().window_writes.trouble;
    if let Some(Trouble::Busy(at) | Trouble::Failed(_, at) | Trouble::Choice(_, at)) = trouble {
        *at = at.checked_sub(AGAIN).unwrap();
    }
    h.state_mut().save_state(&ctx);
    h.run_steps(2);
}

fn zoom(profile: &Path, name: &str) -> u16 {
    let saved: Saved = serde_json::from_slice(&fs::read(profile.join(name)).unwrap()).unwrap();
    saved.settings.browser_default_zoom
}

const THEIRS: &str = r#"{"settings": {"browser_default_zoom": 60}, "from_afar": true}"#;

/// Whether a frame asked the system to close the window, or let it.
fn step(h: &mut Window) -> bool {
    h.run_steps(1);
    let commands = &h.output().viewport_output[&ViewportId::ROOT].commands;
    commands.contains(&ViewportCommand::Close)
}

/// Presses the button, the dialog's one if the notice behind it has the same. Returns whether
/// the window closes.
fn press(h: &mut Window, label: &str) -> bool {
    let nodes = h.get_all_by_label(label);
    let at = nodes.map(|node| node.rect().center());
    let at = at.min_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    let mut closes = step(h);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        closes = closes || step(h);
    }
    // No frame comes after the one that closes the window.
    closes || step(h) || step(h)
}

/// Closes the window as its button does. Returns whether it goes.
fn close(h: &mut Window) -> bool {
    let viewports = &mut h.input_mut().viewports;
    let events = &mut viewports.entry(ViewportId::ROOT).or_default().events;
    events.push(ViewportEvent::Close);
    h.run_steps(1);
    let commands = &h.output().viewport_output[&ViewportId::ROOT].commands;
    let goes = !commands.contains(&ViewportCommand::CancelClose);
    // What it asks can be seen, also in a window that was minimized.
    assert!(goes || commands.contains(&ViewportCommand::Minimized(false)));
    h.run_steps(2);
    goes
}

const ASKS: &str = "Settings and tabs are not saved";

#[test]
fn a_lock_that_is_taken_for_a_moment_is_waited_for_without_a_word() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    let other = lock(&profile)?;
    change(&mut h, 80);
    assert_eq!(zoom(&profile, FILE), 100);
    h.state_mut().window_writes.trouble = Some(Trouble::Busy(Instant::now()));
    h.run_steps(2);
    assert!(h.query_by_label("Saving stopped").is_none());
    // After a while it is said, and still tried.
    later(&mut h);
    h.get_by_label("Saving stopped");
    drop(other);
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    h.run_steps(2);
    assert_eq!(zoom(&profile, FILE), 80);
    assert!(h.query_by_label("Saving stopped").is_none());
    Ok(())
}

#[test]
fn this_window_s_version_can_be_kept_and_the_other_one_stays_beside_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    fs::write(profile.join(FILE), THEIRS)?;
    change(&mut h, 80);
    h.get_by_label("Saving stopped");
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);
    press(&mut h, "Keep this window's version");
    assert_eq!(zoom(&profile, FILE), 80);
    let copy = only_copy(&profile);
    assert_eq!(fs::read_to_string(profile.join(&copy))?, THEIRS);
    #[cfg(unix)]
    for name in [FILE, &copy] {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(profile.join(name))?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
    // The user is told where, and saving goes on.
    let place = profile.join(&copy).display().to_string();
    assert!(toast::said(&h.ctx).iter().any(|text| text.contains(&place)));
    assert!(h.query_by_label("Saving stopped").is_none());
    change(&mut h, 90);
    assert_eq!(zoom(&profile, FILE), 90);
    assert_eq!(copies(&profile).len(), 1);
    Ok(())
}

#[test]
fn the_version_on_disk_waits_for_the_next_start_and_nothing_writes_over_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    fs::write(profile.join(FILE), THEIRS)?;
    change(&mut h, 80);
    press(&mut h, "Load the version on disk");
    let copy = only_copy(&profile);
    assert_eq!(zoom(&profile, &copy), 80);
    h.get_by_label("Restart Ruca");
    h.get_by_label_contains(&copy);
    // What changes until then goes into the copy, also at the end.
    change(&mut h, 90);
    assert_eq!(zoom(&profile, &copy), 90);
    let ctx = h.ctx.clone();
    assert!(h.state_mut().save_now(&ctx).is_err());
    assert!(press(&mut h, "Restart now"));
    h.state_mut().settings.browser_default_zoom = 110;
    h.state_mut().finish_window_writes();
    assert_eq!(zoom(&profile, &copy), 110);
    assert_eq!(copies(&profile).len(), 1);
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);
    let next = Desktop::new(Store::new(profile))?;
    assert_eq!(next.settings.browser_default_zoom, 60);
    Ok(())
}

#[test]
fn a_choice_for_the_other_version_can_be_taken_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    fs::write(profile.join(FILE), THEIRS)?;
    change(&mut h, 80);
    press(&mut h, "Load the version on disk");
    press(&mut h, "Keep this window's version");
    assert!(h.query_by_label("Restart Ruca").is_none());
    change(&mut h, 90);
    assert_eq!(zoom(&profile, FILE), 90);
    let last = copies(&profile).pop().unwrap();
    assert_eq!(fs::read_to_string(profile.join(last))?, THEIRS);
    Ok(())
}

#[test]
fn only_the_last_few_copies_stay() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path();
    let others = [
        "desktop.recovery.json",
        "desktop.replaced-mine.json",
        "desktop.replaced-2020-01-01-000000-000 2.json",
    ];
    for name in others {
        fs::write(profile.join(name), "mine")?;
    }
    let mut writes = WindowWrites::default();
    let mut kept = vec![];
    for at in 0..COPIES + 2 {
        let theirs = format!(r#"{{"from_afar": {at}}}"#);
        fs::write(profile.join(FILE), &theirs)?;
        let name = writes.keep(profile, &Saved::default()).unwrap().unwrap();
        kept.push((name, theirs));
        // The time in the name.
        std::thread::sleep(Duration::from_millis(2));
    }
    let left = &kept[2..];
    let names: Vec<_> = left.iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(copies(profile), names);
    for (name, theirs) in left {
        assert_eq!(&fs::read_to_string(profile.join(name))?, theirs);
    }
    // A clock that was set back does not cost the copy just made.
    let ahead = format!("{COPY}9999-01-01-000000-000.json");
    fs::write(profile.join(&ahead), "")?;
    fs::write(profile.join(FILE), "{}")?;
    let new = writes.keep(profile, &Saved::default()).unwrap().unwrap();
    assert!(copies(profile).contains(&new) && copies(profile).contains(&ahead));
    assert_eq!(copies(profile).len(), COPIES);
    assert!(others.iter().all(|name| profile.join(name).exists()));
    Ok(())
}

#[cfg(unix)]
#[test]
fn without_a_copy_nothing_is_written_over() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    fs::write(profile.join(FILE), THEIRS)?;
    change(&mut h, 80);
    let rights = |mode| fs::set_permissions(&profile, fs::Permissions::from_mode(mode));
    rights(0o500)?;
    for choice in ["Keep this window's version", "Load the version on disk"] {
        press(&mut h, choice);
        h.get_by_label_contains("Check profile permissions");
        h.get_by_label("Saving stopped");
    }
    // A question at the end then has a way out.
    assert!(!close(&mut h));
    h.get_by_label("Quit without saving");
    rights(0o700)?;
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);
    assert!(copies(&profile).is_empty());
    assert!(press(&mut h, "Keep this window's version"));
    assert_eq!(zoom(&profile, FILE), 80);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_copy_that_fails_alone_keeps_the_file_too() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // Just so deep that the short name of the file still fits into a path, and a copy's does not.
    let most = if cfg!(target_os = "macos") {
        1024
    } else {
        4096
    };
    let mut profile = root.path().canonicalize()?;
    while profile.as_os_str().len() < most - 30 {
        let left = most - 30 - profile.as_os_str().len() - 1;
        // Never one character left, which a separator alone cannot fill.
        profile.push("d".repeat(if left > 200 { 198 } else { left }));
        fs::create_dir(&profile)?;
    }
    fs::write(profile.join(FILE), THEIRS)?;
    let mut writes = WindowWrites::default();
    assert!(writes.keep(&profile, &Saved::default()).is_err());
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);
    // Only the copy was in the way.
    fs::remove_file(profile.join(FILE))?;
    assert_eq!(writes.keep(&profile, &Saved::default()).unwrap(), None);
    Ok(())
}

#[test]
fn a_file_that_cannot_be_read_is_not_offered_until_it_is_corrected() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    fs::write(profile.join(FILE), "{ half")?;
    change(&mut h, 80);
    h.get_by_label_contains("cannot read it now");
    assert!(h.query_by_label("Load the version on disk").is_none());
    fs::write(profile.join(FILE), THEIRS)?;
    // What is there now was not asked about.
    press(&mut h, "Keep this window's version");
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);
    assert!(copies(&profile).is_empty());
    h.get_by_label("Load the version on disk");
    // Without a click it is seen a little later.
    fs::write(profile.join(FILE), "")?;
    later(&mut h);
    h.get_by_label_contains("cannot read it now");
    press(&mut h, "Keep this window's version");
    assert_eq!(zoom(&profile, FILE), 80);
    assert_eq!(copies(&profile).len(), 1);
    Ok(())
}

#[test]
fn a_file_that_was_removed_is_written_again_only_when_the_user_wants_it() -> io::Result<()> {
    for keep in [true, false] {
        let root = tempfile::tempdir()?;
        let (mut h, profile) = saved(root.path())?;
        fs::remove_file(profile.join(FILE))?;
        change(&mut h, 80);
        h.get_by_label_contains("was moved or deleted");
        assert!(!profile.join(FILE).exists());
        if keep {
            press(&mut h, "Keep this window's version");
            assert_eq!(zoom(&profile, FILE), 80);
            assert!(copies(&profile).is_empty());
        } else {
            press(&mut h, "Start with the defaults");
            h.state_mut().finish_window_writes();
            assert!(!profile.join(FILE).exists());
            assert_eq!(zoom(&profile, &only_copy(&profile)), 80);
        }
    }
    Ok(())
}

#[test]
fn the_same_values_in_another_layout_are_no_change() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    let values: serde_json::Value = serde_json::from_slice(&fs::read(profile.join(FILE))?)?;
    fs::write(profile.join(FILE), values.to_string() + "\n\n")?;
    change(&mut h, 80);
    assert_eq!(zoom(&profile, FILE), 80);
    assert!(copies(&profile).is_empty());
    Ok(())
}

#[test]
fn values_left_out_at_the_start_are_reset_only_by_the_user() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("state");
    fs::create_dir_all(&profile)?;
    let newer = r#"{"settings": {"autosave": "sometimes", "browser_default_zoom": 60}}"#;
    fs::write(profile.join(FILE), newer)?;
    let mut h = window_as_is(root.path())?;
    h.get_by_label("Saving stopped");
    change(&mut h, 80);
    later(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().window_writes.remember_context(&ctx);
    assert_eq!(fs::read_to_string(profile.join(FILE))?, newer);
    // Not by the end either.
    assert!(!close(&mut h));
    h.get_by_label(ASKS);
    assert!(press(&mut h, "Quit without saving"));
    h.state_mut().finish_window_writes();
    assert_eq!(fs::read_to_string(profile.join(FILE))?, newer);
    assert!(copies(&profile).is_empty());
    // The close request that follows is not asked about again.
    assert!(close(&mut h));

    let mut h = window_as_is(root.path())?;
    change(&mut h, 80);
    // Nor by the file going away for a while.
    fs::remove_file(profile.join(FILE))?;
    later(&mut h);
    h.get_by_label_contains("was moved or deleted");
    assert!(!profile.join(FILE).exists());
    fs::write(profile.join(FILE), newer)?;
    later(&mut h);
    press(&mut h, "Save without them");
    assert_eq!(zoom(&profile, FILE), 80);
    assert_eq!(
        fs::read_to_string(profile.join(only_copy(&profile)))?,
        newer
    );
    // The same file again is then a change like any other.
    fs::write(profile.join(FILE), newer)?;
    change(&mut h, 90);
    h.get_by_label("Load the version on disk");
    Ok(())
}

/// A window on the profile as it lies there, without a project.
fn window_as_is(root: &Path) -> io::Result<Window> {
    let app = Desktop::new(Store::new(root.join("state")))?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .build_state(
            |ctx, app: &mut Desktop| {
                let waited = app.next.is_some();
                app.show(ctx);
                // Something new on screen has egui lay out the frame again.
                if waited && app.next.is_none() {
                    ctx.request_discard("test");
                }
            },
            app,
        );
    crate::configure_style(&h.ctx);
    // The window before this one can still be making the chats, which one page covers until then.
    crate::job::calm::settle(&mut h);
    Ok(h)
}

#[test]
fn quitting_asks_while_another_version_is_on_disk() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    fs::write(profile.join(FILE), THEIRS)?;
    // It is found out only now.
    h.state_mut().settings.browser_default_zoom = 80;
    assert!(!close(&mut h));
    h.get_by_label(ASKS);
    controls::dialog_tests::fits_small(&mut h, "Load the version on disk");
    // The other version can be left without losing this one.
    assert!(h.query_by_label("Quit without saving").is_none());
    assert!(!press(&mut h, "Cancel"));
    assert!(h.query_by_label(ASKS).is_none() && h.state().next.is_none());
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);
    // A restart asks as well, and either answer lets it go on.
    h.state_mut().next = Some(Navigation::Restart);
    h.run_steps(2);
    h.get_by_label(ASKS);
    assert!(press(&mut h, "Load the version on disk"));
    assert_eq!(zoom(&profile, &only_copy(&profile)), 80);
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);

    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    fs::write(profile.join(FILE), THEIRS)?;
    h.state_mut().settings.browser_default_zoom = 80;
    h.state_mut().next = Some(Navigation::Quit);
    h.run_steps(2);
    assert!(press(&mut h, "Keep this window's version"));
    assert_eq!(zoom(&profile, FILE), 80);
    // The close request that follows is not asked about again.
    assert!(close(&mut h));
    Ok(())
}

#[test]
fn quitting_asks_only_about_what_would_be_lost() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    // Nothing new here but a time of activity: the file changed by hand simply opens next time.
    fs::write(profile.join(FILE), THEIRS)?;
    let app = h.state_mut();
    let workspace = app.workspace.clone().unwrap();
    app.benches.get_mut(&workspace).unwrap().last_activity_at = Some(1);
    app.window_writes.stored = None;
    assert!(close(&mut h));
    h.state_mut().finish_window_writes();
    assert_eq!(fs::read_to_string(profile.join(FILE))?, THEIRS);
    assert!(copies(&profile).is_empty());

    // What stopped saving is over.
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    let held = profile.join("held");
    fs::rename(profile.join(FILE), &held)?;
    fs::create_dir(profile.join(FILE))?;
    change(&mut h, 80);
    h.get_by_label("Saving stopped");
    assert!(!close(&mut h));
    h.get_by_label(ASKS);
    press(&mut h, "Cancel");
    fs::remove_dir(profile.join(FILE))?;
    fs::rename(&held, profile.join(FILE))?;
    assert!(close(&mut h));
    assert_eq!(zoom(&profile, FILE), 80);
    Ok(())
}

#[test]
fn a_lock_that_is_taken_while_quitting_is_waited_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, profile) = saved(root.path())?;
    let other = lock(&profile)?;
    h.state_mut().settings.browser_default_zoom = 80;
    assert!(!close(&mut h));
    h.state_mut().window_writes.trouble = Some(Trouble::Busy(Instant::now()));
    h.run_steps(1);
    assert!(h.query_by_label(ASKS).is_none());
    drop(other);
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    assert!(step(&mut h));
    assert_eq!(zoom(&profile, FILE), 80);
    Ok(())
}

#[test]
fn a_window_that_could_not_read_its_file_says_so_again_when_it_ends() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("state");
    fs::create_dir_all(&profile)?;
    fs::write(profile.join(FILE), "broken")?;
    let mut h = window(root.path())?;
    h.state_mut().page = Page::Tasks;
    assert!(!close(&mut h));
    h.get_by_label_contains("could not read the file");
    assert!(press(&mut h, "Quit without saving"));
    // Its own notice offers the restart.
    h.state_mut().next = Some(Navigation::Restart);
    assert!(step(&mut h));
    assert_eq!(fs::read(profile.join(FILE))?, b"broken");
    Ok(())
}
