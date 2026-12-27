use super::*;
use crate::index::{
    BranchAction, change_branch,
    remote::force::tests::{clone, git, save},
};

/// `main` on a commit with only `base`, and `side` with what `add` puts there.
fn repository(add: impl FnOnce(&Path)) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    git(
        dir.path(),
        &["init", "-q", "--bare", "-b", "main", "remote.git"],
    );
    let path = clone(dir.path(), "work");
    git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    fs::write(path.join(".gitignore"), "env\nout/\n*.log\n").unwrap();
    save(&path, "base");
    git(&path, &["switch", "-qc", "side"]);
    add(&path);
    git(&path, &["add", "--force", "."]);
    git(&path, &["commit", "-qm", "side"]);
    git(&path, &["switch", "-q", "main"]);
    (dir, path)
}

#[test]
fn an_ignored_file_is_not_overwritten_by_one_that_comes_in() {
    let (_dir, path) = repository(|path| {
        fs::write(path.join("env"), "theirs").unwrap();
        fs::create_dir(path.join("deep")).unwrap();
        fs::write(path.join("deep/a.log"), "theirs").unwrap();
    });
    let side = git(&path, &["rev-parse", "side"]);
    let before = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("env"), "mine").unwrap();
    // A file where a folder is to be.
    fs::write(path.join("deep"), "mine").unwrap();
    fs::write(path.join(".git/info/exclude"), "deep\n").unwrap();
    for action in [
        BranchAction::Merge { commit: &side },
        BranchAction::FastForward { commit: &side },
        BranchAction::Rebase { base: &side },
    ] {
        let refused = change_branch(&path, action).unwrap_err().to_string();
        assert!(refused.contains("yours: deep, env. Move"), "{refused}");
    }
    assert_eq!(fs::read_to_string(path.join("env")).unwrap(), "mine");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), before);
    // Once they are out of the way, it goes on.
    for name in ["env", "deep"] {
        fs::rename(path.join(name), path.join(format!("{name}.log"))).unwrap();
    }
    change_branch(&path, BranchAction::Merge { commit: &side }).unwrap();
    assert_eq!(fs::read_to_string(path.join("env.log")).unwrap(), "mine");
}

#[test]
fn a_rebase_does_not_delete_an_ignored_file_that_a_commit_had_for_a_while() {
    let (_dir, path) = repository(|path| fs::write(path.join("side"), "side").unwrap());
    fs::write(path.join("env"), "by mistake").unwrap();
    git(&path, &["add", "--force", "env"]);
    git(&path, &["commit", "-qm", "env"]);
    git(&path, &["rm", "-q", "env"]);
    git(&path, &["commit", "-qm", "untrack"]);
    fs::write(path.join("env"), "secret").unwrap();
    let side = git(&path, &["rev-parse", "side"]);
    let refused = change_branch(&path, BranchAction::Rebase { base: &side });
    assert!(refused.unwrap_err().to_string().contains(": env. Move"));
    assert_eq!(fs::read_to_string(path.join("env")).unwrap(), "secret");
}

#[test]
fn a_name_in_other_letters_is_the_same_file_where_the_disk_says_so() {
    let (_dir, path) = repository(|path| fs::write(path.join("Env"), "theirs").unwrap());
    fs::write(path.join("env"), "mine").unwrap();
    let side = git(&path, &["rev-parse", "side"]);
    let merged = change_branch(&path, BranchAction::Merge { commit: &side });
    assert_eq!(fs::read_to_string(path.join("env")).unwrap(), "mine");
    // It is another file on Linux.
    assert_eq!(
        merged.is_ok(),
        fs::read_to_string(path.join("Env")).unwrap() == "theirs"
    );
}

#[test]
fn what_git_tracks_or_only_this_side_took_out_is_in_nobodys_way() {
    // A folder of tracked files makes room for a file of its name.
    let (_dir, path) = repository(|path| {
        git(path, &["rm", "-q", "base"]);
        fs::create_dir(path.join("base")).unwrap();
        fs::write(path.join("base/inside"), "theirs").unwrap();
    });
    let side = git(&path, &["rev-parse", "side"]);
    change_branch(&path, BranchAction::Rebase { base: &side }).unwrap();
    // `env` is on both sides, and this one stopped tracking it.
    fs::write(path.join("env"), "secret").unwrap();
    git(&path, &["add", "--force", "env"]);
    git(&path, &["commit", "-qm", "env"]);
    git(&path, &["switch", "-qC", "side"]);
    save(&path, "theirs");
    git(&path, &["switch", "-q", "main"]);
    git(&path, &["rm", "-q", "--cached", "env"]);
    git(&path, &["commit", "-qm", "untrack"]);
    let side = git(&path, &["rev-parse", "side"]);
    // A rebase would check it out, and then delete it.
    let refused = change_branch(&path, BranchAction::Rebase { base: &side });
    assert!(refused.unwrap_err().to_string().contains(": env. Move"));
    change_branch(&path, BranchAction::Merge { commit: &side }).unwrap();
    assert_eq!(fs::read_to_string(path.join("env")).unwrap(), "secret");
}

#[test]
fn changes_that_were_set_aside_and_do_not_fit_back_are_named() {
    let make = || {
        let (dir, path) = repository(|path| fs::write(path.join("base"), "theirs").unwrap());
        save(&path, "own");
        git(&path, &["config", "rebase.autoStash", "true"]);
        let side = git(&path, &["rev-parse", "side"]);
        (dir, path, side)
    };
    let (_dir, path, side) = make();
    // An entry that is there already is not taken for one of these.
    fs::write(path.join("own"), "other").unwrap();
    git(&path, &["stash", "push", "-q", "-m", "autostash"]);
    fs::write(path.join("own"), "edited").unwrap();
    change_branch(&path, BranchAction::Rebase { base: &side }).unwrap();
    assert_eq!(fs::read_to_string(path.join("own")).unwrap(), "edited");

    let (_dir, path, side) = make();
    fs::write(path.join("base"), "mine").unwrap();
    let done = change_branch(&path, BranchAction::Rebase { base: &side });
    let said = done.unwrap_err().to_string();
    assert!(
        said.starts_with("Git finished, but the uncommitted"),
        "{said}"
    );
    let id = git(&path, &["rev-parse", "refs/stash"]);
    assert!(said.contains(&id[..10]), "{said}");
    assert_eq!(git(&path, &["show", "stash@{0}:base"]), "mine");
    assert_eq!(git(&path, &["rev-parse", "HEAD~1"]), side);
}

#[test]
fn a_commit_that_ends_a_merge_names_the_changes_that_do_not_fit_back() {
    let (_dir, path) = repository(|path| {
        fs::write(path.join("base"), "theirs").unwrap();
        fs::write(path.join("both"), "theirs").unwrap();
    });
    save(&path, "both");
    fs::write(path.join("base"), "mine").unwrap();
    git(&path, &["config", "merge.autoStash", "true"]);
    let side = git(&path, &["rev-parse", "side"]);
    change_branch(&path, BranchAction::Merge { commit: &side }).unwrap_err();
    git(&path, &["add", "both"]);
    let said = crate::index::commit_staged(&path, "merged").unwrap();
    assert_eq!(git(&path, &["log", "-1", "--format=%s"]), "merged");
    assert!(said.contains("Git made the commit, but"), "{said}");
    let id = git(&path, &["rev-parse", "refs/stash"]);
    assert!(said.contains(&id[..10]), "{said}");
}
