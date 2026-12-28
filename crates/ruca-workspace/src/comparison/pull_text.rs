//! What the title and description of a new pull request are written from: the repository's
//! templates, and the commits and changes of the branch. Only committed objects on this
//! computer are read, so an ignored file, a link or unsaved work never gets into them.
use super::{command, diff, line, root, tip};
use crate::{
    Changes,
    changes::{bounded_bytes, bounded_output},
    invalid,
};
use std::{io, path::Path};

/// GitHub takes no longer description.
const TEMPLATE_LIMIT: usize = 64 * 1024;
/// shortcut: templates of one repository offered, raise it when one has more.
const MOST_TEMPLATES: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Templates {
    pub list: Vec<Template>,
    /// The first of the list is what a new pull request starts with. Without it the
    /// repository has only templates to choose from.
    pub starts: bool,
    /// Templates that are too long or not UTF-8 text.
    pub unreadable: Vec<String>,
}

pub struct Contents {
    /// The subject of each commit, newest first.
    pub commits: String,
    pub files: String,
    pub patch: Changes,
}

/// The commit of `branch` as `remote` was last seen with it, else as origin was, else as it is
/// here.
pub fn branch_tip(worktree: &Path, remote: &str, branch: &str) -> io::Result<String> {
    let path = root(worktree)?;
    [&*format!("remotes/{remote}"), "remotes/origin", "heads"]
        .iter()
        .find_map(|kind| tip(&path, &format!("refs/{kind}/{branch}")).ok())
        .ok_or_else(|| {
            invalid(format!(
                "There is no branch {branch} on this computer. Check its name, or choose Fetch in Source Control and try again."
            ))
        })
}

/// What `commit` adds to the branch `base` of `remote`.
pub fn contents(worktree: &Path, remote: &str, base: &str, commit: &str) -> io::Result<Contents> {
    let path = root(worktree)?;
    let base_commit = branch_tip(&path, remote, base)?;
    let start = line(&path, &["merge-base", &base_commit, commit])
        .map_err(|_| invalid(format!("This branch and {base} have no commit in common.")))?;
    let mut log = command(&path);
    log.args([
        "log",
        "--no-show-signature",
        "--no-color",
        "--encoding=UTF-8",
        "--pretty=format:- %s",
        "--max-count=50",
        &format!("{start}..{commit}"),
        "--",
    ]);
    let commits = bounded_output(log)?.text;
    if commits.is_empty() {
        return Err(invalid(format!(
            "This branch has no commits that {base} does not have. Commit a change first."
        )));
    }
    let changes = |names: bool| {
        let mut git = diff(&path, false)?;
        if names {
            git.arg("--name-status");
        }
        git.args([&start, commit, "--"]);
        bounded_output(git)
    };
    Ok(Contents {
        commits,
        files: changes(true)?.text,
        patch: changes(false)?,
    })
}

struct Entry {
    mode: String,
    id: String,
    name: String,
}

impl Entry {
    fn folder(&self, name: &str) -> bool {
        self.mode == "040000" && self.name.eq_ignore_ascii_case(name)
    }

    /// A file's name without the ending of a text file; none for a link.
    fn stem(&self) -> Option<&str> {
        let name = self.name.as_str();
        let text = |end: &str| {
            let at = name.len().checked_sub(end.len())?;
            let (stem, tail) = name.split_at_checked(at)?;
            tail.eq_ignore_ascii_case(end).then_some(stem)
        };
        self.mode
            .starts_with("100")
            .then(|| text(".md").or_else(|| text(".txt")))?
    }
}

fn entries(path: &Path, tree: &str) -> io::Result<Vec<Entry>> {
    let mut git = command(path);
    git.args(["ls-tree", "-z", "--full-tree", tree]);
    let listed = bounded_output(git)?.text;
    let entry = |row: &str| {
        let (about, name) = row.split_once('\t')?;
        let mut about = about.split(' ');
        Some(Entry {
            mode: about.next()?.to_owned(),
            id: about.nth(1)?.to_owned(),
            name: name.to_owned(),
        })
    };
    Ok(listed.split('\0').filter_map(entry).collect())
}

/// The pull request templates of `base` of `remote`, the branch GitHub takes them from, or of the
/// checked-out commit when that branch is not here. They are looked for where GitHub does: in
/// `.github`, the top folder and `docs`, by a name in any case, and in a
/// `PULL_REQUEST_TEMPLATE` folder of each.
pub fn templates(worktree: &Path, remote: &str, base: &str) -> io::Result<Templates> {
    const NAME: &str = "pull_request_template";
    let path = root(worktree)?;
    let commit = branch_tip(&path, remote, base)
        .or_else(|_| line(&path, &["rev-parse", "--verify", "HEAD^{commit}"]))?;
    let top = entries(&path, &commit)?;
    let below = |name: &str| -> io::Result<(String, Vec<Entry>)> {
        match top.iter().find(|entry| entry.folder(name)) {
            Some(folder) => Ok((format!("{}/", folder.name), entries(&path, &folder.id)?)),
            None => Ok(Default::default()),
        }
    };
    let (github, docs) = (below(".github")?, below("docs")?);
    let places = [github, (String::new(), top), docs];
    let mut found: Vec<(String, &str)> = Vec::new();
    // GitHub uses one of these, the first.
    let single = places.iter().find_map(|(folder, entries)| {
        let is = |entry: &&Entry| {
            let bare = entry.mode.starts_with("100").then_some(entry.name.as_str());
            entry
                .stem()
                .or(bare)
                .is_some_and(|stem| stem.eq_ignore_ascii_case(NAME))
        };
        let entry = entries.iter().find(is)?;
        Some((format!("{folder}{}", entry.name), entry.id.as_str()))
    });
    let starts = single.is_some();
    found.extend(single);
    let mut more = Vec::new();
    for (folder, entries_here) in &places {
        for choice in entries_here.iter().filter(|entry| entry.folder(NAME)) {
            for entry in entries(&path, &choice.id)? {
                if entry.stem().is_some() {
                    more.push((format!("{folder}{}/{}", choice.name, entry.name), entry.id));
                }
            }
        }
    }
    found.extend(more.iter().map(|(name, id)| (name.clone(), id.as_str())));
    let mut templates = Templates {
        // A lone template is no choice.
        starts: starts || found.len() == 1,
        ..Default::default()
    };
    for (at, (name, id)) in found.into_iter().take(MOST_TEMPLATES).enumerate() {
        let mut git = command(&path);
        let (bytes, cut) = bounded_bytes(git.args(["cat-file", "blob", id]), TEMPLATE_LIMIT)?;
        match String::from_utf8(bytes) {
            Ok(text) if !cut && !text.contains('\0') => {
                let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
                templates.list.push(Template { path: name, text });
            }
            _ => {
                templates.starts &= at != 0;
                templates.unreadable.push(name);
            }
        }
    }
    Ok(templates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn git(path: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(path)
            .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgSign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    }

    fn commit(path: &Path, files: &[(&str, &[u8])], message: &str) -> String {
        for (name, bytes) in files {
            let file = path.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        git(path, &["add", "."]);
        git(path, &["commit", "-qm", message]);
        git(path, &["rev-parse", "HEAD"])
    }

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        commit(
            dir.path(),
            &[("file", b"one\n"), (".gitignore", b".env\n")],
            "init",
        );
        dir
    }

    #[test]
    fn a_branch_is_read_from_its_commits_since_the_base_and_nothing_else() {
        let dir = repository();
        let path = dir.path();
        git(path, &["switch", "-qc", "feature"]);
        let error = |base: &str, commit: &str| {
            let Err(error) = contents(path, "origin", base, commit) else {
                panic!("{base} {commit} was read");
            };
            error.to_string()
        };
        let first = git(path, &["rev-parse", "HEAD"]);
        assert!(error("main", &first).contains("no commits that main does not have"));
        commit(path, &[("file", b"two\n")], "Count to two");
        let head = commit(
            path,
            &[("caf\u{e9}", b"caf\xe9\n"), ("logo", b"\0\x01binary")],
            "Add a logo",
        );
        fs::write(path.join(".env"), "SECRET=1\n").unwrap();
        fs::write(path.join("file"), "not committed\n").unwrap();
        let read = contents(path, "origin", "main", &head).unwrap();
        assert_eq!(read.commits, "- Add a logo\n- Count to two");
        assert_eq!(read.files, "A\tcaf\u{e9}\nM\tfile\nA\tlogo\n");
        assert!(read.patch.text.contains("+two\n"));
        assert!(read.patch.text.contains("+caf\u{fffd}\n"));
        assert!(
            read.patch
                .text
                .contains("Binary files /dev/null and b/logo differ")
        );
        assert!(!read.patch.truncated);
        for absent in ["SECRET", "not committed"] {
            assert!(!read.patch.text.contains(absent));
        }

        // What origin has of the base counts, not a local branch that lags behind it.
        git(path, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
        assert_eq!(
            contents(path, "origin", "main", &head).unwrap().commits,
            "- Add a logo"
        );
        assert_eq!(branch_tip(path, "origin", "feature").unwrap(), head);
        // The original project's branch goes before the fork's, which stands in until it is here.
        git(path, &["update-ref", "refs/remotes/origin/main", &first]);
        assert_eq!(branch_tip(path, "upstream", "main").unwrap(), first);
        git(path, &["update-ref", "refs/remotes/upstream/main", &head]);
        assert_eq!(branch_tip(path, "upstream", "main").unwrap(), head);
        assert_eq!(branch_tip(path, "origin", "main").unwrap(), first);
        assert!(contents(path, "upstream", "main", &head).is_err());
        for unknown in ["", "gone", "--all", "main~1"] {
            assert!(error(unknown, &head).contains("There is no branch"));
        }
        git(path, &["checkout", "-q", "--", "."]);
        git(path, &["switch", "-q", "--orphan", "other"]);
        let other = commit(path, &[("file", b"x\n")], "Elsewhere");
        assert!(error("main", &other).contains("no commit in common"));
        let large = commit(
            path,
            &[("large", "line\n".repeat(80_000).as_bytes())],
            "Large",
        );
        git(path, &["branch", "start", &other]);
        let read = contents(path, "origin", "start", &large).unwrap();
        assert!(read.patch.truncated && read.patch.text.len() <= 256 * 1024);
        assert_eq!(read.files, "A\tlarge\n");
    }

    #[test]
    fn templates_are_found_where_github_looks_in_its_order() {
        let dir = repository();
        let path = dir.path();
        let read = |base: &str| {
            let read = templates(path, "origin", base).unwrap();
            let names: Vec<_> = read.list.iter().map(|t| t.path.clone()).collect();
            (names, read.starts, read.unreadable)
        };
        assert_eq!(read("main"), (vec![], false, vec![]));
        // A single one in a folder is no choice.
        commit(path, &[("docs/PULL_REQUEST_TEMPLATE/bug.md", b"bug")], "1");
        let bug = "docs/PULL_REQUEST_TEMPLATE/bug.md".to_owned();
        assert_eq!(read("main"), (vec![bug.clone()], true, vec![]));
        commit(
            path,
            &[
                ("docs/PULL_REQUEST_TEMPLATE/feature.TXT", b"feature"),
                ("docs/PULL_REQUEST_TEMPLATE/config.yml", b"no"),
            ],
            "2",
        );
        let feature = "docs/PULL_REQUEST_TEMPLATE/feature.TXT".to_owned();
        let folder = vec![bug, feature];
        assert_eq!(read("main"), (folder.clone(), false, vec![]));
        for (name, last) in [
            ("docs/pull_request_template.md", "3"),
            ("Pull_Request_Template", "4"),
            (".github/PULL_REQUEST_TEMPLATE.MD", "5"),
        ] {
            commit(path, &[(name, b"\xef\xbb\xbfWhat\r\nWhy\r\n")], last);
            let mut names = vec![name.to_owned()];
            names.extend(folder.clone());
            assert_eq!(read("main"), (names, true, vec![]));
            assert_eq!(
                templates(path, "origin", "main").unwrap().list[0].text,
                "What\nWhy\n"
            );
        }
        // GitHub takes them from the base branch, not from the one that is offered.
        git(path, &["switch", "-qc", "feature"]);
        let name = ".github/PULL_REQUEST_TEMPLATE.MD";
        commit(path, &[(name, b"changed")], "6");
        assert_eq!(
            templates(path, "origin", "main").unwrap().list[0].text,
            "What\nWhy\n"
        );
        assert_eq!(
            templates(path, "origin", "gone").unwrap().list[0].text,
            "changed"
        );
    }

    #[test]
    fn a_template_that_is_no_text_is_named_and_left_out() {
        let dir = repository();
        let path = dir.path();
        let name = "pull_request_template.md";
        let long = "x".repeat(TEMPLATE_LIMIT + 1);
        let other = ("PULL_REQUEST_TEMPLATE/other.md", &b"other"[..]);
        for bytes in [&b"caf\xe9"[..], b"W\0h\0y\0", long.as_bytes()] {
            commit(path, &[(name, bytes), other], "odd");
            let read = templates(path, "origin", "main").unwrap();
            assert_eq!(read.unreadable, [name]);
            // The one that is left was not the one to start with.
            assert_eq!((read.list.len(), read.starts), (1, false));
        }
        // A link could lead to an ignored file. GitHub does not follow it either.
        let blob = git(path, &["rev-parse", "HEAD:.gitignore"]);
        git(path, &["rm", "-q", "--cached", name, other.0]);
        let link = format!("120000,{blob},{name}");
        git(path, &["update-index", "--add", "--cacheinfo", &link]);
        git(path, &["commit", "-qm", "link"]);
        let read = templates(path, "origin", "main").unwrap();
        assert!(read.list.is_empty() && read.unreadable.is_empty());
    }
}
