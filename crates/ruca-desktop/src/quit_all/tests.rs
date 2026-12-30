use super::*;
use crate::app_menu::Action;
use egui_kittest::{Harness, kittest::Queryable};

type Window = Harness<'static, Desktop>;
const QUESTION: &str = "Stop all terminal sessions and quit Ruca?";

fn review(h: &mut Window) {
    let ctx = h.ctx.clone();
    h.state_mut().apply_menu_action(&ctx, Action::QuitAll);
    crate::job::calm::settle(h);
    h.get_by_label(QUESTION);
}

#[test]
fn enter_cancels_and_unsaved_changes_are_resolved_before_stopping() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    review(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(!h.state().quit_all.open());
    assert!(h.state().next.is_none());
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("notes".into())?;
    explorer.documents[0].text = "unsaved".into();
    review(&mut h);
    h.get_by_label("Stop & Quit").click();
    h.run_steps(4);
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(h.state().next.is_none() && h.state().has_edits());
    assert!(!h.state().sessions.closing().load(Ordering::Relaxed));
    Ok(())
}

#[test]
fn a_failed_stop_has_no_late_close_and_clears_the_launch_hold() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let failed = Job::start(&h.ctx, || Err(io::Error::other("Busy")));
    h.state().sessions.closing().store(true, Ordering::Relaxed);
    h.state_mut().quit_all = QuitAll::Stopping(failed, Instant::now() + Duration::from_secs(30));
    crate::job::calm::settle(&mut h);
    assert!(!h.state().quit_all.open());
    assert!(h.state().next.is_none());
    assert!(!h.state().sessions.closing().load(Ordering::Relaxed));
    assert!(toast::said(&h.ctx).join(" ").contains("Ruca stayed open"));
    Ok(())
}

#[test]
fn stopping_holds_a_new_desktop_shell_until_a_cancelled_close() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = crate::tests::window(temp.path())?;
    let ctx = egui::Context::default();
    let app = h.state_mut();
    let sessions = &app.sessions;
    sessions.closing().store(true, Ordering::Relaxed);
    let work = app.workspace.as_ref().unwrap();
    let error = sessions
        .start_for_desktop(work, work, &[], &[], &temp.path().join("no-worker"))
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    app.quit_all = QuitAll::Leaving;
    app.next = Some(Navigation::Quit);
    assert!(!app.quit_all_frame(&ctx));
    assert!(app.sessions.closing().load(Ordering::Relaxed));
    app.next = None;
    assert!(!app.quit_all_frame(&ctx));
    assert!(!app.sessions.closing().load(Ordering::Relaxed));
    Ok(())
}

#[cfg(unix)]
#[test]
fn only_reviewed_terminals_stop_and_their_history_survives() -> io::Result<()> {
    struct Guard(ruca_sessions::Session);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }
    let temp = tempfile::tempdir()?;
    let store = Store::at(&temp.path().join("profile"))?;
    let start = || {
        let argv = ["/bin/sh", "-c", "echo ready; exec sleep 300"].map(Into::into);
        store
            .start(temp.path(), &argv, &std::env::current_exe()?)
            .map(Guard)
    };
    let first = start()?;
    let one = running(&store)?;
    assert_eq!(one.len(), 1);
    let body = summary(&one);
    assert!(body.contains(&first.0.id().to_string()));
    assert!(body.contains(&temp.path().canonicalize()?.display().to_string()));
    let second = start()?;
    let until = || Instant::now() + Duration::from_secs(60);
    assert!(stop(&store, &one, until()).is_err());
    assert!(!first.0.stop_requested()? && !second.0.stop_requested()?);
    let both = running(&store)?;
    assert_eq!(both.len(), 2);
    stop(&store, &both, until())?;
    assert!(running(&store)?.is_empty());
    assert_eq!(store.list()?.len(), 2);
    Ok(())
}
