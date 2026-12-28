//! Over a real temporary repository, with real terminals. No agent is started.
use super::super::force_delete::tests::{Window, press, says, until, window};
use super::*;
use crate::state::{SavedTab, SavedTabs};
use egui::Key;
use ruca_sessions::{Session, Uuid};
use std::fs;

/// Stops with the test, also when that fails.
pub(in crate::sidebar) struct Terminal(Session, PathBuf);

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

impl Terminal {
    /// One that the strip of this workspace started. It has ended if it does not `run`.
    pub fn start(h: &Window, path: &Path, run: bool) -> io::Result<Self> {
        let app = h.state();
        let script = if run {
            "echo said; exec sleep 300"
        } else {
            "echo said"
        };
        let argv = ["/bin/sh", "-c", script].map(Into::into);
        let profile = app.store.profile_dir();
        let home = [("HOME".into(), profile.into())];
        let worker = std::env::current_exe()?;
        let sessions = &app.sessions;
        let session = sessions.start_for_desktop(path, path, &argv, &home, &worker)?;
        if !run {
            session.wait_stopped(std::time::Instant::now() + Duration::from_secs(60))?;
        }
        let record = profile.join("sessions").join(session.id().to_string());
        Ok(Self(session, record))
    }

    fn id(&self) -> Uuid {
        self.0.id()
    }

    pub fn kept(&self) -> bool {
        self.1.exists()
    }
}

fn ask(h: &mut Window, path: &Path) {
    let ctx = h.ctx.clone();
    h.state_mut().look_before_deleting(&ctx, path.to_owned());
    until(h, |h| h.state().prompt.is_some());
}

fn close(h: &mut Window) {
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.state().prompt.is_none());
}

fn over(h: &mut Window) {
    until(h, |h| {
        h.state().deletion.is_none() && h.state().record_deletions.is_empty()
    });
}

fn beside(h: &Window, name: &str, under: Option<&Path>) -> io::Result<PathBuf> {
    let app = h.state();
    let project = app.project.clone().unwrap();
    let at = project.path.with_file_name(name);
    let made = app.store.create_worktree(&project, name, Some(&at))?;
    app.store.set_parent(&project, &made.path, under)?;
    Ok(made.path)
}

#[test]
fn the_dialog_names_what_goes_and_only_a_deletion_that_went_through_takes_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let path = &topic.path;
    let second = beside(&h, "topic-2", None)?;
    // One ended in a tab that was closed long ago, and one runs in an open tab.
    let ended = Terminal::start(&h, path, false)?;
    let open = Terminal::start(&h, path, true)?;
    let other = Terminal::start(&h, &second, false)?;
    // Another workspace has it among its tabs.
    let shared = Terminal::start(&h, path, false)?;
    let tabs = SavedTabs {
        tabs: vec![SavedTab::Terminal(crate::split::Split::Leaf(shared.id()))],
        ..Default::default()
    };
    let key = second.to_str().unwrap().to_owned();
    h.state_mut().saved.workspaces.insert(key, tabs);
    h.state_mut().next = Some(Navigation::Workspace(path.clone()));
    until(&mut h, |h| h.state().held_in(path).terminals == [open.id()]);

    ask(&mut h, path);
    assert!(says(&h, "1 open terminal in it will be stopped."));
    let named = "The saved output of its terminals is deleted too: 2 terminals, less than 1 MB.";
    assert!(says(&h, named));
    fs::write(path.join("late"), "after the dialog looked")?;
    press(&mut h, "Delete");
    over(&mut h);
    assert!(h.state().card_notices[path].contains("it changed since"));
    assert!(ended.kept() && open.kept());
    until(&mut h, |h| h.state().prompt.is_some());
    close(&mut h);
    fs::remove_file(path.join("late"))?;

    ask(&mut h, path);
    assert!(says(&h, named));
    press(&mut h, "Delete");
    over(&mut h);
    assert!(!path.exists() && !ended.kept() && !open.kept());
    assert!(other.kept() && shared.kept());
    assert_eq!(h.state().error, None);
    assert!(!says(&h, "not all saved output"));
    Ok(())
}

#[test]
fn children_that_stay_keep_theirs() -> io::Result<()> {
    for (button, all) in [
        ("Detach and keep child workspaces", false),
        ("Delete all", true),
    ] {
        let root = tempfile::tempdir()?;
        let (mut h, topic) = window(root.path())?;
        let child = beside(&h, "child", Some(&topic.path))?;
        let own = Terminal::start(&h, &topic.path, false)?;
        let below = [
            Terminal::start(&h, &child, false)?,
            Terminal::start(&h, &child, false)?,
        ];
        ask(&mut h, &topic.path);
        for line in [
            "The saved output of its terminals is deleted too: 1 terminal, ",
            "The saved output of their terminals is deleted too: 2 terminals, ",
        ] {
            assert!(says(&h, line), "{line}");
        }
        press(&mut h, button);
        over(&mut h);
        assert_eq!((topic.path.exists(), child.exists()), (false, !all));
        assert!(!own.kept());
        assert!(below.iter().all(|terminal| terminal.kept() != all));
    }
    Ok(())
}

#[test]
fn a_forced_deletion_that_ends_as_ruca_closes_takes_only_what_is_still_its_own() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let path = &topic.path;
    fs::write(path.join("work"), "x")?;
    let own = Terminal::start(&h, path, false)?;
    let taken = Terminal::start(&h, path, false)?;
    ask(&mut h, path);
    until(&mut h, |h| {
        says(h, "Force delete removes this for good:") && says(h, "deleted too: 2 terminals")
    });
    press(&mut h, "Force delete");
    // Its tab was moved to another workspace meanwhile.
    let main = h.state().project.clone().unwrap().path;
    let tabs = SavedTabs {
        tabs: vec![SavedTab::Terminal(crate::split::Split::Leaf(taken.id()))],
        ..Default::default()
    };
    let app = h.state_mut();
    app.benches.remove(&main);
    app.saved
        .workspaces
        .insert(main.to_str().unwrap().into(), tabs);
    app.finish_deletion();
    assert!(!path.exists() && !own.kept() && taken.kept());
    Ok(())
}
