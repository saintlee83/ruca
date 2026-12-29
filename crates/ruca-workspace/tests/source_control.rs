//! What Source Control's actions do to a real repository, and leave alone in it.
use ruca_workspace::{
    BranchAction, Store, canonical_path, change_branch,
    index::{
        conflict::{Resolution, resolve, unmerged},
        local_files::{discard, discard_files, nested_repositories},
    },
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use ruca_workspace::{
    commit_staged,
    index::{
        SequenceOperation,
        conflict::{
            markers::{self, Left},
            resolve_with,
        },
        paused::sides,
        stage_worktree,
    },
    stage_paths,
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
fn a_discard_of_files_leaves_an_untracked_one_that_became_a_folder() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    fs::write(repo.join("other"), "edited\n")?;
    fs::write(repo.join("meant"), "text\n")?;
    git(&repo, &["add", "--intent-to-add", "meant"]);
    fs::remove_file(repo.join("meant"))?;
    for name in ["new", "meant"] {
        fs::create_dir(repo.join(name))?;
        fs::write(repo.join(name).join("notes"), "only copy\n")?;
        let refused = discard_files(&store, &repo, &paths(&["other", name])).unwrap_err();
        let refused = refused.to_string();
        assert!(refused.starts_with("Nothing was discarded."), "{refused}");
        assert_eq!(
            fs::read_to_string(repo.join(name).join("notes"))?,
            "only copy\n"
        );
        assert_eq!(fs::read_to_string(repo.join("other"))?, "edited\n");
    }
    fs::write(repo.join("file"), "edited\n")?;
    fs::write(repo.join("scratch"), "text\n")?;
    discard_files(&store, &repo, &paths(&["other", "file", "scratch"]))?;
    assert!(!repo.join("scratch").exists());
    assert_eq!(fs::read_to_string(repo.join("file"))?, "base\n");
    // The command line names a folder and means it.
    discard(&store, &repo, &paths(&["new"]))?;
    assert!(!repo.join("new").exists());
    Ok(())
}

#[test]
fn a_discard_of_files_leaves_a_folder_whose_files_git_knows_by_now() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    fs::write(repo.join("other"), "edited\n")?;
    fs::remove_file(repo.join("file"))?;
    for name in ["file", "new"] {
        let notes = repo.join(name).join("notes");
        fs::create_dir(repo.join(name))?;
        fs::write(&notes, "staged\n")?;
        git(&repo, &["add", name]);
        fs::write(&notes, "only copy\n")?;
        let refused = discard_files(&store, &repo, &paths(&["other", name])).unwrap_err();
        let refused = refused.to_string();
        assert!(refused.starts_with("Nothing was discarded."), "{refused}");
        assert_eq!(fs::read_to_string(&notes)?, "only copy\n");
        assert_eq!(fs::read_to_string(repo.join("other"))?, "edited\n");
        // The command line names a folder and means it.
        discard(&store, &repo, &paths(&[name]))?;
        assert_eq!(fs::read(&notes)?.trim_ascii(), b"staged");
    }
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

/// Leaves `path` in conflict as `sides` say, each the mode of a stage of the index.
fn conflict(repo: &Path, path: &str, sides: &[(&str, u8)]) -> io::Result<()> {
    let blob = git(repo, &["hash-object", "-w", "file"]);
    let mut lines = format!("0 {}\t{path}\n", "0".repeat(40));
    for (mode, stage) in sides {
        lines += &format!("{mode} {} {stage}\t{path}\n", blob.trim());
    }
    let mut child = Command::new("git")
        .current_dir(repo)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    io::Write::write_all(&mut child.stdin.take().unwrap(), lines.as_bytes())?;
    assert!(child.wait()?.success());
    Ok(())
}

#[test]
fn a_settled_file_keeps_its_mode_where_the_filesystem_has_none() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    git(&repo, &["config", "core.fileMode", "false"]);
    git(&repo, &["config", "core.symlinks", "false"]);
    git(&repo, &["config", "core.sparseCheckout", "true"]);
    fs::create_dir_all(repo.join(".git/info"))?;
    fs::write(repo.join(".git/info/sparse-checkout"), "/file\n")?;
    let both = Resolution::MarkResolved;
    for (path, mode, stages, choice) in [
        ("run.sh", "100755", &[1, 2, 3][..], both),
        ("link", "120000", &[1, 2, 3], both),
        ("kept.sh", "100755", &[1, 3], Resolution::KeepFile),
    ] {
        let sides: Vec<_> = stages.iter().map(|stage| (mode, *stage)).collect();
        conflict(&repo, path, &sides)?;
        fs::write(repo.join(path), "settled")?;
        resolve(&store, &repo, Path::new(path), choice)?;
        let staged = git(&repo, &["ls-files", "-s", path]);
        assert!(staged.starts_with(mode), "{path}: {staged}");
        assert_eq!(git(&repo, &["show", &format!(":{path}")]), "settled");
    }
    assert!(unmerged(&repo)?.is_empty());
    Ok(())
}

#[test]
fn a_file_whose_folder_is_a_file_now_can_be_left_deleted() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    conflict(&repo, "folder/gone", &[("100644", 1)])?;
    fs::write(repo.join("folder"), "a file\n")?;
    let gone = Path::new("folder/gone");
    resolve(&store, &repo, gone, Resolution::KeepDeletion)?;
    assert!(unmerged(&repo)?.is_empty());
    assert_eq!(fs::read_to_string(repo.join("folder"))?, "a file\n");
    Ok(())
}

#[test]
fn a_file_that_both_sides_have_can_be_left_deleted_once_it_is_gone() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    for (path, stages) in [("changed", &[1, 2, 3][..]), ("added", &[2, 3])] {
        let sides: Vec<_> = stages.iter().map(|stage| ("100644", *stage)).collect();
        conflict(&repo, path, &sides)?;
        let settle = || resolve(&store, &repo, Path::new(path), Resolution::KeepDeletion);
        // One that is there is never deleted by this.
        fs::write(repo.join(path), "merged\n")?;
        assert!(settle().is_err());
        assert_eq!(fs::read_to_string(repo.join(path))?, "merged\n");
        fs::remove_file(repo.join(path))?;
        settle()?;
        assert_eq!(git(&repo, &["ls-files", "-s", path]), "");
    }
    Ok(())
}

#[test]
fn names_with_joiners_are_settled_and_discarded_but_none_that_is_git_s_folder() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    let names = [
        "\u{645}\u{6cc}\u{200c}\u{62e}",
        "\u{1f468}\u{200d}\u{1f4bb}",
    ];
    for name in names {
        conflict(&repo, name, &[("100644", 1), ("100644", 2), ("100644", 3)])?;
        fs::write(repo.join(name), "settled\n")?;
        resolve(&store, &repo, Path::new(name), Resolution::MarkResolved)?;
        git(&repo, &["rm", "-q", "--cached", name]);
    }
    discard(&store, &repo, &paths(&names))?;
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    for name in [".g\u{200c}it/config", ".git\u{200d}/config"] {
        let refused = discard(&store, &repo, &paths(&[name])).unwrap_err();
        assert!(refused.to_string().contains("protected"), "{refused}");
    }
    Ok(())
}

#[test]
fn a_lock_that_was_left_behind_is_named() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    conflict(
        &repo,
        "file",
        &[("100644", 1), ("100644", 2), ("100644", 3)],
    )?;
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, "")?;
    let file = Path::new("file");
    let refused = resolve(&store, &repo, file, Resolution::MarkResolved).unwrap_err();
    let refused = refused.to_string();
    let named = refused.contains("If no Git command is running, delete ");
    assert!(named && refused.contains("index.lock"), "{refused}");
    fs::remove_file(lock)?;
    resolve(&store, &repo, file, Resolution::MarkResolved)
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

/// What was left of a conflict where this refused to settle one.
#[track_caller]
fn left(done: io::Result<()>) -> Left {
    let error = done.unwrap_err();
    let left = markers::why(&error).unwrap_or_else(|| panic!("{error}"));
    left.clone()
}

/// [`conflicting`], in the middle of the merge of `side`.
fn merging() -> io::Result<(tempfile::TempDir, PathBuf, Store)> {
    let (dir, repo, store) = conflicting()?;
    let side = git(&repo, &["rev-parse", "side"]);
    let commit = side.trim();
    change_branch(&repo, BranchAction::Merge { commit }).unwrap_err();
    Ok((dir, repo, store))
}

const MARKED: &str = "<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";
const SIDES: [(&str, u8); 3] = [("100644", 1), ("100644", 2), ("100644", 3)];

#[test]
fn no_way_to_stage_calls_a_file_with_conflict_markers_resolved() -> io::Result<()> {
    let (_dir, repo, store) = merging()?;
    let side = git(&repo, &["rev-parse", "side"]);
    conflict(&repo, "folder/deep", &SIDES)?;
    fs::create_dir(repo.join("folder"))?;
    fs::write(repo.join("folder/deep"), MARKED)?;
    fs::write(repo.join("other"), "edited\n")?;
    let file = Path::new("file");
    let found = left(resolve(&store, &repo, file, Resolution::MarkResolved));
    let end = format!(">>>>>>> {}", side.trim());
    let lines = [(1, "<<<<<<< HEAD".into()), (3, "=======".into()), (5, end)];
    assert_eq!(found.lines, lines);
    for (named, of) in [("file", "file"), ("folder", "folder/deep")] {
        let refused = left(stage_paths(&repo, &paths(&["other", named]), true));
        assert_eq!(refused.path, of);
        assert!(refused.to_string().contains("in line 1 and "));
    }
    stage_worktree(&store, &repo, Some(&paths(&["file"])))?;
    assert_eq!(
        git(&repo, &["diff", "--cached", "--name-only", "other"]),
        ""
    );
    stage_worktree(&store, &repo, None)?;
    // Neither a commit nor the end of the merge takes them in.
    commit_staged(&repo, "Merge").unwrap_err();
    let go_on = BranchAction::Continue(SequenceOperation::Merge);
    change_branch(&repo, go_on).unwrap_err();
    let status = git(&repo, &["status", "--porcelain"]);
    assert_eq!(status, "UU file\nUU folder/deep\nM  other\n");
    // Without the markers it is settled as ever.
    fs::write(repo.join("file"), "both\n")?;
    resolve(&store, &repo, file, Resolution::MarkResolved)?;
    fs::write(repo.join("folder/deep"), "both\n")?;
    stage_paths(&repo, &paths(&["folder"]), true)?;
    assert!(unmerged(&repo)?.is_empty());
    Ok(())
}

#[test]
fn a_file_with_markers_is_only_settled_as_it_was_shown() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    conflict(&repo, "kept", &[("100644", 1), ("100644", 3)])?;
    fs::write(repo.join("kept"), MARKED)?;
    let keep = Resolution::KeepFile;
    let seen = left(resolve(&store, &repo, Path::new("kept"), keep));
    fs::write(repo.join("kept"), format!("{MARKED}more\n"))?;
    // The lines are the same, and the rest of the file is not.
    let now = left(resolve_with(&store, &repo, keep, &seen));
    assert_eq!(now.lines, seen.lines);
    assert_eq!(unmerged(&repo)?.len(), 1);
    resolve_with(&store, &repo, keep, &now)?;
    assert_eq!(git(&repo, &["show", ":kept"]), format!("{MARKED}more\n"));
    // To delete the file needs no question about its text.
    conflict(&repo, "gone", &[("100644", 1), ("100644", 3)])?;
    fs::write(repo.join("gone"), MARKED)?;
    let gone = Path::new("gone");
    resolve(&store, &repo, gone, Resolution::KeepDeletion)?;
    assert!(!repo.join("gone").exists());
    Ok(())
}

#[test]
fn markers_are_found_in_every_encoding_and_a_text_about_them_is_told_apart() -> io::Result<()> {
    let (_dir, repo, store) = repository()?;
    let settle = |name: &str, bytes: &[u8]| {
        conflict(&repo, name, &SIDES)?;
        fs::write(repo.join(name), bytes)?;
        resolve(&store, &repo, Path::new(name), Resolution::MarkResolved)
    };
    let little: Vec<u8> = MARKED.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let big: Vec<u8> = MARKED.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let marked: [(&str, &[u8]); 9] = [
        ("marked", MARKED.as_bytes()),
        ("little", &[b"\xff\xfe", &little[..]].concat()),
        ("big", &big),
        ("latin", &[b"caf\xe9\r\n", MARKED.as_bytes()].concat()),
        ("begun", b"<<<<<<< a\nmine\n"),
        ("ended", b"text\r\n>>>>>>>\r\n"),
        ("parted", b"mine\r\n=======\r\ntheirs\r\n"),
        ("based", b"mine\n||||||| 1234567\nold\n"),
        ("last", b"mine\n======="),
    ];
    for (name, bytes) in marked {
        assert!(!left(settle(name, bytes)).lines.is_empty(), "{name}");
    }
    for (name, bytes) in [
        ("picture", &b"\0\x01\xff"[..]),
        ("headings", b"Contents\n========\nTable\n=====\n"),
        ("quoted", b"> > > a\n>>>>>> b\n>>>>>>>b\n"),
    ] {
        settle(name, bytes)?;
    }
    // A side has the line in its own text. Of one that begins a conflict nobody can be sure.
    let about = "Git ends it with this line:\n>>>>>>> theirs\n";
    fs::write(repo.join("file"), about)?;
    settle("about", about.as_bytes())?;
    // A heading can be as long as a marker, but there is one line more than any side has.
    fs::write(repo.join("file"), "Changes\n=======\n")?;
    settle("changes", b"Changes\n=======\nboth\n")?;
    let changes = b"Changes\n=======\nmine\n=======\ntheirs\n";
    let lines = left(settle("changes", changes)).lines;
    assert_eq!(lines, [(2, "=======".into()), (4, "=======".into())]);
    let about = format!("Git writes this:\n{MARKED}");
    fs::write(repo.join("file"), &about)?;
    let lines = left(settle("example", about.as_bytes())).lines;
    assert_eq!(lines, [(2, "<<<<<<< a".into())]);
    // Nor of what is too long to be searched.
    conflict(&repo, "long", &SIDES)?;
    fs::File::create(repo.join("long"))?.set_len(64 * 1024 * 1024 + 1)?;
    let long = Path::new("long");
    let refused = left(resolve(&store, &repo, long, Resolution::MarkResolved));
    assert!(refused.to_string().contains("too large to search"));
    Ok(())
}

#[test]
fn a_command_takes_more_names_than_fit_on_its_line() -> io::Result<()> {
    let (_dir, repo, _store) = repository()?;
    let blob = git(&repo, &["hash-object", "file"]);
    let names: Vec<_> = (0..20_000)
        .map(|n| format!("{n:05}{}", "x".repeat(195)))
        .collect();
    let lines = names
        .iter()
        .map(|name| format!("100644 {}\t{name}\n", blob.trim()));
    let mut child = Command::new("git")
        .current_dir(&repo)
        .args(["update-index", "--add", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    let lines: String = lines.collect();
    io::Write::write_all(&mut child.stdin.take().unwrap(), lines.as_bytes())?;
    assert!(child.wait()?.success());
    let names: Vec<_> = names.iter().map(PathBuf::from).collect();
    stage_paths(&repo, &names, false)?;
    assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "");
    Ok(())
}

#[test]
fn the_sides_of_a_conflict_have_the_names_of_what_they_are() -> io::Result<()> {
    let (_dir, repo, _store) = conflicting()?;
    let short = |of: &str| git(&repo, &["rev-parse", "--short", of]).trim().to_owned();
    let id = |of: &str| git(&repo, &["rev-parse", of]).trim().to_owned();
    let (main, side) = (short("main"), short("side"));
    let check = |current: [&str; 2], incoming: [&str; 2]| {
        let found = sides(&repo).unwrap().expect("sides");
        let found = [found.current, found.incoming];
        let told = found
            .each_ref()
            .map(|side| [side.name.as_str(), &side.about]);
        assert_eq!(told, [current, incoming]);
    };
    assert_eq!(sides(&repo)?, None);
    let on = ["main", "the branch you are on"];
    let commit = &*id("side");
    change_branch(&repo, BranchAction::Merge { commit }).unwrap_err();
    let merged = format!("the commit that is merged: {side} side");
    check(on, ["side", &merged]);
    git(&repo, &["merge", "--abort"]);

    // In a rebase the user's own commit is the incoming one.
    let onto = format!("where the commits of main are moved to, {side} side");
    let own = format!("your commit that is moved: {main} main");
    for how in ["--merge", "--apply"] {
        let rebase = ["rebase", how, "side"];
        let rebase = Command::new("git")
            .current_dir(&repo)
            .args(rebase)
            .output()?;
        assert!(!rebase.status.success());
        check(["side", &onto], ["main", &own]);
        git(&repo, &["rebase", "--abort"]);
    }

    change_branch(&repo, BranchAction::CherryPick { commit }).unwrap_err();
    let picked = format!("the commit that is picked: {side} side");
    check(on, [&side, &picked]);
    git(&repo, &["cherry-pick", "--abort"]);

    fs::write(repo.join("file"), "later\n")?;
    git(&repo, &["commit", "-qam", "later"]);
    let commit = &*id("main~1");
    change_branch(&repo, BranchAction::Revert { commit }).unwrap_err();
    let before = format!("the text without the commit that is reverted: {main} main");
    check(on, [&format!("before {main}"), &before]);
    git(&repo, &["revert", "--abort"]);

    git(&repo, &["switch", "-q", "--detach"]);
    let commit = &*id("side");
    change_branch(&repo, BranchAction::Merge { commit }).unwrap_err();
    let head = short("HEAD");
    let here = format!("the commit you are on: {head} later");
    check([&head, &here], ["side", &merged]);
    Ok(())
}

/// The names of both sides, as far as anybody can tell.
fn names(repo: &Path) -> Option<[String; 2]> {
    let found = sides(repo).unwrap()?;
    Some([found.current.name, found.incoming.name])
}

#[test]
fn a_side_only_has_the_name_of_what_it_surely_is() -> io::Result<()> {
    let (_dir, repo, _store) = conflicting()?;
    let id = |of: &str| git(&repo, &["rev-parse", of]).trim().to_owned();
    let stops = |args: &[&str]| {
        let mut git = Command::new("git");
        let done = git.current_dir(&repo).args(args).output().unwrap();
        assert!(!done.status.success(), "{args:?}");
    };
    let named = |current: &str, incoming: &str| Some([current.to_owned(), incoming.to_owned()]);
    // Other branches at the same commit are not what the user merged or rebased onto.
    git(&repo, &["branch", "agent", "main"]);
    git(&repo, &["branch", "another", "side"]);
    let (main, side) = (id("main"), id("side"));
    let short = git(&repo, &["rev-parse", "--short", "side"]);
    let short = short.trim();
    for onto in ["main", &main] {
        stops(&["rebase", onto, "side"]);
        assert_eq!(names(&repo), named("main", "side"));
        git(&repo, &["rebase", "--abort"]);
    }
    git(&repo, &["switch", "-q", "main"]);
    for (of, name) in [("side", "side"), (&side, short)] {
        stops(&["merge", of]);
        assert_eq!(names(&repo), named("main", name));
        git(&repo, &["merge", "--abort"]);
    }

    // Of several that are merged at once, the last one is in conflict.
    git(&repo, &["switch", "-qc", "first", "main~1"]);
    fs::write(repo.join("other"), "first\n")?;
    git(&repo, &["commit", "-qam", "first"]);
    git(&repo, &["switch", "-q", "main"]);
    stops(&["merge", "first", "side"]);
    assert_eq!(names(&repo), named("main", "side"));
    let about = sides(&repo)?.unwrap().current.about;
    assert!(about.ends_with("with what is merged into it already"));
    git(&repo, &["reset", "-q", "--hard"]);

    // Where a rebase stopped for the user to change a commit, that commit is in no conflict.
    let editor = "sequence.editor=sed -i.bak s/^pick/edit/";
    git(&repo, &["-c", editor, "rebase", "-qi", "main", "first"]);
    conflict(&repo, "other", &SIDES)?;
    assert_eq!(names(&repo), None);
    git(&repo, &["reset", "-q", "--hard"]);
    stops(&["cherry-pick", &side]);
    assert_eq!(names(&repo), named("main", short));
    git(&repo, &["rebase", "--abort"]);

    // Without a commit there is only Git's list to tell which one is picked. After a commit by
    // hand its first step is over.
    git(&repo, &["switch", "-q", "main"]);
    stops(&["cherry-pick", "--no-commit", "side", "first"]);
    assert_eq!(names(&repo), named("main", short));
    git(&repo, &["cherry-pick", "--quit"]);
    git(&repo, &["reset", "-q", "--hard"]);
    stops(&["cherry-pick", "side", "first"]);
    assert_eq!(names(&repo), named("main", short));
    git(&repo, &["commit", "-qam", "by hand"]);
    conflict(&repo, "other", &SIDES)?;
    assert_eq!(names(&repo), None);
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn a_conflict_in_a_file_whose_name_is_no_text_is_not_staged_unseen() -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let (_dir, repo, _store) = repository()?;
    let name = Path::new(std::ffi::OsStr::from_bytes(b"folder/caf\xe9"));
    let commit = |text: &str| {
        fs::write(repo.join(name), text)?;
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", text]);
        io::Result::Ok(())
    };
    fs::create_dir(repo.join("folder"))?;
    commit("base")?;
    git(&repo, &["switch", "-qc", "side"]);
    commit("side")?;
    git(&repo, &["switch", "-q", "main"]);
    commit("main")?;
    let side = git(&repo, &["rev-parse", "side"]);
    let commit = side.trim();
    change_branch(&repo, BranchAction::Merge { commit }).unwrap_err();
    for named in [name, Path::new("folder")] {
        let refused = stage_paths(&repo, &[named.to_owned()], true);
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("cannot read a file of this name"));
    }
    assert_eq!(unmerged(&repo)?.len(), 1);
    Ok(())
}
