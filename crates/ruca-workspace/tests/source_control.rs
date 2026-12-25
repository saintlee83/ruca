//! What Source Control's actions do to a real repository, and leave alone in it.
use ruca_workspace::{
    BranchAction, Store, canonical_path, change_branch, index::local_files::discard,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// A repository with `file` and `other` committed, and a profile beside it.
fn repository() -> io::Result<(tempfile::TempDir, PathBuf, Store)> {
    let dir = tempfile::tempdir()?;
    let root = canonical_path(dir.path())?;
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&repo, &["config", key, value]);
    }
    fs::write(repo.join("file"), "base\n")?;
    fs::write(repo.join("other"), "base\n")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    let store = Store::new(root.join("profile"));
    Ok((dir, repo, store))
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn a_discard_keeps_the_files_of_a_folder_that_took_a_deleted_file_s_place() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    fs::write(repo.join("other"), "edited\n")?;
    fs::remove_file(repo.join("file"))?;
    fs::create_dir_all(repo.join("file/deep"))?;
    fs::write(repo.join("file/deep/notes"), "only copy\n")?;
    // The question named `file` alone, and nothing said that `file/deep/notes` would go too.
    let refused = discard(&store, &repo, &paths(&["other", "file"])).unwrap_err();
    assert!(refused.to_string().contains("where file was"), "{refused}");
    assert_eq!(
        fs::read_to_string(repo.join("file/deep/notes"))?,
        "only copy\n"
    );
    assert_eq!(fs::read_to_string(repo.join("other"))?, "edited\n");
    // Discarding both puts the file back.
    discard(&store, &repo, &paths(&["other", "file", "file/deep/notes"]))?;
    assert_eq!(fs::read_to_string(repo.join("file"))?, "base\n");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    Ok(())
}

#[test]
fn a_discard_removes_a_file_that_is_only_meant_to_be_added() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    fs::write(repo.join("other"), "edited\n")?;
    fs::write(repo.join("new"), "text\n")?;
    fs::create_dir(repo.join("folder"))?;
    fs::write(repo.join("folder/new"), "text\n")?;
    git(&repo, &["add", "--intent-to-add", "new", "folder"]);
    discard(&store, &repo, &paths(&["new", "other", "folder"]))?;
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    assert!(!repo.join("new").exists());
    Ok(())
}

#[test]
fn a_discard_that_meets_a_conflict_changes_nothing() -> io::Result<()> {
    let (_dir, repo, store) = conflicting()?;
    let side = git(&repo, &["rev-parse", "side"]);
    let merge = BranchAction::Merge {
        commit: side.trim(),
    };
    change_branch(&repo, merge).unwrap_err();
    fs::write(repo.join("new"), "text\n")?;
    let refused = discard(&store, &repo, &paths(&["new", "file"])).unwrap_err();
    assert!(refused.to_string().contains("in conflict"), "{refused}");
    assert_eq!(fs::read_to_string(repo.join("new"))?, "text\n");
    Ok(())
}

#[cfg(unix)]
#[test]
fn names_only_windows_reserves_can_be_discarded_here() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    let names = ["aux.c", "10:30.log", "draft~1", "ends in a dot."];
    for name in names {
        fs::write(repo.join(name), "text\n")?;
    }
    discard(&store, &repo, &paths(&names))?;
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    assert!(discard(&store, &repo, &paths(&[".git/config"])).is_err());
    Ok(())
}

/// A repository on `main`, with a branch `side` that changed `file` differently.
fn conflicting() -> io::Result<(tempfile::TempDir, PathBuf, Store)> {
    let (dir, repo, store) = repository()?;
    git(&repo, &["switch", "-qc", "side"]);
    fs::write(repo.join("file"), "side\n")?;
    git(&repo, &["commit", "-qam", "side"]);
    git(&repo, &["switch", "-q", "main"]);
    fs::write(repo.join("file"), "main\n")?;
    git(&repo, &["commit", "-qam", "main"]);
    Ok((dir, repo, store))
}

#[test]
fn a_merge_or_a_rebase_stopped_by_a_conflict_says_where() -> io::Result<()> {
    let (_dir, repo, _store) = conflicting()?;
    let side = git(&repo, &["rev-parse", "side"]);
    let merge = BranchAction::Merge {
        commit: side.trim(),
    };
    let stopped = change_branch(&repo, merge).unwrap_err().to_string();
    assert!(
        stopped.contains("Merge conflict in file") && stopped.contains("fix conflicts"),
        "{stopped}"
    );
    git(&repo, &["merge", "--abort"]);
    // A rebase says the file on one stream and what to do on the other.
    let rebase = BranchAction::Rebase { base: side.trim() };
    let stopped = change_branch(&repo, rebase).unwrap_err().to_string();
    assert!(
        stopped.contains("Merge conflict in file") && stopped.contains("could not apply"),
        "{stopped}"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn staging_everything_leaves_the_project_s_shared_links_out() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    let project = store.add(&repo)?;
    store.set_shared_links(&project.path, &["deps".into()])?;
    let side = repo.with_file_name("side");
    git(
        &repo,
        &["worktree", "add", "-qb", "side", side.to_str().unwrap()],
    );
    std::os::unix::fs::symlink(repo.join("deps"), side.join("deps"))?;
    fs::write(side.join("new"), "text\n")?;
    fs::write(side.join("file"), "edited\n")?;
    // Naming the listed files, as a filter or a folder does, leaves the link out just the same.
    ruca_workspace::index::stage_worktree(&store, &side, Some(&paths(&["new", "deps"])))?;
    assert_eq!(git(&side, &["diff", "--cached", "--name-only"]), "new\n");
    ruca_workspace::index::stage_worktree(&store, &side, None)?;
    assert_eq!(
        git(&side, &["diff", "--cached", "--name-only"]),
        "file\nnew\n"
    );
    Ok(())
}
