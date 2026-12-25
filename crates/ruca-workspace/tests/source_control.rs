//! What Source Control's actions do to a real repository, and leave alone in it.
use ruca_workspace::{
    BranchAction, Store, canonical_path, change_branch,
    index::{
        conflict::unmerged,
        local_files::{discard, nested_repositories},
    },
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

#[test]
fn a_refused_switch_leaves_no_new_branch_and_no_branch_is_taken_over() -> io::Result<()> {
    let (_dir, repo, _store) = repository()?;
    let base = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("file"), "next\n")?;
    git(&repo, &["commit", "-qam", "next"]);
    fs::write(repo.join("file"), "edited\n")?;
    let create = |name: &str| {
        let start = base.trim();
        change_branch(&repo, BranchAction::CreateAndSwitch { name, start })
    };
    let refused = create("side").unwrap_err().to_string();
    assert!(refused.contains("would be overwritten"), "{refused}");
    assert_eq!(
        git(&repo, &["branch", "--format=%(refname:short)"]),
        "main\n"
    );
    // The same name works once nothing is in the way.
    git(&repo, &["restore", "file"]);
    assert_eq!(create("side")?, base.trim());
    assert_eq!(git(&repo, &["branch", "--show-current"]), "side\n");
    // A branch that was there keeps its commits.
    let main = git(&repo, &["rev-parse", "main"]);
    let refused = create("main").unwrap_err().to_string();
    assert!(refused.contains("already exists"), "{refused}");
    assert_eq!(git(&repo, &["rev-parse", "main"]), main);
    Ok(())
}

#[test]
fn repositories_among_the_files_are_found_where_a_discard_refuses_them() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    // What `git worktree remove` or a deleted clone can leave: Git lists the files in it.
    fs::create_dir_all(repo.join("lib/stale/src"))?;
    fs::write(repo.join("lib/stale/.git"), "gitdir: missing\n")?;
    fs::write(repo.join("lib/stale/src/work"), "only copy\n")?;
    git(&repo, &["init", "-q", "--bare", "bare.git"]);
    fs::write(repo.join("lib/scratch"), "text\n")?;
    let listed = git(&repo, &["ls-files", "--others", "-z"]);
    let files: Vec<String> = listed.split_terminator('\0').map(str::to_owned).collect();
    assert!(
        files.contains(&"lib/stale/src/work".into()) && files.contains(&"bare.git/HEAD".into())
    );
    let found = nested_repositories(&repo, &files);
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        ["bare.git", "lib/stale"]
    );
    for name in ["lib/stale/src/work", "bare.git/HEAD"] {
        assert!(discard(&store, &repo, &paths(&["lib/scratch", name])).is_err());
    }
    assert!(repo.join("lib/scratch").exists());
    discard(&store, &repo, &paths(&["lib/scratch"]))?;
    assert!(repo.join("lib/stale/src/work").exists());
    Ok(())
}

#[test]
fn unmerged_paths_have_the_letters_git_status_gives_them() -> io::Result<()> {
    let (_dir, repo, _store) = repository()?;
    let names = ["both", "ours gone", "theirs-gone", "moved"];
    for name in names {
        fs::write(repo.join(name), format!("{name} one\ntwo\n{name} three\n"))?;
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "more"]);
    for (branch, gone) in [("side", "theirs-gone"), ("main", "ours gone")] {
        if branch == "side" {
            git(&repo, &["switch", "-qc", "side"]);
        } else {
            git(&repo, &["switch", "-q", "main"]);
        }
        git(&repo, &["rm", "-q", gone]);
        git(&repo, &["mv", "moved", &format!("moved-{branch}")]);
        for name in ["both", "ours gone", "theirs-gone", "\u{d55c}\u{ae00} added"] {
            if name != gone {
                fs::write(
                    repo.join(name),
                    format!("{name} one\n{branch}\n{name} three\n"),
                )?;
            }
        }
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", branch]);
    }
    assert!(unmerged(&repo)?.is_empty());
    let merge = Command::new("git")
        .current_dir(&repo)
        .args(["merge", "-q", "side"])
        .output()?;
    assert!(!merge.status.success());
    let status = git(&repo, &["status", "--porcelain", "--no-renames", "-z"]);
    let mut wanted: Vec<_> = (status.split_terminator('\0'))
        .map(|row| (row[3..].to_owned(), row[..2].to_owned()))
        .collect();
    wanted.sort();
    let found: Vec<_> = (unmerged(&repo)?.into_iter())
        .map(|(path, conflict)| (path, conflict.code.to_owned()))
        .collect();
    assert_eq!(found, wanted);
    assert_eq!(found.len(), 7);
    Ok(())
}
