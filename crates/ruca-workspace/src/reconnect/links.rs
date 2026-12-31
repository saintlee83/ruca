//! Repair only the two recorded links of each linked checkout. Even with
//! explicit path arguments, Git's worktree repair also visits other checkouts.
use crate::{
    canonical_path,
    index::scoped::root,
    invalid,
    lineage::{Checkout, FileId},
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, ErrorKind, Read},
    path::{Component, Path, PathBuf},
};

type Known = BTreeMap<PathBuf, Checkout>;
const LIMIT: u64 = 8192;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Links {
    rows: Vec<Link>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    before: PathBuf,
    work: PathBuf,
    admin: PathBuf,
    checkout: Checkout,
    common: Saved,
    forward: Pointer,
    back: Pointer,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pointer {
    seen: Saved,
    expected: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    id: FileId,
    text: String,
    #[cfg(unix)]
    access: (u32, u32, u32),
    #[cfg(windows)]
    access: (u32, Vec<u32>),
}

fn changed() -> io::Error {
    invalid(
        "A Git worktree or its connection files changed. Check the worktrees and locate the project again.",
    )
}

fn check(test: bool) -> io::Result<()> {
    test.then_some(()).ok_or_else(changed)
}

fn absent(dir: &Dir, name: &str) -> io::Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

fn id(dir: &Dir) -> io::Result<FileId> {
    FileId::from(dir.dir_metadata()?)
}

impl Saved {
    fn read(dir: &Dir, name: &str) -> io::Result<(Self, File)> {
        let entry = dir.symlink_metadata(name)?;
        check(entry.is_file() && entry.len() <= LIMIT)?;
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
        let mut file = dir.open_with(name, &options)?;
        let meta = file.metadata()?;
        check(meta.is_file() && meta.len() <= LIMIT && cap_fs_ext::MetadataExt::nlink(&meta) == 1)?;
        #[cfg(unix)]
        let access = {
            use cap_std::fs::MetadataExt;
            check(meta.mode() & 0o7002 == 0)?;
            (meta.mode(), meta.uid(), meta.gid())
        };
        #[cfg(windows)]
        let access = {
            use cap_std::fs::MetadataExt;
            check(meta.file_attributes() & 0x400 == 0 && entry.file_attributes() & 0x400 == 0)?;
            (
                meta.file_attributes(),
                crate::file_metadata::security_descriptor(&file.try_clone()?.into_std())?,
            )
        };
        let size = meta.len();
        let id = FileId::from(meta)?;
        let mut text = String::new();
        file.by_ref().take(LIMIT + 1).read_to_string(&mut text)?;
        check(text.len() as u64 == size)?;
        #[cfg(unix)]
        check(FileId::from(entry)? == id && FileId::from(dir.symlink_metadata(name)?)? == id)?;
        Ok((
            Self {
                id,
                text,
                #[cfg(any(unix, windows))]
                access,
            },
            file,
        ))
    }

    fn same_access(&self, other: &Self) -> bool {
        #[cfg(any(unix, windows))]
        return self.access == other.access;
        #[cfg(not(any(unix, windows)))]
        return self == other;
    }
}

/// Derive the only permissible spelling from two trusted endpoints. A
/// relative pointer may climb to a common ancestor, never through a link.
fn spelling(base: &Path, endpoint: &Path, relative: bool) -> io::Result<String> {
    let path = if relative {
        let top = base
            .ancestors()
            .find(|p| endpoint.starts_with(p))
            .ok_or_else(changed)?;
        let mut result = PathBuf::new();
        for _ in base.strip_prefix(top).map_err(|_| changed())? {
            result.push("..");
        }
        result.join(endpoint.strip_prefix(top).map_err(|_| changed())?)
    } else {
        endpoint.to_owned()
    };
    let text = path.to_str().ok_or_else(changed)?;
    check(!text.chars().any(char::is_control))?;
    #[cfg(windows)]
    return Ok(text.replace('\\', "/"));
    #[cfg(not(windows))]
    Ok(text.to_owned())
}

impl Pointer {
    fn read(
        dir: &Dir,
        file: &str,
        bases: (&Path, &Path),
        targets: (&Path, &Path),
        style: &mut Option<bool>,
    ) -> io::Result<Self> {
        let seen = Saved::read(dir, file)?.0;
        let prefix = if file == ".git" { "gitdir: " } else { "" };
        let line = seen.text.strip_prefix(prefix).ok_or_else(changed)?;
        let end = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
        let path = line.strip_suffix(end).ok_or_else(changed)?;
        let relative = !Path::new(path).is_absolute();
        if style
            .replace(relative)
            .is_some_and(|other| other != relative)
        {
            return Err(invalid(
                "This project uses mixed Git worktree paths. Repair the worktrees with Git first.",
            ));
        }
        let before = spelling(bases.0, targets.0, relative)?;
        let after = spelling(bases.1, targets.1, relative)?;
        check(path == before || path == after)?;
        let expected = format!("{prefix}{after}{end}");
        check(expected.len() as u64 <= LIMIT)?;
        #[cfg(unix)]
        if seen.text != expected {
            // SAFETY: only reads the current effective user.
            check(seen.access.1 == unsafe { libc::geteuid() } && seen.access.0 & 0o200 != 0)?;
        }
        Ok(Self { seen, expected })
    }

    fn needs_repair(&self) -> bool {
        self.seen.text != self.expected
    }

    fn accepts(&self, now: &Self) -> bool {
        self.expected == now.expected
            && (self.seen == now.seen
                || self.needs_repair() && !now.needs_repair() && self.seen.same_access(&now.seen))
    }
}

impl Link {
    fn accepts(&self, now: &Self) -> bool {
        self.before.as_os_str() == now.before.as_os_str()
            && self.work.as_os_str() == now.work.as_os_str()
            && self.admin.as_os_str() == now.admin.as_os_str()
            && self.checkout == now.checkout
            && self.common == now.common
            && self.forward.accepts(&now.forward)
            && self.back.accepts(&now.back)
    }
}

fn working(from: &Path, to: &Path, old: &Path) -> io::Result<PathBuf> {
    check(
        old.is_absolute()
            && old != from
            && !from.starts_with(old)
            && !old.starts_with(to)
            && !to.starts_with(old)
            && old.components().all(|part| {
                !matches!(part, Component::ParentDir | Component::CurDir)
                    && !crate::spelling::is_git(part.as_os_str())
            }),
    )?;
    let work = old
        .strip_prefix(from)
        .map_or_else(|_| old.to_owned(), |suffix| to.join(suffix));
    check(canonical_path(&work)? == work)?;
    Ok(work)
}

/// Only the catalog supplies candidate working directories. The text of
/// either pointer, and even a deserialized request, never determines a path.
fn inspect(
    from: &Path,
    to: &Path,
    before: &Path,
    checkout: &Checkout,
    name: &str,
    style: &mut Option<bool>,
) -> io::Result<(Link, Dir, Dir)> {
    let work = working(from, to, before)?;
    let folder = root(&work)?;
    let common = root(to)?.open_dir_nofollow(".git")?;
    let admin = common
        .open_dir_nofollow("worktrees")?
        .open_dir_nofollow(name)?;
    check(checkout.matches_relocated(&id(&folder)?, &id(&common)?, &id(&admin)?))?;
    if !absent(&admin, "locked")?
        || !absent(&admin, "index.lock")?
        || !absent(&admin, "gitdir.lock")?
        || !absent(&folder, ".git.lock")?
    {
        return Err(invalid(format!(
            "Git worktree {} is locked. Check it before reconnecting.",
            work.display()
        )));
    }
    if work == before
        && !absent(&admin, "modules")?
        && admin
            .open_dir_nofollow("modules")?
            .entries()?
            .next()
            .transpose()?
            .is_some()
    {
        return Err(invalid(format!(
            "External worktree {} has submodules. Repair its Git connections first.",
            work.display()
        )));
    }
    check(admin.symlink_metadata("HEAD")?.is_file())?;
    let shared = Saved::read(&admin, "commondir")?.0;
    check(matches!(shared.text.as_str(), "../..\n" | "../..\r\n"))?;
    let old = from.join(".git/worktrees").join(name);
    let new = to.join(".git/worktrees").join(name);
    let forward = Pointer::read(&folder, ".git", (before, &work), (&old, &new), style)?;
    let back = Pointer::read(
        &admin,
        "gitdir",
        (&old, &new),
        (&before.join(".git"), &work.join(".git")),
        style,
    )?;
    let link = Link {
        before: before.into(),
        work,
        admin: new,
        checkout: checkout.clone(),
        common: shared,
        forward,
        back,
    };
    Ok((link, folder, admin))
}

impl Links {
    pub(super) fn review(from: &Path, to: &Path, known: &Known) -> io::Result<Self> {
        check(
            from != to
                && from.is_absolute()
                && to.is_absolute()
                && from
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == ErrorKind::NotFound)
                && canonical_path(to)? == to,
        )?;
        let common = root(to)?.open_dir_nofollow(".git")?;
        check(absent(&common, "commondir")?)?;
        if known.is_empty() && absent(&common, "worktrees")? {
            return Ok(Self::default());
        }
        let common_id = id(&common)?;
        let admins = common.open_dir_nofollow("worktrees")?;
        let mut names = BTreeMap::new();
        for entry in admins.entries()? {
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|_| changed())?;
            check(entry.file_type()?.is_dir() && !name.chars().any(char::is_control))?;
            let key = id(&admins.open_dir_nofollow(&name)?)?;
            names.insert(name, key);
        }
        check(names.len() == known.len())?;
        let mut style = None;
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for (old, checkout) in known {
            let work = working(from, to, old)?;
            let key = id(&root(&work)?)?;
            check(seen.insert(key.clone()))?;
            // Git can give two equally named folders different admin names.
            let name = names
                .iter()
                .find_map(|(name, admin)| {
                    checkout
                        .matches_relocated(&key, &common_id, admin)
                        .then(|| name.clone())
                })
                .ok_or_else(changed)?;
            names.remove(&name);
            rows.push(inspect(from, to, old, checkout, &name, &mut style)?.0);
        }
        let links = Self { rows };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        if !links.files().is_empty() {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "Repair the Git worktree connections before reconnecting this project on this system.",
            ));
        }
        Ok(links)
    }

    fn checked(&self, from: &Path, to: &Path, known: &Known) -> io::Result<Self> {
        let now = Self::review(from, to, known)?;
        check(
            self.rows.len() == now.rows.len()
                && self
                    .rows
                    .iter()
                    .zip(&now.rows)
                    .all(|(saved, row)| saved.accepts(row)),
        )?;
        Ok(now)
    }

    pub(super) fn validate(&self, from: &Path, to: &Path, known: &Known) -> io::Result<()> {
        self.checked(from, to, known).map(drop)
    }

    /// A per-checkout core.worktree can redirect Git even when both
    /// pointers look right. Inspect the verified admin without following
    /// the broken link in the working directory.
    pub(super) fn check_roots(&self, primary: &Path) -> io::Result<()> {
        for row in &self.rows {
            let mut cmd = crate::git::git(primary);
            cmd.arg("--git-dir")
                .arg(&row.admin)
                .args([
                    "-c",
                    "core.fsmonitor=false",
                    "config",
                    "--includes",
                    "--get-all",
                    "core.worktree",
                ])
                .env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_TERMINAL_PROMPT", "0");
            let result = crate::git::output_within(&mut cmd, std::time::Duration::from_secs(3))?;
            if result.status.code() != Some(1)
                || !result.stdout.is_empty()
                || !result.stderr.is_empty()
            {
                return Err(invalid(
                    "Check the Git worktree configuration before reconnecting.",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn paths(&self) -> Vec<(&Path, &Path)> {
        self.rows
            .iter()
            .map(|row| (row.before.as_path(), row.work.as_path()))
            .collect()
    }

    pub(super) fn files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for row in &self.rows {
            if row.forward.needs_repair() {
                files.push(row.work.join(".git"));
            }
            if row.back.needs_repair() {
                files.push(row.admin.join("gitdir"));
            }
        }
        files
    }

    pub(super) fn repair(&self, from: &Path, to: &Path, known: &Known) -> io::Result<()> {
        let pending = self.checked(from, to, known)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        for row in &pending.rows {
            let name = row
                .admin
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(changed)?;
            let open = || inspect(from, to, &row.before, &row.checkout, name, &mut None);
            for forward in [true, false] {
                let (now, work, admin) = open()?;
                check(row.accepts(&now))?;
                let (dir, file, pointer) = if forward {
                    (&work, ".git", &now.forward)
                } else {
                    (&admin, "gitdir", &now.back)
                };
                if pointer.needs_repair() {
                    replace(dir, file, pointer, || check(now.accepts(&open()?.0)))?;
                }
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        check(pending.files().is_empty())?;
        let done = self.checked(from, to, known)?;
        check(done.files().is_empty())?;
        for row in done.rows {
            check(Checkout::read(to, &row.work)? == row.checkout)?;
        }
        Ok(())
    }
}

/// Exchange with an already written sibling. A rename over the destination
/// could discard a file that arrived after our last comparison. Exchange
/// keeps that entry available for inspection and, on a race, restoration.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn replace(
    dir: &Dir,
    name: &str,
    pointer: &Pointer,
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    use cap_std::fs::OpenOptionsExt;
    use rustix::fs::{Mode, OFlags, RenameFlags, fsync, openat, renameat_with};
    use std::io::Write;

    let (before, original) = Saved::read(dir, name)?;
    check(before == pointer.seen)?;
    let temp = format!(".ruca-reconnect-{}", uuid::Uuid::new_v4());
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .follow(FollowSymlinks::No);
    let mut staged = dir.open_with(&temp, &options)?;
    let ours = FileId::from(staged.metadata()?)?;
    let stage = (|| {
        staged.write_all(pointer.expected.as_bytes())?;
        crate::file_metadata::preserve(&original.into_std(), &staged)?;
        staged.sync_all()?;
        let ready = Saved::read(dir, &temp)?.0;
        check(ready.id == ours && ready.text == pointer.expected && before.same_access(&ready))?;
        verify()?;
        check(Saved::read(dir, name)?.0 == before && Saved::read(dir, &temp)?.0 == ready)?;
        Ok::<_, io::Error>(ready)
    })();
    let exchange =
        || renameat_with(dir, &temp, dir, name, RenameFlags::EXCHANGE).map_err(io::Error::from);
    let sync = || {
        let fd = openat(
            dir,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok::<_, io::Error>(fsync(fd)?)
    };
    let ready = match stage.and_then(|ready| exchange().map(|()| ready)) {
        Ok(ready) => ready,
        Err(error) => {
            if dir
                .symlink_metadata(&temp)
                .and_then(FileId::from)
                .is_ok_and(|id| id == ours)
            {
                let _ = dir.remove_file(&temp);
            }
            return Err(error);
        }
    };
    let is = |path: &str, saved: &Saved| Saved::read(dir, path).is_ok_and(|(now, _)| &now == saved);
    if is(name, &ready) && is(&temp, &before) {
        dir.remove_file(&temp)?;
        return sync();
    }
    // If another writer already replaced our published file, keep both
    // entries rather than guessing which should be removed.
    if is(name, &ready) && exchange().is_ok() && is(&temp, &ready) {
        dir.remove_file(&temp)?;
        sync()?;
        return Err(changed());
    }
    Err(io::Error::other(format!(
        "The Git connection changed during repair. Inspect {name} and the saved file {temp} beside it before retrying."
    )))
}

#[cfg(test)]
mod tests;
