//! Deletes one linked worktree with the work in it, once the owner has seen what goes.
//! What was seen is the approval: read again under the lock, it must still be the same.
use super::*;
use crate::index::{activity, scoped};
use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, Metadata};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    ffi::OsString,
    fs,
    hash::{Hash, Hasher},
    io::Write,
    time::SystemTime,
};

/// Git's files for an operation that was started and not finished, per worktree.
pub(super) const UNFINISHED: [(&str, &str); 7] = [
    ("rebase-merge", "rebase"),
    ("rebase-apply/applying", "git am"),
    ("rebase-apply", "rebase"),
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
    ("BISECT_LOG", "bisect"),
];

/// The kind of what a build or a tool made, and makes again. Its folders stand for all in them.
pub const MADE: &str = "made";

/// Files that go for one reason, by their path in the worktree.
#[derive(Hash, PartialEq, Eq)]
pub struct Lost {
    pub kind: &'static str,
    pub files: Vec<String>,
}

/// Everything a forced deletion of one worktree takes with it, and what stays.
#[derive(Hash, PartialEq, Eq)]
pub struct ForcePlan {
    pub path: PathBuf,
    /// None when HEAD is detached.
    pub branch: Option<String>,
    pub head: String,
    /// Commits that only this branch, or this detached HEAD, holds.
    pub only_here: u64,
    /// Commits that only its own log still has. They go with it.
    pub only_logged: u64,
    pub lost: Vec<Lost>,
    pub unfinished: Option<&'static str>,
    /// They stay, no longer nested under it.
    pub children: Vec<PathBuf>,
    index: Vec<u8>,
    checkout: Checkout,
    entries: BTreeMap<PathBuf, Stamp>,
}

/// Feeds what is hashed to SHA-256.
struct Sha(Sha256);

impl Hasher for Sha {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    fn finish(&self) -> u64 {
        unreachable!("the digest is read instead")
    }
}

impl ForcePlan {
    /// Stands for all of the plan, which names every file, where many are kept for a review.
    pub fn digest(&self) -> [u8; 32] {
        let mut sha = Sha(Sha256::new());
        self.hash(&mut sha);
        sha.0.finalize().into()
    }

    /// Whether nothing goes that is not in `shown`. Files may be gone since.
    pub fn within(&self, shown: &Self) -> bool {
        self.path == shown.path
            && self.checkout == shown.checkout
            && (&self.branch, &self.head) == (&shown.branch, &shown.head)
            && self.only_here <= shown.only_here
            && self.only_logged <= shown.only_logged
            && self.unfinished == shown.unfinished
            && self.children == shown.children
            && self.index == shown.index
            && self
                .entries
                .iter()
                .all(|(path, stamp)| shown.entries.get(path) == Some(stamp))
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Stamp {
    directory: bool,
    len: u64,
    modified: Option<SystemTime>,
    id: (u64, u64),
    /// Not compared while deleting: removing one hard link changes it on the others.
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Stamp {
    fn of(m: &Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use cap_std::fs::MetadataExt;
        let directory = m.is_dir();
        // A directory's own times change with every entry; its entries are compared instead.
        Ok(Self {
            directory,
            len: if directory { 0 } else { m.len() },
            modified: if directory {
                None
            } else {
                Some(m.modified()?.into_std())
            },
            id: (
                cap_fs_ext::MetadataExt::dev(m),
                cap_fs_ext::MetadataExt::ino(m),
            ),
            #[cfg(unix)]
            changed: if directory {
                (0, 0)
            } else {
                (m.ctime(), m.ctime_nsec())
            },
        })
    }

    fn still(&self, m: &Metadata) -> io::Result<bool> {
        let now = Self::of(m)?;
        #[cfg(unix)]
        let now = Self {
            changed: self.changed,
            ..now
        };
        Ok(*self == now)
    }
}

fn names(dir: &Dir) -> io::Result<Vec<OsString>> {
    dir.entries()?.map(|e| Ok(e?.file_name())).collect()
}

fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// Every entry below the worktree but its own `.git`. Links are entries, never followed.
fn walk(dir: &Dir, below: &Path, out: &mut BTreeMap<PathBuf, Stamp>) -> io::Result<()> {
    let names = names(dir).map_err(|e| at(below, e))?;
    let has = |name: &str| names.iter().any(|n| n.eq_ignore_ascii_case(name));
    let top = below.as_os_str().is_empty();
    if !top && (has(".git") || has("HEAD") && has("objects") && has("refs")) {
        return Err(invalid(format!(
            "it contains another repository at {}. Move that out first",
            below.display()
        )));
    }
    #[cfg(unix)]
    let device = cap_std::fs::MetadataExt::dev(&dir.dir_metadata()?);
    for name in &names {
        if top && name == ".git" {
            continue;
        }
        let path = below.join(name);
        let meta = dir.symlink_metadata(name).map_err(|e| at(&path, e))?;
        let stamp = Stamp::of(&meta)?;
        #[cfg(unix)]
        if meta.is_dir() && cap_std::fs::MetadataExt::dev(&meta) != device {
            return Err(invalid(format!(
                "another disk is mounted at {}",
                path.display()
            )));
        }
        #[cfg(windows)]
        if meta.is_dir() && cap_std::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
            return Err(invalid(format!(
                "{} is redirected to another place",
                path.display()
            )));
        }
        let directory = stamp.directory;
        out.insert(path.clone(), stamp);
        if directory {
            let sub = dir.open_dir_nofollow(name).map_err(|e| at(&path, e))?;
            walk(&sub, &path, out)?;
        }
    }
    Ok(())
}

/// Deletes exactly the entries that were read, and takes each out of `left` once it is gone.
fn clear(dir: &Dir, below: &Path, left: &mut BTreeMap<PathBuf, Stamp>) -> io::Result<()> {
    for name in names(dir).map_err(|e| at(below, e))? {
        if below.as_os_str().is_empty() && name == ".git" {
            continue;
        }
        let path = below.join(&name);
        let gone = (|| {
            let meta = dir.symlink_metadata(&name)?;
            if !left.get(&path).map_or(Ok(false), |s| s.still(&meta))? {
                return Err(invalid("it was added or changed meanwhile"));
            }
            Ok(meta.is_dir())
        })()
        .map_err(|e| at(&path, e))?;
        if gone {
            clear(
                &dir.open_dir_nofollow(&name).map_err(|e| at(&path, e))?,
                &path,
                left,
            )?;
            dir.remove_dir(&name)
        } else {
            dir.remove_file_or_symlink(&name)
        }
        .map_err(|e| at(&path, e))?;
        left.remove(&path);
    }
    Ok(())
}

/// Takes away the cleared folder with its `.git` file, only while nothing else is in it.
/// `git worktree remove` would also delete what a program wrote there since.
fn take(path: &Path, root: Dir) -> io::Result<()> {
    let pointer = root.read(".git")?;
    root.remove_file(".git")?;
    drop(root);
    // Windows keeps the folder a program runs in, such as a Git that just read it.
    let tries = if cfg!(windows) { 20 } else { 1 };
    for _ in 0..tries {
        let Err(e) = fs::remove_dir(path) else {
            return Ok(());
        };
        let root = scoped::root(path)?;
        if !names(&root)?.is_empty() {
            let mut new = cap_std::fs::OpenOptions::new();
            root.open_with(".git", new.write(true).create_new(true))?
                .write_all(&pointer)?;
            return Err(io::Error::new(e.kind(), "a file was added meanwhile"));
        }
        if tries > 1 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    // Empty, it may stay.
    Ok(())
}

/// Git's own files for the worktree at `path`, which are gone once it is removed.
pub(super) fn admin(path: &Path) -> io::Result<PathBuf> {
    let dir = PathBuf::from(git::git_line(&read(
        path,
        &["rev-parse", "--absolute-git-dir"],
    )?)?);
    if dir.parent().and_then(Path::file_name) != Some("worktrees".as_ref()) {
        return Err(invalid("Git keeps its files in an unknown place"));
    }
    Ok(dir)
}

/// The same as a handle, only if it is the folder `checkout` was read with. A program in the
/// worktree can point `.git` to another worktree's at any time.
fn own_admin(path: &Path, checkout: &Checkout) -> io::Result<Dir> {
    let dir = scoped::root(&crate::canonical_path(&admin(path)?)?)?;
    if !checkout.is_admin(&dir)? {
        return Err(invalid("its .git file was changed meanwhile"));
    }
    Ok(dir)
}

/// Git reading `path`: no lock taken, and no cache that could hide a change.
fn read(path: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    git::checked(
        git::git(path)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
            ])
            .args(args)
            .output()?,
    )
}

fn lost(path: &Path, index: &[u8]) -> io::Result<Vec<Lost>> {
    let status = read(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--ignored",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    let kinds = ["staged", "changed", "untracked", "ignored", "hidden", MADE];
    let mut kinds = kinds.map(|kind| Lost {
        kind,
        files: vec![],
    });
    for row in status.split(|b| *b == 0).filter(|row| !row.is_empty()) {
        let [x, y, b' ', name @ ..] = row else {
            return Err(io::Error::other(
                "Git listed the changes in an unknown form",
            ));
        };
        let name = String::from_utf8_lossy(name).into_owned();
        match (x, y) {
            (b'?', _) => kinds[2].files.push(name),
            (b'!', _) => kinds[3].files.push(name),
            (x, y) => {
                if *y != b' ' {
                    kinds[1].files.push(name.clone());
                }
                if *x != b' ' {
                    kinds[0].files.push(name);
                }
            }
        }
    }
    let ignored = std::mem::take(&mut kinds[3].files);
    (kinds[3].files, kinds[5].files) = made::apart(path, ignored, index);
    kinds[4].files = hidden(path, index);
    Ok(kinds.into_iter().filter(|l| !l.files.is_empty()).collect())
}

/// The submodules the index lists.
pub(super) fn submodules(index: &[u8]) -> impl Iterator<Item = Cow<'_, str>> {
    let rows = index.split(|b| *b == 0);
    rows.filter(|row| row.get(1..).is_some_and(|row| row.starts_with(b" 160000 ")))
        .filter_map(|row| row.splitn(2, |b| *b == b'\t').nth(1))
        .map(String::from_utf8_lossy)
}

/// Files marked assume-unchanged or skip-worktree, in which Git reports no change.
pub(super) fn hidden(path: &Path, index: &[u8]) -> Vec<String> {
    let mut files = vec![];
    for row in index.split(|b| *b == 0) {
        if row
            .first()
            .is_some_and(|t| *t == b'S' || t.is_ascii_lowercase())
            && let Some(tab) = row.iter().position(|b| *b == b'\t')
        {
            let name = String::from_utf8_lossy(&row[tab + 1..]).into_owned();
            if name.contains(char::REPLACEMENT_CHARACTER)
                || fs::symlink_metadata(path.join(&name)).is_ok()
            {
                files.push(name);
            }
        }
    }
    files
}

/// What Git leaves out as it is on any other branch, or a tag, remote branch or stash.
pub(super) fn elsewhere(branch: Option<&str>) -> Vec<String> {
    let mut args = vec!["--not".to_owned()];
    // Git deletes these with a worktree, so they keep nothing.
    args.extend(["bisect", "worktree", "rewritten"].map(|r| format!("--exclude=refs/{r}/*")));
    args.extend(branch.map(|b| format!("--exclude=refs/heads/{b}")));
    args.push("--glob=refs/*".into());
    args
}

/// Commits no other branch, tag, remote branch or stash holds.
pub(super) fn only_here(project: &Path, head: &str, branch: Option<&str>) -> io::Result<u64> {
    let elsewhere = elsewhere(branch);
    let mut args = vec!["rev-list", "--count", head];
    args.extend(elsewhere.iter().map(String::as_str));
    git::git_line(&read(project, &args)?)?
        .trim()
        .parse()
        .map_err(io::Error::other)
}

impl Store {
    /// What a forced deletion of this worktree would lose, or why it is not possible.
    pub fn preview_force_removal(&self, p: &Project, path: &Path) -> io::Result<ForcePlan> {
        self.force_plan(&self.catalog()?, p, path)
    }

    fn force_plan(&self, c: &Catalog, p: &Project, path: &Path) -> io::Result<ForcePlan> {
        let plan = self.removal(c, p, path, Some(false))?;
        let refuse = |why: &str| Err(invalid(why));
        if plan.workspace.is_main {
            return refuse("it is the project's main checkout");
        }
        if plan.locked {
            return refuse("it is locked. Unlock it with git worktree unlock first");
        }
        if plan.pinned {
            return refuse("it is pinned. Unpin it first");
        }
        if let Some(other) = plan.nested.first() {
            return Err(invalid(format!(
                "it contains another checkout at {}. Move or delete that first",
                other.display()
            )));
        }
        let holds = |dir: &Path| crate::canonical_path(dir).map(|dir| dir.starts_with(path));
        if holds(self.profile_dir())? || dirs::home_dir().is_some_and(|d| holds(&d).unwrap_or(true))
        {
            return refuse("it contains your home folder or Ruca's own data");
        }
        let Some(head) = plan.workspace.head else {
            return refuse("it has no commit yet");
        };
        // Also refuses a path that is a link, or that this repository's Git no longer points to.
        let checkout = Checkout::read(&p.path, path)?;
        let admin = admin(path)?;
        match fs::read_dir(admin.join("modules")).map(|mut rows| rows.next().is_some()) {
            Ok(true) => return refuse("it contains submodules with their own Git data"),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let mut unfinished = None;
        for (file, name) in UNFINISHED {
            if unfinished.is_none() && admin.join(file).try_exists()? {
                unfinished = Some(name);
            }
        }
        // Files first: one that changes while Git reads differs from its stamp at the next read.
        let mut entries = BTreeMap::new();
        walk(&scoped::root(path)?, Path::new(""), &mut entries)?;
        let index = read(path, &["ls-files", "--stage", "-v", "-z"])?;
        Ok(ForcePlan {
            path: path.to_owned(),
            only_here: only_here(&p.path, &head, plan.workspace.branch.as_deref())?,
            only_logged: branch::only_in_own_log(&p.path, path, Some(&head))?,
            branch: plan.workspace.branch,
            head,
            lost: lost(path, &index)?,
            unfinished,
            children: plan.children,
            index: Sha256::digest(&index).to_vec(),
            checkout,
            entries,
        })
    }

    /// Deletes the worktree and the work in it if all of it is still as `shown`. Its branch
    /// stays, and its children stay on their own. Returns why Ruca could not record it, for a
    /// worktree that is gone all the same. `first` runs once no Git of Ruca works in it any more
    /// and none can start, before it is compared with `shown`.
    pub fn force_remove_worktree(
        &self,
        p: &Project,
        shown: &ForcePlan,
        first: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Option<String>> {
        let path = &shown.path;
        let untouched =
            |e: io::Error| io::Error::new(e.kind(), format!("Nothing was deleted: {e}"));
        let _git_mutation = activity::try_exclusive(self.profile_dir(), path).map_err(untouched)?;
        first().map_err(untouched)?;
        // The catalog is free again while the files go, which can take a while: windows write to
        // it from their frames.
        let mut left = self
            .change_catalog_if(|c| {
                let now = self.force_plan(c, p, path)?;
                if now != *shown {
                    return Err(invalid(
                        "something in this worktree was added or changed since. Review it again.",
                    ));
                }
                Ok((now.entries, false))
            })
            .map_err(untouched)?;
        let admin = own_admin(path, &shown.checkout).map_err(untouched)?;
        let root = scoped::root(path).map_err(untouched)?;
        let files =
            |left: &BTreeMap<PathBuf, Stamp>| left.values().filter(|s| !s.directory).count();
        let all = files(&left);
        // Git's own file goes last, so a deletion that stops leaves the worktree listed.
        let cleared = clear(&root, Path::new(""), &mut left).and_then(|()| take(path, root));
        if let Err(e) = cleared {
            let left = match files(&left) {
                0 => String::new(),
                n => format!(" {n} of {all} files are left in {}.", path.display()),
            };
            return Err(io::Error::other(format!(
                "Deleting stopped partway: {e}.{left} The worktree stays listed, and its commits are untouched."
            )));
        }
        // What `git worktree remove` does last.
        admin.remove_open_dir_all().map_err(|e| {
            io::Error::other(format!(
                "The files are deleted, but Git kept the worktree: {e}"
            ))
        })?;
        Ok(self.record_removed(p, path).err().map(|e| e.to_string()))
    }

    /// Its children are those of now: one may have got another parent while the files went.
    pub(super) fn record_removed(&self, p: &Project, path: &Path) -> io::Result<()> {
        self.change_catalog(|c| {
            for (child, meta) in c.metadata.get_mut(&p.path).into_iter().flatten() {
                if meta.parent.as_deref() != Some(path) {
                    continue;
                }
                meta.parent = None;
                if let Some(tree) = c.worktree_lineage.get_mut(&p.path) {
                    tree.set(&p.path, child, None)?;
                }
            }
            Self::forget_removed(c, p, path);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
