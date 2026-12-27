//! Which files conflict when a branch is merged with its base, found out beside the checkout.

use super::{command, history::valid_id, line, quiet, root, tip};
use crate::{git, invalid};
use std::{env, fs, io, path::Path, process::Stdio, time::Duration};

const LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq, Eq)]
pub struct Conflicts {
    /// The commit of the base branch it was merged with, made this many seconds after 1970.
    pub base: String,
    pub committed: i64,
    /// How many commits of the base branch are missing.
    pub behind: u64,
    /// Empty when Git merges the two without help.
    pub files: Vec<String>,
}

fn here(path: &Path, id: &str) -> io::Result<bool> {
    let mut look = command(path);
    look.args(["cat-file", "-e", &format!("{id}^{{commit}}")]);
    Ok(valid_id(id) && look.stderr(Stdio::null()).status()?.success())
}

/// The commit of the branch `name` to merge with. `latest` is where GitHub says it is. Without that
/// commit here, it is the branch as it was last fetched from origin, and `NotFound` says that it
/// never was.
pub fn base(worktree: &Path, name: &str, latest: Option<&str>) -> io::Result<String> {
    let path = root(worktree)?;
    match latest {
        Some(id) if here(&path, id)? => Ok(id.to_owned()),
        _ => tip(&path, &format!("refs/remotes/origin/{name}")).map_err(|_| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{name} was never fetched here. Fetch it to see which files conflict."),
            )
        }),
    }
}

/// Merges two commits by their full IDs, leaving the checkout and the repository as they are.
pub fn read(worktree: &Path, head: &str, base: &str) -> io::Result<Conflicts> {
    let path = root(worktree)?;
    if !here(&path, head)? || !here(&path, base)? {
        return Err(invalid(
            "This repository does not have the last commit of the pull request. Pull the branch to see which files conflict.",
        ));
    }
    let number = |text: &str| invalid(format!("Git returned an unexpected number: {text}"));
    let committed = line(
        &path,
        &["log", "-1", "--no-show-signature", "--format=%ct", base],
    )?;
    let behind = line(
        &path,
        &["rev-list", "--count", &format!("{head}..{base}"), "--"],
    )?;
    Ok(Conflicts {
        files: files(&path, head, base)?,
        committed: committed.parse().map_err(|_| number(&committed))?,
        behind: behind.parse().map_err(|_| number(&behind))?,
        base: base.to_owned(),
    })
}

/// Git merges in an empty folder. It would otherwise write what it hands to a merge driver into the
/// checkout, and follow the `.gitattributes` there, which GitHub does not do.
fn files(path: &Path, head: &str, base: &str) -> io::Result<Vec<String>> {
    let dirs = line(
        path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-path",
            "objects",
        ],
    )?;
    let (git_dir, objects) = dirs
        .split_once('\n')
        .ok_or_else(|| invalid("Git did not name the folder of the repository."))?;
    let scratch = tempfile::tempdir()?;
    let mut merge = quiet(git::git_at(path, scratch.path()));
    merge.arg("--git-dir").arg(git_dir.trim_end_matches('\r'));
    merge.args([
        "merge-tree",
        "--write-tree",
        "--name-only",
        "-z",
        "--no-messages",
        head,
        base,
    ]);
    // The merged files go with the folder. Where the path cannot be put in a list, they stay
    // in the repository until Git tidies it.
    if let Ok(list) = env::join_paths([objects]) {
        let own = scratch.path().join("objects");
        fs::create_dir(&own)?;
        merge
            .env("GIT_OBJECT_DIRECTORY", own)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", list);
    }
    let out = git::output_within(&mut merge, LIMIT)?;
    match out.status.code() {
        Some(0) => return Ok(vec![]),
        Some(1) => {}
        Some(129) => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Only Git 2.38 or newer can say which files conflict.",
            ));
        }
        _ => return git::checked(out).map(|_| vec![]),
    }
    let mut entries = out.stdout.split(|byte| *byte == 0);
    let tree = entries.next().unwrap_or_default();
    if !std::str::from_utf8(tree).is_ok_and(valid_id) {
        return Err(invalid("Git did not name the files that conflict."));
    }
    let name = |entry: &[u8]| String::from_utf8_lossy(entry).into_owned();
    Ok(entries
        .filter(|entry| !entry.is_empty())
        .map(name)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn git(dir: &Path, args: &[&str]) -> String {
        let mut command = crate::git::git(dir);
        command
            .env("HOME", dir)
            .env("GIT_CONFIG_GLOBAL", dir.join("none"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args);
        let out = crate::git::checked(command.output().unwrap()).unwrap();
        String::from_utf8(out).unwrap().trim_end().to_owned()
    }

    fn commit(dir: &Path, files: &[(&str, &str)]) -> String {
        for (name, text) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "x"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    /// A repository with a base branch that changed the same lines, in a linked worktree on the
    /// branch. `origin/main` is one commit behind it. Returns the worktree, its commit, and
    /// main's last two.
    fn fixture(tmp: &Path) -> (PathBuf, String, String, String) {
        let repo = tmp.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        // The driver would settle every conflict, and leaves a trace where it runs.
        git(&repo, &["config", "merge.settle.driver", "touch ran"]);
        let attributes = (".gitattributes", "* merge=settle\n");
        let names = ["a.txt", "with space é.txt", "deep/c.txt"];
        let all = |text: &'static str| names.map(|name| (name, text));
        commit(&repo, &[&all("one\n")[..], &[attributes]].concat());
        let tree = tmp.join("tree");
        let new = ["worktree", "add", "-q", "-b", "topic"];
        git(&repo, &[&new[..], &[tree.to_str().unwrap()]].concat());
        let head = commit(&tree, &all("branch\n"));
        let old = commit(&repo, &all("main\n")[..1]);
        git(&repo, &["update-ref", "refs/remotes/origin/main", &old]);
        let new = commit(&repo, &all("main\n")[1..]);
        (tree, head, old, new)
    }

    fn list(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => list(&path, found),
                false => found.push(path),
            }
        }
    }

    #[test]
    fn the_files_are_found_without_a_trace_in_the_checkout_or_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let (tree, head, old, new) = fixture(tmp.path());
        fs::write(tree.join("a.txt"), "being edited\n").unwrap();
        fs::write(tree.join("deep/c.txt"), "staged\n").unwrap();
        git(&tree, &["add", "deep/c.txt"]);
        let state = || {
            let mut found = vec![];
            list(tmp.path(), &mut found);
            found.sort();
            let index = git(&tree, &["rev-parse", "--git-path", "index"]);
            (found, fs::read(index).unwrap())
        };
        let before = state();

        // GitHub's commit is here, although origin/main is older.
        assert_eq!(base(&tree, "main", Some(&new)).unwrap(), new);
        let found = read(&tree, &head, &new).unwrap();
        assert_eq!((&found.base, found.behind), (&new, 2));
        let names = ["a.txt", "deep/c.txt", "with space é.txt"];
        assert_eq!(found.files, names);
        assert!(found.committed > 1_700_000_000);
        // It is not here, or not known: the last fetch counts.
        for latest in [None, Some(&*"d".repeat(40)), Some("--all")] {
            assert_eq!(base(&tree, "main", latest).unwrap(), old);
        }
        let found = read(&tree, &head, &old).unwrap();
        assert_eq!(
            (found.behind, &*found.files),
            (1, &names.map(str::to_owned)[..1])
        );
        assert_eq!(state(), before);

        let clean = read(&tree, &old, &new).unwrap();
        assert_eq!((clean.behind, clean.files.len()), (1, 0));
    }

    #[test]
    fn a_commit_or_base_that_is_not_here_is_said_and_never_taken_for_no_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let (tree, head, old, _) = fixture(tmp.path());
        for gone in [&*"d".repeat(40), "topic", "--all"] {
            for (head, base) in [(gone, &*old), (&*head, gone)] {
                let error = read(&tree, head, base).unwrap_err().to_string();
                assert!(error.contains("Pull the branch"), "{error}");
            }
        }
        let error = base(&tree, "release", None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        // Histories without a common commit do not merge at all.
        let repo = tmp.path().join("repo");
        git(&repo, &["checkout", "-q", "--orphan", "other"]);
        let other = commit(&repo, &[("a.txt", "other\n")]);
        let result = read(&tree, &head, &other);
        assert!(result.is_err(), "{result:?}");
    }
}
