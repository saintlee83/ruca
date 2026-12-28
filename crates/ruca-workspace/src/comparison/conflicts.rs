//! Which files conflict when a branch is merged with its base, found out beside the checkout.

use super::{command, history::valid_id, line, quiet, root, tip};
use crate::{git, invalid};
use std::{fs, io, path::Path, process::Stdio, time::Duration};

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
    // An older Git does not know GIT_NO_LAZY_FETCH, and would fetch what a partial clone lacks.
    look.env("GIT_ALLOW_PROTOCOL", "");
    look.args(["cat-file", "-e", &format!("{id}^{{commit}}")]);
    Ok(valid_id(id) && look.stderr(Stdio::null()).status()?.success())
}

/// The commit of the branch `name` to merge with. `latest` is where GitHub says it is. Without that
/// commit here, it is the branch as it was last fetched from `remote`, and `NotFound` says that it
/// never was.
pub fn base(worktree: &Path, remote: &str, name: &str, latest: Option<&str>) -> io::Result<String> {
    let path = root(worktree)?;
    match latest {
        Some(id) if here(&path, id)? => Ok(id.to_owned()),
        _ => tip(&path, &format!("refs/remotes/{remote}/{name}")).map_err(|_| {
            // A fork has a branch of that name too.
            let shown = match remote {
                "origin" => name.to_owned(),
                _ => format!("{remote}/{name}"),
            };
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{shown} was never fetched here. Fetch it to see which files conflict."),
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

/// Git merges in a repository of its own, which has the objects of this one on loan and goes with its
/// folder. So nothing is written here, and no settings, attributes or merge drivers count, neither
/// the user's nor the repository's: GitHub has none of them. Nor is there a server to fetch from.
fn files(path: &Path, head: &str, base: &str) -> io::Result<Vec<String>> {
    let objects = path.join(line(path, &["rev-parse", "--git-path", "objects"])?);
    let scratch = tempfile::tempdir()?;
    let ask = |args: &[&str]| {
        let mut own = quiet(git::git_at(path, scratch.path()));
        own.env("GIT_DIR", scratch.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_CONFIG_COUNT")
            // Only a shallow clone has this file, which says where its history ends.
            .env("GIT_SHALLOW_FILE", objects.with_file_name("shallow"))
            .args(["-c", "core.attributesFile="])
            .args(args);
        let out = git::output_within(&mut own, LIMIT)?;
        if out.status.code() == Some(129) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Only Git 2.38 or newer can say which files conflict.",
            ));
        }
        Ok(out)
    };
    let format = match head.len() {
        64 => "--object-format=sha256",
        _ => "--object-format=sha1",
    };
    git::checked(ask(&["init", "-q", "--bare", "--template=", format])?)?;
    let loan = scratch.path().join("objects/info");
    fs::create_dir_all(&loan)?;
    fs::write(
        loan.join("alternates"),
        objects.as_os_str().as_encoded_bytes(),
    )?;
    let out = ask(&[
        "merge-tree",
        "--write-tree",
        "--name-only",
        "-z",
        "--no-messages",
        head,
        base,
    ])?;
    let said = String::from_utf8_lossy(&out.stderr);
    // Git before 2.45 goes on without a folder that is not here, and ends as if nothing conflicted.
    if said.contains("unable to read") || said.contains("Could not read") {
        return Err(invalid(
            "Not all files to compare are here, as in a partial clone, so it is not known which ones conflict.",
        ));
    }
    if said.contains("unrelated histories") {
        return Err(invalid(
            "No commit that both branches share is here. If this is a shallow clone, git fetch --unshallow brings it.",
        ));
    }
    match out.status.code() {
        Some(0) => return Ok(vec![]),
        Some(1) => {}
        _ => return git::checked(out).map(|_| vec![]),
    }
    let mut entries = out.stdout.split(|byte| *byte == 0);
    let tree = entries.next().unwrap_or_default();
    if !std::str::from_utf8(tree).is_ok_and(valid_id) {
        return Err(invalid("Git did not name the files that conflict."));
    }
    // A file that meets a folder of its name gets the commit it is from behind it.
    let sides = [format!("~{head}"), format!("~{base}")];
    let name = |entry: &[u8]| {
        let entry = String::from_utf8_lossy(entry);
        let side = sides.iter().find_map(|side| entry.split_once(&**side));
        side.map_or(&*entry, |(name, _)| name).to_owned()
    };
    let entries = entries.filter(|entry| !entry.is_empty()).map(name);
    let mut files = Vec::from_iter(entries);
    files.sort_unstable();
    files.dedup();
    if files.is_empty() {
        return Err(invalid(
            "The branches conflict over folders that one of them renamed, not over the text of a file.",
        ));
    }
    Ok(files)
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
        // Git separates paths in a list with what is in this one.
        let tmp = tmp.join(if cfg!(windows) { "a;b" } else { "a:b" });
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        // The driver would settle every conflict, and leaves a trace where it runs.
        git(&repo, &["config", "merge.settle.driver", "touch ran"]);
        let attributes = (".gitattributes", "* merge=settle\n");
        fs::create_dir_all(repo.join(".git/info")).unwrap();
        fs::write(repo.join(".git/info/attributes"), attributes.1).unwrap();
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
        assert_eq!(base(&tree, "origin", "main", Some(&new)).unwrap(), new);
        let found = read(&tree, &head, &new).unwrap();
        assert_eq!((&found.base, found.behind), (&new, 2));
        let names = ["a.txt", "deep/c.txt", "with space é.txt"];
        assert_eq!(found.files, names);
        assert!(found.committed > 1_700_000_000);
        // It is not here, or not known: the last fetch counts.
        for latest in [None, Some(&*"d".repeat(40)), Some("--all")] {
            assert_eq!(base(&tree, "origin", "main", latest).unwrap(), old);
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
        // Origin's main is not the one of the project it is a fork of.
        for (remote, name) in [("origin", "release"), ("upstream", "main")] {
            let error = base(&tree, remote, name, None).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
        }
        // Histories without a common commit do not merge at all.
        let repo = tree.with_file_name("repo");
        git(&repo, &["checkout", "-q", "--orphan", "other"]);
        let other = commit(&repo, &[("a.txt", "other\n")]);
        let error = read(&tree, &head, &other).unwrap_err().to_string();
        assert!(error.contains("No commit that both"), "{error}");
    }

    #[test]
    fn what_a_partial_or_shallow_clone_lacks_is_said_and_not_fetched() {
        let tmp = tempfile::tempdir().unwrap();
        let (tree, head, _, new) = fixture(tmp.path());
        let repo = tree.with_file_name("repo");
        git(&repo, &["config", "uploadpack.allowFilter", "true"]);
        git(&repo, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        let clone = |how: &str, name: &str| {
            let at = tree.with_file_name(name);
            let how = ["clone", "-q", "--no-local", "--no-single-branch", how];
            let what = ["-b", "topic", ".", at.to_str().unwrap()];
            git(&repo, &[&how[..], &what[..]].concat());
            at
        };
        let shallow = clone("--depth=1", "shallow");
        let error = read(&shallow, &head, &new).unwrap_err().to_string();
        assert!(error.contains("--unshallow"), "{error}");
        for how in ["blob:none", "tree:0"] {
            let partial = clone(&format!("--filter={how}"), &how.replace(':', "-"));
            let error = read(&partial, &head, &new).unwrap_err().to_string();
            assert!(error.contains("partial clone"), "{how}: {error}");
        }
        let later = commit(&repo, &[("d.txt", "new\n")]);
        let partial = tree.with_file_name("blob-none");
        assert_eq!(base(&partial, "origin", "main", Some(&later)).unwrap(), new);
    }

    #[test]
    fn a_name_is_one_of_the_branches_own_and_a_conflict_without_one_is_not_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        git(
            repo,
            &["init", "-q", "-b", "main", "--object-format=sha256"],
        );
        let line = if cfg!(windows) { "line" } else { "li\nne" };
        let lines = |from: u8| (from..from + 20).map(|n| format!("{n}\n")).collect();
        let long: [String; 4] = [0, 50, 100, 150].map(lines);
        let old = [("z/a", 0), ("z/b", 1), ("z/c", 2), ("z/d", 3)];
        let old = old.map(|(name, at)| (name, &*long[at]));
        commit(repo, &[&old[..], &[("p/x", "1\n"), (line, "1\n")]].concat());
        git(repo, &["checkout", "-q", "-b", "topic"]);
        // A file in the place of a folder, and a folder that went to two places.
        git(repo, &["rm", "-q", "-r", "p"]);
        let head = commit(repo, &[("p", "file\n"), (line, "2\n")]);
        git(repo, &["checkout", "-q", "-b", "split", "main"]);
        for (from, to) in [("a", "y"), ("b", "y"), ("c", "w"), ("d", "w")] {
            fs::create_dir_all(repo.join(to)).unwrap();
            git(repo, &["mv", &format!("z/{from}"), &format!("{to}/{from}")]);
        }
        let split = commit(repo, &[]);
        git(repo, &["checkout", "-q", "main"]);
        let base = commit(repo, &[("p/x", "2\n"), (line, "3\n"), ("z/e", "new\n")]);
        let found = read(repo, &head, &base).unwrap();
        assert_eq!(found.files, [line, "p", "p/x"]);
        let error = read(repo, &split, &base).unwrap_err().to_string();
        assert!(error.contains("folders"), "{error}");
    }
}
