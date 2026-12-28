use super::*;
use crate::index::{
    change_branch,
    remote::force::tests::{clone, git, save},
};
use std::process::Command;

/// `topic` with a commit for each text of `file`, and `main` with another one.
fn repository(texts: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    git(
        dir.path(),
        &["init", "-q", "--bare", "-b", "main", "remote.git"],
    );
    let path = clone(dir.path(), "work");
    git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    write(&path, "file", "base");
    save(&path, "base");
    git(&path, &["switch", "-qc", "topic"]);
    for text in texts {
        write(&path, "file", text);
        git(&path, &["commit", "-qam", text]);
    }
    git(&path, &["switch", "-q", "main"]);
    write(&path, "file", "main");
    git(&path, &["commit", "-qam", "main"]);
    (dir, path)
}

fn write(path: &Path, name: &str, text: &str) {
    fs::write(path.join(name), format!("{text}\n")).unwrap();
}

/// Runs a Git that stops in the middle.
fn stops(path: &Path, args: &[&str]) {
    let mut git = Command::new("git");
    let out = git.current_dir(path).args(args).output().unwrap();
    assert!(!out.status.success(), "{args:?}");
}

fn at(path: &Path) -> Paused {
    read(path).unwrap().expect("it is stopped")
}

fn subjects(path: &Path) -> String {
    git(path, &["log", "--format=%s"]).replace('\n', " ")
}

/// The step, its state, and the subject of what it is about.
fn stands(path: &Path) -> (Option<(usize, usize)>, State, String) {
    let paused = at(path);
    let what = paused.what.unwrap_or_default();
    let what = what.split_once(' ').map_or("", |(_, subject)| subject);
    (paused.step, paused.state, what.to_owned())
}

fn go_on(path: &Path, kind: Kind) -> io::Result<String> {
    change_branch(path, BranchAction::Continue(kind))
}

#[test]
fn a_rebase_says_which_step_it_is_at_and_what_became_of_it() {
    let (_dir, path) = repository(&["one", "two", "three"]);
    assert_eq!(read(&path).unwrap(), None);
    git(&path, &["switch", "-q", "topic"]);
    save(&path, "tracked");
    git(&path, &["config", "rebase.autoStash", "true"]);
    write(&path, "tracked", "edited");
    stops(&path, &["rebase", "main"]);
    assert_eq!(stands(&path), (Some((1, 4)), State::Conflict, "one".into()));
    let paused = at(&path);
    assert_eq!(paused.branch.as_deref(), Some("topic"));
    assert!(paused.autostash && paused.skips);
    // It is settled so that something is left of it.
    write(&path, "file", "both");
    git(&path, &["add", "file"]);
    assert_eq!(stands(&path), (Some((1, 4)), State::Ready, "one".into()));
    assert!(at(&path).skips);
    go_on(&path, Kind::Rebase).unwrap_err();
    assert_eq!(stands(&path), (Some((2, 4)), State::Conflict, "two".into()));
    // And here so that nothing is.
    write(&path, "file", "both");
    git(&path, &["add", "file"]);
    assert_eq!(stands(&path), (Some((2, 4)), State::Empty, "two".into()));
    plan(&path, Leave::Skip).unwrap().run(&path).unwrap_err();
    assert_eq!(
        stands(&path),
        (Some((3, 4)), State::Conflict, "three".into())
    );
    // The user commits by hand, as in a terminal.
    write(&path, "file", "own");
    git(&path, &["commit", "-qam", "own"]);
    let paused = at(&path);
    assert_eq!((paused.state, paused.skips), (State::Ready, false));
    go_on(&path, Kind::Rebase).unwrap();
    assert_eq!(read(&path).unwrap(), None);
    assert_eq!(subjects(&path), "tracked own one main base");
    assert_eq!(git(&path, &["stash", "list"]), "");
    // Git can be set to end lines otherwise.
    let edited = fs::read_to_string(path.join("tracked")).unwrap();
    assert_eq!(edited.trim_end(), "edited");
}

#[test]
fn a_step_that_failed_for_another_reason_is_done_again() {
    // A hook refuses every commit. The changes of the step are staged by then.
    let (dir, path) = repository(&[]);
    git(&path, &["switch", "-q", "topic"]);
    save(&path, "one");
    save(&path, "two");
    let hook = dir.path().join("hooks/prepare-commit-msg");
    fs::create_dir(dir.path().join("hooks")).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(&path, &["config", "core.hooksPath", "../hooks"]);
    stops(&path, &["rebase", "main"]);
    // Git 2.56 stops as it does for a conflict, and only the commit is left to do.
    let newer = at(&path).skips;
    let state = if newer { State::Ready } else { State::Failed };
    for _ in 0..2 {
        assert_eq!(stands(&path), (Some((1, 2)), state, "one".into()));
        go_on(&path, Kind::Rebase).unwrap_err();
    }
    git(&path, &["config", "core.hooksPath", "../none"]);
    if !newer {
        // What the user staged along with it is not thrown away.
        write(&path, "one", "edited");
        git(&path, &["add", "one"]);
        let refused = go_on(&path, Kind::Rebase).unwrap_err().to_string();
        assert!(
            refused.contains("not only what this step changes"),
            "{refused}"
        );
        assert_eq!(git(&path, &["show", ":one"]), "edited");
        fs::write(path.join("one"), "one").unwrap();
        git(&path, &["add", "one"]);
    }
    // This one is in the way of the second step.
    write(&path, "two", "mine");
    go_on(&path, Kind::Rebase).unwrap_err();
    assert_eq!(stands(&path), (Some((2, 2)), State::Failed, "two".into()));
    assert_eq!(fs::read_to_string(path.join("two")).unwrap(), "mine\n");
    fs::rename(path.join("two"), path.join("moved")).unwrap();
    go_on(&path, Kind::Rebase).unwrap();
    assert_eq!(subjects(&path), "two one main base");
}

#[cfg(unix)]
#[test]
fn a_step_that_only_prepares_others_is_put_back_as_well() {
    let (_dir, path) = repository(&["one"]);
    git(&path, &["switch", "-q", "topic"]);
    let editor = "sequence.editor=echo break >";
    git(&path, &["-c", editor, "rebase", "-q", "-i", "main"]);
    let file = |name: &str| path.join(".git/rebase-merge").join(name);
    let pick = format!("pick {}\n", git(&path, &["rev-parse", "topic"]));
    fs::write(file("done"), "break\nreset onto\n").unwrap();
    fs::write(file("git-rebase-todo"), &pick).unwrap();
    reschedule(&path).unwrap();
    assert_eq!(
        fs::read_to_string(file("git-rebase-todo")).unwrap(),
        format!("reset onto\n{pick}")
    );
}

#[test]
fn a_command_between_the_commits_is_named() {
    let (_dir, path) = repository(&[]);
    git(&path, &["switch", "-q", "topic"]);
    save(&path, "one");
    let run = ["rebase", "--exec", "false # tests"];
    stops(&path, &[&run[..], &["main"]].concat());
    let paused = at(&path);
    assert_eq!(paused.what.as_deref(), Some("false # tests"));
    assert_eq!((paused.step, paused.state), (Some((2, 2)), State::Command));
    git(&path, &["rebase", "--abort"]);
    stops(
        &path,
        &[&run[..], &["--reschedule-failed-exec", "main"]].concat(),
    );
    assert_eq!(at(&path).state, State::Failed);
    assert_eq!(at(&path).step, Some((2, 2)));
}

#[test]
fn a_rebase_that_goes_by_patches_is_read_as_well() {
    let (_dir, path) = repository(&["one", "two"]);
    git(&path, &["switch", "-q", "topic"]);
    stops(&path, &["rebase", "--apply", "main"]);
    assert_eq!(stands(&path), (Some((1, 2)), State::Conflict, "one".into()));
    assert_eq!(at(&path).branch.as_deref(), Some("topic"));
    write(&path, "file", "main");
    git(&path, &["add", "file"]);
    assert_eq!(stands(&path), (Some((1, 2)), State::Empty, "one".into()));
}

#[test]
fn a_row_of_picks_goes_on_without_leaving_one_out() {
    let (_dir, path) = repository(&["one", "two", "three"]);
    git(&path, &["switch", "-q", "topic"]);
    save(&path, "new");
    save(&path, "last");
    git(&path, &["switch", "-q", "main"]);
    stops(&path, &["cherry-pick", "main..topic"]);
    assert_eq!(stands(&path), (Some((1, 5)), State::Conflict, "one".into()));
    // Committed by hand, Git has no mark of a pick any more.
    write(&path, "file", "own");
    git(&path, &["commit", "-qam", "own"]);
    let paused = at(&path);
    assert_eq!(
        (paused.kind, paused.state),
        (Kind::CherryPick, State::Ready)
    );
    assert_eq!((paused.step, paused.skips), (Some((1, 5)), false));
    go_on(&path, Kind::CherryPick).unwrap_err();
    assert_eq!(stands(&path), (Some((2, 5)), State::Conflict, "two".into()));
    write(&path, "file", "own");
    git(&path, &["add", "file"]);
    assert_eq!(stands(&path), (Some((2, 5)), State::Empty, "two".into()));
    plan(&path, Leave::Skip).unwrap().run(&path).unwrap_err();
    // One that was skipped left no trace.
    assert_eq!(
        stands(&path),
        (Some((2, 4)), State::Conflict, "three".into())
    );
    write(&path, "file", "third");
    git(&path, &["add", "file"]);
    assert_eq!(at(&path).state, State::Ready);
    write(&path, "new", "mine");
    go_on(&path, Kind::CherryPick).unwrap_err();
    // Git's own `--continue` would go on with the last one here.
    assert_eq!(stands(&path), (Some((3, 4)), State::Failed, "new".into()));
    go_on(&path, Kind::CherryPick).unwrap_err();
    assert_eq!(stands(&path), (Some((3, 4)), State::Failed, "new".into()));
    fs::write(
        path.join(".git/sequencer/opts"),
        "[options]\n\tsignoff = true\n",
    )
    .unwrap();
    assert_eq!(at(&path).state, State::Unapplied);
    let refused = go_on(&path, Kind::CherryPick).unwrap_err().to_string();
    assert!(refused.contains("would go on without it"), "{refused}");
    fs::rename(path.join(".git/sequencer/opts"), path.join(".git/opts")).unwrap();
    fs::rename(path.join("new"), path.join("moved")).unwrap();
    go_on(&path, Kind::CherryPick).unwrap();
    assert_eq!(read(&path).unwrap(), None);
    assert_eq!(subjects(&path), "last new three own main base");
}

#[test]
fn a_single_pick_a_revert_a_merge_and_a_patch_are_read() {
    let (_dir, path) = repository(&["one"]);
    let topic = git(&path, &["rev-parse", "topic"]);
    stops(&path, &["cherry-pick", &topic]);
    assert_eq!(stands(&path), (None, State::Conflict, "one".into()));
    git(&path, &["cherry-pick", "--abort"]);
    git(&path, &["config", "gpg.program", "no-such-program"]);
    stops(&path, &["revert", "--no-edit", "topic"]);
    let paused = at(&path);
    assert_eq!((paused.kind, paused.state), (Kind::Revert, State::Conflict));
    git(&path, &["revert", "--abort"]);
    git(&path, &["switch", "-q", "topic"]);
    save(&path, "clean");
    git(&path, &["switch", "-q", "main"]);
    // Git can't sign here, and does not say later that the changes were never in conflict.
    stops(&path, &["cherry-pick", "-S", "topic"]);
    assert_eq!(stands(&path), (None, State::Failed, "clean".into()));
    go_on(&path, Kind::CherryPick).unwrap();
    assert_eq!(subjects(&path), "clean main base");

    stops(&path, &["merge", "topic"]);
    assert_eq!(stands(&path), (None, State::Conflict, String::new()));
    write(&path, "file", "main");
    git(&path, &["add", "file"]);
    // A merge that changes nothing is one all the same.
    let paused = at(&path);
    assert_eq!((paused.state, paused.skips), (State::Ready, false));
    git(&path, &["merge", "--abort"]);

    git(&path, &["format-patch", "-q", "-1", "-o", ".git", &topic]);
    stops(&path, &["am", ".git/0001-one.patch"]);
    let paused = at(&path);
    assert_eq!((paused.kind, paused.state), (Kind::Am, State::Unapplied));
    assert_eq!(
        (paused.step, paused.what),
        (Some((1, 1)), Some("one".into()))
    );
    plan(&path, Leave::Skip).unwrap().run(&path).unwrap();
    assert_eq!(read(&path).unwrap(), None);
}

#[test]
fn what_is_lost_is_named_and_only_that_is_done() {
    let (_dir, path) = repository(&["one", "two"]);
    git(&path, &["switch", "-q", "topic"]);
    save(&path, "tracked");
    let before = git(&path, &["rev-parse", "HEAD"]);
    stops(&path, &["rebase", "main"]);
    write(&path, "tracked", "edited in between");
    write(&path, "untracked", "mine");
    let shown = plan(&path, Leave::Skip).unwrap();
    assert_eq!(shown.files, ["file"]);
    // `tracked` comes with the last step, so it is not there to be lost yet.
    write(&path, "base", "edited");
    let refused = shown.run(&path).unwrap_err().to_string();
    assert!(refused.contains("nothing was done"), "{refused}");
    let shown = plan(&path, Leave::Skip).unwrap();
    assert_eq!(shown.files, ["base", "file"]);
    // The next edit of a file that was named does not go with it.
    write(&path, "base", "edited once more");
    shown.run(&path).unwrap_err();
    assert_eq!(
        fs::read_to_string(path.join("base")).unwrap(),
        "edited once more\n"
    );
    git(&path, &["checkout", "-q", "base"]);

    write(&path, "file", "own");
    git(&path, &["commit", "-qam", "own"]);
    let shown = plan(&path, Leave::Abort).unwrap();
    assert!(
        shown.undone.as_ref().unwrap().ends_with(" own"),
        "{shown:?}"
    );
    assert!(shown.files.is_empty());
    // An abort would go back over it without a word if it is ignored.
    fs::write(path.join(".git/info/exclude"), "tracked\n").unwrap();
    let refused = shown.run(&path).unwrap_err().to_string();
    assert!(
        refused.contains("ignored files of yours: tracked."),
        "{refused}"
    );
    fs::rename(path.join("tracked"), path.join("moved")).unwrap();
    shown.run(&path).unwrap();
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&path, &["branch", "--show-current"]), "topic");
    assert_eq!(
        fs::read_to_string(path.join("untracked")).unwrap(),
        "mine\n"
    );
    assert!(plan(&path, Leave::Abort).is_err());
}

#[test]
fn a_pick_that_is_skipped_or_aborted_keeps_other_edits() {
    let (_dir, path) = repository(&["one", "two"]);
    stops(&path, &["cherry-pick", "main..topic"]);
    write(&path, "base", "edited");
    let shown = plan(&path, Leave::Skip).unwrap();
    assert_eq!(shown.files, ["file"]);
    shown.run(&path).unwrap_err();
    assert_eq!(at(&path).step, Some((1, 1)));
    let shown = plan(&path, Leave::Abort).unwrap();
    assert_eq!(shown.undone, None);
    shown.run(&path).unwrap();
    assert_eq!(fs::read_to_string(path.join("base")).unwrap(), "edited\n");
}

#[test]
fn an_abort_says_when_the_commits_made_so_far_stay() {
    let (_dir, path) = repository(&[]);
    git(&path, &["switch", "-q", "topic"]);
    save(&path, "one");
    write(&path, "file", "two");
    git(&path, &["commit", "-qam", "two"]);
    save(&path, "three");
    git(&path, &["switch", "-q", "main"]);
    stops(&path, &["cherry-pick", "main..topic"]);
    let shown = plan(&path, Leave::Abort).unwrap();
    assert!(shown.undone.is_some() && !shown.stays);
    // Git goes back from nothing that the user built on.
    write(&path, "file", "own");
    git(&path, &["commit", "-qam", "own"]);
    let shown = plan(&path, Leave::Abort).unwrap();
    assert!(shown.undone.is_none() && shown.stays);
    shown.run(&path).unwrap();
    assert_eq!(read(&path).unwrap(), None);
    assert_eq!(subjects(&path), "own one main base");
}
