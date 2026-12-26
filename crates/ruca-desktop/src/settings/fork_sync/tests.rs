use super::*;

fn done(status: &'static str, reason: Option<&'static str>, ahead: u64, behind: u64) -> ForkSync {
    ForkSync {
        status,
        reason,
        origin_remote: "origin",
        upstream_remote: "upstream",
        branch_name: Some("main".into()),
        ahead,
        behind,
    }
}

#[test]
fn only_a_fork_that_moved_or_was_level_is_told_as_done() {
    let told = |n| said(&done("synced", None, 0, n)).unwrap();
    assert_eq!(told(1), "Fork updated. Fast-forwarded main by 1 commit.");
    assert_eq!(told(3), "Fork updated. Fast-forwarded main by 3 commits.");
    let level = said(&done("up-to-date", None, 0, 0)).unwrap();
    assert_eq!(
        level,
        "Fork already up to date. main already matches upstream."
    );
    for reason in [
        "missing-origin",
        "missing-upstream",
        "upstream-mismatch",
        "missing-upstream-default-branch",
        "missing-origin-branch",
        "diverged",
        "a reason of a later Ruca",
    ] {
        let why = said(&done("blocked", Some(reason), 2, 5)).unwrap_err();
        assert!(why.starts_with("Fork sync skipped. "), "{reason}: {why}");
        assert!(why.ends_with(" Nothing was pushed."), "{reason}: {why}");
    }
    let diverged = said(&done("blocked", Some("diverged"), 2, 5)).unwrap_err();
    assert!(diverged.contains("main of origin has 2 commits"));
}

#[cfg(unix)]
mod flow {
    use super::*;
    use crate::{
        Desktop,
        tests::{project_saved, window},
        toast,
    };
    use egui_kittest::{Harness, kittest::Queryable};
    use std::{
        fs,
        process::Command,
        time::{Duration, Instant},
    };

    fn git(path: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(path)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {said}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn until(h: &mut Harness<'_, Desktop>, done: impl Fn(&Harness<'_, Desktop>) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done(h) {
            assert!(Instant::now() < deadline, "{:?}", toast::said(&h.ctx));
            std::thread::sleep(Duration::from_millis(10));
            h.run_steps(2);
        }
    }

    /// Asks for the sync as a user does, and returns what is told of it.
    fn sync(h: &mut Harness<'_, Desktop>) -> String {
        until(h, |h| h.query_by_label("Sync now").is_some());
        h.get_by_label("Sync now").scroll_to_me();
        h.run_steps(12);
        h.get_by_label("Sync now").click();
        h.run_steps(3);
        h.get_by_label("Sync fork?");
        h.get_by_label_contains(
            "of upstream/repo and pushes its new commits to the same branch of origin, your fork",
        );
        assert!(h.state().running_fork_syncs.is_empty());
        // The one of the dialog is drawn last.
        let confirm = h.query_all_by_label("Sync now").last().unwrap().rect();
        for pressed in [true, false] {
            let pos = confirm.center();
            h.input_mut().events.extend([
                eframe::egui::Event::PointerMoved(pos),
                eframe::egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: eframe::egui::PointerButton::Primary,
                    modifiers: Default::default(),
                },
            ]);
            h.step();
        }
        assert!(!h.state().running_fork_syncs.is_empty());
        until(h, |h| h.state().running_fork_syncs.is_empty());
        toast::said(&h.ctx).pop().unwrap()
    }

    #[test]
    fn a_fork_is_fast_forwarded_once_that_is_confirmed_and_never_overwritten() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(temp.path())?;
        let mut h = window(&root)?;
        // Upstream, the fork on the server, and the checkout.
        let upstream = root.join("upstream");
        fs::create_dir(&upstream)?;
        git(&upstream, &["init", "-q", "-b", "main"]);
        git(&upstream, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&root, &["clone", "-q", "--bare", "upstream", "fork.git"]);
        git(&root, &["clone", "-q", "fork.git", "repo"]);
        let (fork, repo) = (root.join("fork.git"), root.join("repo"));
        let project = h.state().store.add(&repo)?;
        h.state_mut().projects.push(project.clone());
        let ctx = h.ctx.clone();
        h.state_mut().open_settings(&ctx, None);
        let page = |h: &mut Harness<'_, Desktop>| {
            let ctx = h.ctx.clone();
            h.state_mut().leave_project_page(&ctx);
            project_saved(h);
            h.state_mut().open_project_page(&ctx, project.clone());
            let read = |h: &Harness<'_, Desktop>| {
                let look = &h.state().settings_project.as_ref().unwrap().fork;
                matches!(look, Look::Fork(..) | Look::None)
            };
            until(h, read);
        };
        // A repository of one's own is offered nothing.
        page(&mut h);
        assert!(h.query_by_label("Sync now").is_none());

        // SSH is played by a command that serves the folder, started by a shell that is known.
        let served = format!(
            "sh -c 'exec git-upload-pack \"{}\"' ssh",
            upstream.display()
        );
        git(&repo, &["config", "core.sshCommand", &served]);
        git(&repo, &["config", "ssh.variant", "simple"]);
        let address = "git@github.com:upstream/repo.git";
        git(&repo, &["remote", "add", "upstream", address]);
        // A remote set up to write to the local branches must not do so here.
        let mirror = "+refs/heads/*:refs/heads/*";
        git(&repo, &["config", "remote.upstream.fetch", mirror]);
        // Local work stands in nobody's way.
        fs::write(repo.join("notes"), "uncommitted")?;
        git(&repo, &["switch", "-q", "--detach"]);
        let local = git(&repo, &["rev-parse", "main"]);
        let ahead = |message| {
            git(&upstream, &["commit", "-q", "--allow-empty", "-m", message]);
            git(&upstream, &["rev-parse", "HEAD"])
        };
        let newer = ahead("second");
        page(&mut h);
        h.get_by_label("Fork of upstream/repo");
        let said = sync(&mut h);
        assert!(
            said.ends_with("Fork updated. Fast-forwarded main by 1 commit."),
            "{said}"
        );
        assert_eq!(git(&fork, &["rev-parse", "main"]), newer);
        assert_eq!(git(&repo, &["rev-parse", "main"]), local);
        assert_eq!(fs::read_to_string(repo.join("notes"))?, "uncommitted");
        let said = sync(&mut h);
        assert!(said.ends_with("main already matches upstream."), "{said}");

        // A server that refuses the push, as for a protected branch.
        ahead("third");
        git(&fork, &["config", "receive.maxInputSize", "1"]);
        let said = sync(&mut h);
        let refused = "Fork sync failed. The server refused the push (unpacker error).";
        assert!(said.ends_with(refused), "{said}");
        assert_eq!(git(&fork, &["rev-parse", "main"]), newer);
        git(&fork, &["config", "--unset", "receive.maxInputSize"]);

        // Commits that only the fork has stay.
        git(&root, &["clone", "-q", "fork.git", "other"]);
        let other = root.join("other");
        git(&other, &["commit", "-q", "--allow-empty", "-m", "own"]);
        git(&other, &["push", "-q", "origin", "main"]);
        let own = git(&fork, &["rev-parse", "main"]);
        let said = sync(&mut h);
        assert!(said.contains("main of origin has 1 commit that"), "{said}");
        assert_eq!(git(&fork, &["rev-parse", "main"]), own);

        // Upstream calls its default branch something else now, which the fork does not have.
        git(&upstream, &["branch", "-m", "main", "trunk"]);
        let said = sync(&mut h);
        assert!(
            said.contains("trunk, the default branch of upstream"),
            "{said}"
        );
        assert_eq!(
            git(&fork, &["for-each-ref", "--format=%(refname)"]),
            "refs/heads/main"
        );

        // The remote names another repository than the one the dialog shows.
        let elsewhere = "git@github.com:other/repo.git";
        git(&repo, &["remote", "set-url", "upstream", elsewhere]);
        let said = sync(&mut h);
        assert!(said.contains("not the ones shown"), "{said}");
        Ok(())
    }
}
