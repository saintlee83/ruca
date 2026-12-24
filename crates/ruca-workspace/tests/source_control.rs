//! What Source Control's actions do to a real repository, and leave alone in it.
use ruca_workspace::{Store, canonical_path, index::local_files::discard};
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
