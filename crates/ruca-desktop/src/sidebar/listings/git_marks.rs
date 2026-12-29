//! What Git's own files say of a project's worktrees: to see that nothing changed there without
//! starting Git, however often that is asked.
use ruca_workspace::{git_folder, reach};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    io::Read,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Default, PartialEq)]
pub(in crate::sidebar) struct Marks {
    /// By the name of their folder in `worktrees`. The main one has none.
    trees: BTreeMap<OsString, Tree>,
    /// When the file changed in which Git packs what branches are at, and its size.
    packed: Option<(SystemTime, u64)>,
    /// The checked out branches as they are on the remotes, as far as Git was told.
    remote: BTreeMap<String, Vec<u8>>,
}

#[derive(Clone, PartialEq)]
struct Tree {
    /// The branch, or the commit without one.
    head: Vec<u8>,
    /// What the branch is at, if that is not packed.
    commit: Option<Vec<u8>>,
    /// Where its folder is, and whether it is there.
    folder: Option<(Vec<u8>, bool)>,
    /// The other form in which Git can keep branches: any change names other tables.
    tables: Option<Vec<u8>>,
}

/// A short file of Git's.
fn small(path: PathBuf) -> Option<Vec<u8>> {
    // Nothing that a repository from elsewhere could have put there is waited for.
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut text = vec![];
    let file = fs::File::open(path).ok()?;
    file.take(8192).read_to_end(&mut text).ok()?;
    text.truncate(text.trim_ascii_end().len());
    Some(text)
}

/// The path that `text` names, seen from `folder`.
fn leads(folder: &Path, text: &[u8]) -> PathBuf {
    folder.join(&*String::from_utf8_lossy(text))
}

impl Marks {
    /// None if these files are not as expected: then only Git can tell. Fails while the disk of a
    /// worktree does not answer.
    pub fn read(project: &Path) -> io::Result<Option<Self>> {
        let mut data = git_folder(project);
        if let Some(pointer) = small(data.clone()) {
            let Some(to) = pointer.strip_prefix(b"gitdir: ") else {
                return Ok(None);
            };
            data = leads(project, to);
        }
        if let Some(common) = small(data.join("commondir")) {
            data = leads(&data, &common);
        }
        let packed = fs::metadata(data.join("packed-refs")).ok();
        let mut marks = Self {
            packed: packed.and_then(|file| Some((file.modified().ok()?, file.len()))),
            ..Default::default()
        };
        if !marks.add(&data, OsString::new(), &data)? {
            return Ok(None);
        }
        for admin in fs::read_dir(data.join("worktrees")).into_iter().flatten() {
            let admin = admin?;
            // One without a HEAD is being made or taken away.
            marks.add(&data, admin.file_name(), &admin.path())?;
        }
        Ok(Some(marks))
    }

    /// What is known of `branch` on the remotes.
    pub fn remote(&self, branch: &str) -> Option<&Vec<u8>> {
        self.remote.get(branch)
    }

    /// Adds the worktree that Git keeps in `admin`. Whether it is one.
    fn add(&mut self, data: &Path, name: OsString, admin: &Path) -> io::Result<bool> {
        let Some(head) = small(admin.join("HEAD")) else {
            return Ok(false);
        };
        let folder = match small(admin.join("gitdir")) {
            Some(text) => {
                let file = leads(admin, &text);
                reach::answers(file.parent().unwrap_or(&file))?;
                Some((text, file.try_exists().unwrap_or(true)))
            }
            None => None,
        };
        let mut commit = None;
        let branch = head.strip_prefix(b"ref: ").map(String::from_utf8_lossy);
        let inside = |name: &str| {
            let mut parts = Path::new(name).components();
            name.starts_with("refs/") && parts.all(|part| matches!(part, Component::Normal(_)))
        };
        if let Some(name) = branch.filter(|name| inside(name)) {
            commit = small(data.join(&*name));
            // One branch can stand for another, as an old `master` does for `main`.
            let other = commit
                .as_deref()
                .and_then(|text| text.strip_prefix(b"ref: "));
            let other = other.map(String::from_utf8_lossy);
            let other = other
                .filter(|name| inside(name))
                .map(|name| small(data.join(&*name)));
            if let (Some(commit), Some(Some(other))) = (&mut commit, other) {
                commit.extend(other);
            }
            if let Some(branch) = name.strip_prefix("refs/heads/") {
                let remotes = fs::read_dir(data.join("refs/remotes"))
                    .into_iter()
                    .flatten();
                let mut remotes: Vec<_> = remotes.flatten().map(|remote| remote.path()).collect();
                remotes.sort();
                let seen = remotes.iter().filter_map(|at| small(at.join(branch)));
                let seen = seen.collect::<Vec<_>>().concat();
                if !seen.is_empty() {
                    self.remote.insert(branch.to_owned(), seen);
                }
            }
        }
        let tree = Tree {
            head,
            commit,
            folder,
            tables: small(admin.join("reftable/tables.list")),
        };
        self.trees.insert(name, tree);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::force_delete::tests::git;

    #[test]
    fn all_that_changes_the_list_of_worktrees_is_seen_and_nothing_else() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(root.path())?;
        let repo = root.join("repo");
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["commit", "-qm", "one", "--allow-empty"])?;
        git(&repo, &["init", "-q", "--bare", "../remote"])?;
        git(&repo, &["remote", "add", "origin", "../remote"])?;
        let mut last = Marks::read(&repo)?.unwrap();
        let mut changes = |at: &Path, args: &[&str]| -> io::Result<bool> {
            git(at, args)?;
            let now = Marks::read(&repo)?.unwrap();
            Ok(std::mem::replace(&mut last, now.clone()) != now)
        };
        let topic = root.join("topic");
        assert!(!changes(&repo, &["status"])?);
        assert!(!changes(&repo, &["branch", "other"])?);
        assert!(changes(&repo, &["switch", "-qc", "side/way"])?);
        assert!(changes(&repo, &["commit", "-qm", "two", "--allow-empty"])?);
        assert!(changes(&repo, &["worktree", "add", "-q", "../topic"])?);
        assert!(changes(
            &topic,
            &["commit", "-qm", "three", "--allow-empty"]
        )?);
        // Packed branches change when they are packed again.
        assert!(changes(&repo, &["pack-refs", "--all"])?);
        assert!(changes(
            &topic,
            &["commit", "-qm", "four", "--allow-empty"]
        )?);
        assert!(changes(&topic, &["push", "-q", "origin", "topic"])?);
        assert!(changes(&topic, &["switch", "-q", "--detach"])?);
        assert!(changes(&repo, &["worktree", "remove", "../topic"])?);
        assert!(!changes(&repo, &["status"])?);
        // A branch that stands for another one is where that is.
        let alias = ["symbolic-ref", "refs/heads/old", "refs/heads/side/way"];
        assert!(!changes(&repo, &alias)?);
        assert!(changes(&repo, &["symbolic-ref", "HEAD", "refs/heads/old"])?);
        assert!(changes(&repo, &["commit", "-qm", "five", "--allow-empty"])?);
        assert!(changes(&repo, &["commit", "-qm", "six", "--allow-empty"])?);
        let marks = Marks::read(&repo)?.unwrap();
        git(&repo, &["worktree", "add", "-q", "../again", "topic"])?;
        fs::remove_dir_all(root.join("again"))?;
        let gone = Marks::read(&repo)?.unwrap();
        assert!(gone != marks);
        // The same worktrees are found from one of them.
        fs::create_dir(root.join("again"))?;
        fs::write(
            root.join("again/.git"),
            format!("gitdir: {}", repo.join(".git/worktrees/again").display()),
        )?;
        let back = Marks::read(&repo)?.unwrap();
        assert!(back != gone && Marks::read(&root.join("again"))?.unwrap() == back);
        // A bare repository, and a folder that is none.
        assert!(Marks::read(&root.join("remote"))?.is_some());
        assert!(Marks::read(&root)?.is_none());
        Ok(())
    }

    #[test]
    fn a_push_is_told_apart_from_a_commit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["init", "-q", "--bare", "../remote"])?;
        git(&repo, &["remote", "add", "origin", "../remote"])?;
        let seen = || Ok::<_, io::Error>(Marks::read(&repo)?.unwrap().remote("main").cloned());
        git(&repo, &["commit", "-qm", "one", "--allow-empty"])?;
        assert_eq!(seen()?, None);
        git(&repo, &["push", "-q", "origin", "main"])?;
        let first = seen()?;
        assert!(first.is_some());
        git(&repo, &["commit", "-qm", "two", "--allow-empty"])?;
        assert_eq!(seen()?, first);
        git(&repo, &["push", "-q", "origin", "main"])?;
        assert_ne!(seen()?, first);
        Ok(())
    }

    #[test]
    fn a_head_that_names_a_file_elsewhere_is_not_followed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-q"])?;
        fs::write(root.path().join("secret"), "one")?;
        fs::write(repo.join(".git/HEAD"), "ref: refs/../../../secret\n")?;
        let before = Marks::read(&repo)?.unwrap();
        fs::write(root.path().join("secret"), "two")?;
        assert!(Marks::read(&repo)?.unwrap() == before);
        assert!(before.trees.values().all(|tree| tree.commit.is_none()));
        Ok(())
    }
}
