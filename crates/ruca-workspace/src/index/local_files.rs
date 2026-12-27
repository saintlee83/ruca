//! Local discard operates on literal, individually selected Git paths. Risk scans never modify files.
use super::{checkout, literal_path};
use crate::{
    Store, git, invalid,
    spelling::{self, AS_NAMED},
};
#[cfg(unix)]
use cap_fs_ext::OpenOptionsSyncExt;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) fn components(p: &Path) -> io::Result<Vec<&str>> {
    path_components(p, false)
}

/// As [`components`], with the joiners that some languages and emoji need in a name, and with
/// the names only Windows gives a meaning to where it is not running.
pub(super) fn local_components(p: &Path) -> io::Result<Vec<&str>> {
    path_components(p, true)
}

fn path_components(p: &Path, local: bool) -> io::Result<Vec<&str>> {
    let unix_names = local && cfg!(unix);
    let joiner = |c| matches!(c, '\u{200c}' | '\u{200d}');
    if !literal_path(p) {
        return Err(invalid("Specify a literal path inside this worktree"));
    }
    let mut names = Vec::new();
    for c in p.iter() {
        let s = c.to_str().ok_or_else(|| invalid("Expected a UTF-8 path"))?;
        let stem = s
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        let dos = matches!(
            stem.as_str(),
            "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|s| {
                matches!(
                    s,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            });
        let unsupported = s.chars().any(|c| match c {
            ':' | '\\' | '\n' | '\t' | '\r' => !unix_names,
            _ if joiner(c) => !local,
            _ => c.is_control() || matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'),
        });
        let windows_only = s.ends_with([' ', '.'])
            || dos
            || stem
                .rsplit_once('~')
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if s.is_empty()
            // HFS+ takes no notice of the joiners.
            || s.replace(joiner, "").eq_ignore_ascii_case(".git")
            || unsupported
            || !unix_names && windows_only
        {
            return Err(invalid("Unsupported or protected Git worktree path"));
        }
        names.push(s);
    }
    Ok(names)
}
pub(super) fn link(meta: &cap_std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}
pub(super) fn real_dir(parent: &Dir, name: &str) -> io::Result<Dir> {
    let child = parent.open_dir_nofollow(name)?;
    if link(&child.dir_metadata()?) {
        return Err(invalid("Refuse redirected directory"));
    }
    Ok(child)
}
pub(super) fn child_root(dir: &Dir) -> io::Result<bool> {
    let has = |name| match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    Ok(has(".git")? || (has("HEAD")? && (has("objects")? || has("commondir")?)))
}

type FileId = (u64, u64);
pub(super) fn id(dir: &Dir) -> io::Result<FileId> {
    use cap_fs_ext::MetadataExt;
    let m = dir.dir_metadata()?;
    Ok((m.dev(), m.ino()))
}
#[derive(Default, PartialEq)]
pub(crate) struct Protected {
    roots: std::collections::HashSet<FileId>,
    parents: std::collections::HashSet<FileId>,
}
impl Protected {
    #[cfg(feature = "git-inspection")]
    pub(super) fn allows(&self, dir: &Dir) -> bool {
        id(dir).is_ok_and(|id| !self.roots.contains(&id))
    }

    pub(crate) fn load(root: &Dir, store: &Store) -> io::Result<Self> {
        Self::load_matching(root, store, |_| true)
    }
    pub(crate) fn load_matching(
        root: &Dir,
        store: &Store,
        include: impl Fn(&Path) -> bool,
    ) -> io::Result<Self> {
        let root = id(root)?;
        let mut protected = Self::default();
        for path in store
            .list()?
            .into_iter()
            .map(|p| p.path)
            .chain(std::iter::once(store.profile_dir().to_owned()))
            .filter(|path| include(path))
        {
            let mut ancestry = Vec::new();
            for p in path.ancestors() {
                let dir = match Dir::open_ambient_dir(p, cap_std::ambient_authority()) {
                    Ok(dir) => dir,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e),
                };
                let identity = id(&dir)?;
                if identity == root {
                    if let Some((entry, parents)) = ancestry.split_first() {
                        protected.roots.insert(*entry);
                        protected.parents.extend(parents);
                    }
                    break;
                }
                ancestry.push(identity);
            }
        }
        Ok(protected)
    }
}
fn check_discard_path(root: &Dir, p: &Path, protected: &Protected) -> io::Result<()> {
    checked_parent(root.try_clone()?, &local_components(p)?, protected).map(|_| ())
}

pub(crate) fn checked_parent(
    mut dir: Dir,
    parts: &[&str],
    protected: &Protected,
) -> io::Result<Option<Dir>> {
    for (i, name) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        let meta = match dir.symlink_metadata(name) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(last.then_some(dir)),
            Err(e) => return Err(e),
        };
        if link(&meta) {
            if last {
                return Ok(Some(dir));
            }
            return Err(invalid(
                "Refuse to change a path through a linked directory",
            ));
        }
        if meta.is_dir() {
            let child = real_dir(&dir, name)?;
            let identity = id(&child)?;
            if protected.roots.contains(&identity) || last && protected.parents.contains(&identity)
            {
                return Err(invalid(
                    "Path overlaps a registered project or private profile",
                ));
            }
            if child_root(&child)? {
                return Err(invalid("Refuse to change a nested Git repository"));
            }
            if !last {
                dir = child;
            }
        } else if !last {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "A worktree path parent is not a directory",
            ));
        }
    }
    Ok(Some(dir))
}

/// The folder a conflicted file is in. None if there is none, as when a file has its name now.
pub(super) fn conflict_parent(
    store: &Store,
    worktree: &Path,
    path: &Path,
) -> io::Result<Option<Dir>> {
    let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let protected = Protected::load(&root, store)?;
    match checked_parent(root, &local_components(path)?, &protected) {
        Err(e) if e.kind() == io::ErrorKind::NotADirectory => Ok(None),
        parent => parent,
    }
}

/// The folders above `paths` that are Git repositories of their own though Git lists the files
/// in them, as a bare one or one whose worktree was removed. A discard refuses those files.
pub fn nested_repositories(worktree: &Path, paths: &[String]) -> BTreeSet<String> {
    let Ok(root) = Dir::open_ambient_dir(worktree, cap_std::ambient_authority()) else {
        return BTreeSet::new();
    };
    let folders: BTreeSet<&str> = paths
        .iter()
        .flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at]))
        .collect();
    folders
        .into_iter()
        .filter(|folder| {
            let opened = root.open_dir(folder);
            opened.and_then(|dir| child_root(&dir)).unwrap_or(false)
        })
        .map(str::to_owned)
        .collect()
}

/// Whether `dir` holds a file that is neither one of `discarded` nor inside one.
fn holds_other_files(dir: &Dir, path: &Path, discarded: &[PathBuf]) -> io::Result<bool> {
    for entry in dir.entries()? {
        let entry = entry?;
        let path = path.join(entry.file_name());
        if discarded.iter().any(|d| path.starts_with(d)) {
            continue;
        }
        if !entry.file_type()?.is_dir() || holds_other_files(&entry.open_dir()?, &path, discarded)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The files of `tracked` that only `git add --intent-to-add` put in the index, which has no
/// content of theirs to go back to. Refuses one in conflict, which Git would not restore.
fn intended(worktree: &Path, tracked: &[&Path]) -> io::Result<Vec<PathBuf>> {
    let mut cmd = git::git(worktree);
    cmd.args([
        "--literal-pathspecs",
        "-c",
        AS_NAMED,
        "diff",
        "--name-status",
        "--no-renames",
        "--diff-filter=AU",
        "-z",
        "--",
    ])
    .args(tracked);
    let listed = crate::changes::bounded_output(cmd)?;
    if listed.truncated || listed.text.contains('\u{fffd}') {
        return Err(invalid("Select fewer UTF-8 tracked paths to discard"));
    }
    let mut fields = listed.text.split_terminator('\0');
    let mut names = Vec::new();
    while let (Some(kind), Some(name)) = (fields.next(), fields.next()) {
        if kind == "U" {
            return Err(invalid(format!(
                "Nothing was discarded. {name} is in conflict. Resolve it, then try again."
            )));
        }
        names.push(PathBuf::from(name));
    }
    Ok(names)
}

/// The most paths one discard takes.
pub const MAX_DISCARD: usize = 1000;

pub fn discard(store: &Store, worktree: &Path, paths: &[PathBuf]) -> io::Result<()> {
    discard_paths(store, worktree, paths, false)
}

/// The same for paths that were shown as files. One that became a folder meanwhile is refused:
/// nobody was asked about what is in it.
pub fn discard_files(store: &Store, worktree: &Path, files: &[PathBuf]) -> io::Result<()> {
    discard_paths(store, worktree, files, true)
}

fn discard_paths(
    store: &Store,
    worktree: &Path,
    paths: &[PathBuf],
    only_files: bool,
) -> io::Result<()> {
    checkout(worktree)?;
    if paths.is_empty() || paths.len() > MAX_DISCARD {
        return Err(invalid("Select 1 to 1000 paths to discard"));
    }
    let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let protected = Protected::load(&root, store)?;
    let became_a_folder = |p: &Path| {
        invalid(format!(
            "Nothing was discarded. {} was a file and is a folder now. Look at what is in it, then try again.",
            p.display()
        ))
    };
    let mut tracked: Vec<&Path> = Vec::new();
    let mut untracked: Vec<&Path> = Vec::new();
    let mut restored = Vec::new();
    // A file that Git has under another name than the disk is not a new one to delete.
    let named = spelling::in_index(worktree, paths)?;
    for (path, named) in paths.iter().zip(&named) {
        check_discard_path(&root, path, &protected)?;
        let p = named.as_deref().unwrap_or(path);
        let mut cmd = git::git(worktree);
        cmd.args(["--literal-pathspecs", "-c", AS_NAMED, "ls-files", "-z"])
            .arg("--")
            .arg(p);
        let entries = crate::changes::bounded_output(cmd)?;
        if entries.truncated || entries.text.contains('\u{fffd}') {
            return Err(invalid("Select fewer UTF-8 tracked paths to discard"));
        }
        if entries.text.is_empty() {
            untracked.push(path);
        } else {
            for file in entries.text.split_terminator('\0') {
                if only_files && Path::new(file) != p.as_path() {
                    return Err(became_a_folder(p));
                }
                check_discard_path(&root, Path::new(file), &protected)?;
                restored.push(PathBuf::from(file));
            }
            tracked.push(p);
        }
    }
    let intended = match tracked.is_empty() {
        true => vec![],
        false => intended(worktree, &tracked)?,
    };
    restored.retain(|file| !intended.contains(file));
    tracked.retain(|p| restored.iter().any(|file| file.starts_with(p)));
    untracked.extend(intended.iter().map(PathBuf::as_path));
    let untracked: Vec<_> = spelling::all_on_disk(worktree, untracked.into_iter()).collect();
    // Git's restore deletes a folder that took a tracked file's place, with everything in it.
    for file in &restored {
        if root.symlink_metadata(file).is_ok_and(|m| m.is_dir())
            && holds_other_files(
                &root.open_dir(file)?,
                &spelling::on_disk(worktree, file),
                &untracked,
            )?
        {
            return Err(invalid(format!(
                "Nothing was discarded. A folder with other files is now where {} was. Move it away, then try again.",
                file.display()
            )));
        }
    }
    let _mutation = super::activity::begin_in(store.profile_dir(), worktree)?;
    let folder = |p: &&&Path| root.symlink_metadata(p).is_ok_and(|m| m.is_dir());
    if only_files && let Some(p) = untracked.iter().find(folder) {
        return Err(became_a_folder(p));
    }
    if !intended.is_empty() {
        git::checked(
            git::git(worktree)
                .args(["--literal-pathspecs", "-c", AS_NAMED, "rm", "--cached"])
                .args(["--quiet", "--"])
                .args(&intended)
                .output()?,
        )?;
    }
    if !untracked.is_empty() {
        for p in &untracked {
            check_discard_path(&root, p, &protected)?;
        }
        // A single -f keeps nested repositories protected, including ones introduced mid-operation.
        git::checked(
            git::git(worktree)
                .args(["--literal-pathspecs", "clean", "-fdx", "--quiet", "--"])
                .args(untracked)
                .output()?,
        )?;
    }
    if !tracked.is_empty() {
        git::checked(
            git::git(worktree)
                .args([
                    "--literal-pathspecs",
                    "-c",
                    AS_NAMED,
                    "restore",
                    "--worktree",
                    "--no-recurse-submodules",
                    "--",
                ])
                .args(tracked)
                .output()?,
        )?;
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtRisk {
    pub count: usize,
    pub sample_paths: Vec<String>,
    pub paths: Vec<String>,
    pub complete: bool,
}
fn disposable(name: &str, dir: bool) -> bool {
    if dir {
        matches!(
            name,
            "node_modules"
                | "bower_components"
                | ".pnpm-store"
                | ".yarn"
                | "dist"
                | "build"
                | "out"
                | ".next"
                | ".nuxt"
                | ".svelte-kit"
                | ".angular"
                | ".expo"
                | ".output"
                | ".vite"
                | ".turbo"
                | ".parcel-cache"
                | ".cache"
                | "target"
                | ".gradle"
                | ".dart_tool"
                | "Pods"
                | "vendor"
                | "_build"
                | ".terraform"
                | "DerivedData"
                | ".build"
                | ".venv"
                | "venv"
                | "__pycache__"
                | ".pytest_cache"
                | ".mypy_cache"
                | ".ruff_cache"
                | ".tox"
                | "coverage"
                | ".nyc_output"
        )
    } else {
        matches!(
            name,
            ".DS_Store" | "Thumbs.db" | "desktop.ini" | ".eslintcache"
        ) || [".pyc", ".pyo", ".tsbuildinfo", ".log"]
            .iter()
            .any(|s| name.ends_with(s))
    }
}
struct Budget<'a> {
    worktree: (&'a Path, &'a Dir),
    primary: Option<(&'a Path, &'a Dir)>,
    entries: usize,
    bytes: u64,
    end: Instant,
}
impl Budget<'_> {
    fn charge(&mut self) -> io::Result<()> {
        if self.entries == 0 || Instant::now() >= self.end {
            return Err(io::Error::other("Scan limit reached"));
        }
        self.entries -= 1;
        Ok(())
    }
}
pub(super) fn small_file(dir: &Dir, name: &str, size: u64) -> io::Result<Vec<u8>> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    opts.nonblock(true);
    let f = dir.open_with(name, &opts)?;
    let m = f.metadata()?;
    if !m.is_file() || link(&m) || cap_fs_ext::MetadataExt::nlink(&m) != 1 || m.len() != size {
        return Err(io::Error::other("File changed during scan"));
    }
    let mut contents = Vec::new();
    f.take(size + 1).read_to_end(&mut contents)?;
    if contents.len() as u64 != size {
        return Err(io::Error::other("File changed during scan"));
    }
    Ok(contents)
}
fn at_risk(
    dir: &Dir,
    main: Option<&Dir>,
    relative: &Path,
    budget: &mut Budget<'_>,
    allowed: &dyn Fn(&Dir) -> io::Result<bool>,
) -> io::Result<bool> {
    budget.charge()?;
    let name = relative
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("Invalid ignored name"))?;
    let m = dir.symlink_metadata(name)?;
    if link(&m) || disposable(name, m.is_dir()) {
        return Ok(false);
    }
    if m.is_dir() {
        let child = real_dir(dir, name)?;
        if !allowed(&child)? {
            return Ok(false);
        }
        if child_root(&child)? {
            return Err(invalid("Nested repository"));
        }
        let other = match main.map(|d| real_dir(d, name)).transpose() {
            Ok(other) => other,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                None
            }
            Err(e) => return Err(e),
        };
        if let Some(other) = &other
            && (child_root(other)? || !allowed(other)?)
        {
            return Err(invalid("Main checkout directory is outside the scan"));
        }
        for entry in child.entries()? {
            let entry = entry?;
            let n = entry.file_name();
            if at_risk(&child, other.as_ref(), &relative.join(n), budget, allowed)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    if !m.is_file() {
        return Ok(false);
    }
    let Some(other) = main else {
        return Ok(true);
    };
    let other_meta = match other.symlink_metadata(name) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    let (resolved, copy_name, other_meta) = if link(&other_meta) {
        let target = other.read_link_contents(name)?;
        let primary = budget
            .primary
            .ok_or_else(|| invalid("Missing primary checkout"))?;
        let mut absolute = if target.is_absolute() {
            PathBuf::new()
        } else {
            primary.0.join(relative.parent().unwrap_or(Path::new("")))
        };
        // Only simplify leading parent components of a relative target. A later "link/.."
        // cannot be interpreted without consulting an unknown filesystem location.
        let mut normal = false;
        for part in target.components() {
            match part {
                std::path::Component::ParentDir if !normal && absolute.pop() => (),
                std::path::Component::ParentDir => {
                    return Err(invalid("Unverified main checkout link"));
                }
                std::path::Component::Normal(s) => {
                    normal = true;
                    absolute.push(s);
                }
                _ => absolute.push(part),
            }
        }
        let (root, target, lost) = if let Ok(rel) = absolute.strip_prefix(budget.worktree.0) {
            (budget.worktree.1, rel, true)
        } else if let Ok(rel) = absolute.strip_prefix(primary.0) {
            (primary.1, rel, false)
        } else {
            return Err(invalid("Main checkout link is outside the two checkouts"));
        };
        let parts = components(target)?;
        let (leaf, parents) = parts
            .split_last()
            .ok_or_else(|| invalid("Invalid main checkout link"))?;
        let mut parent = root.try_clone()?;
        for part in parents {
            budget.charge()?;
            parent = match real_dir(&parent, part) {
                Ok(d) => d,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    return Ok(true);
                }
                Err(e) => return Err(e),
            };
            if !allowed(&parent)? || child_root(&parent)? {
                return Err(invalid("Main checkout link enters a protected directory"));
            }
        }
        let meta = match parent.symlink_metadata(leaf) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e),
        };
        if link(&meta) {
            return Err(invalid("Unverified chain of main checkout links"));
        }
        if lost || !meta.is_file() {
            return Ok(true);
        }
        (Some(parent), (*leaf).to_owned(), meta)
    } else {
        (None, name.to_owned(), other_meta)
    };
    if !other_meta.is_file() || other_meta.len() != m.len() {
        return Ok(true);
    }
    let size = m.len();
    if size > 4 * 1024 * 1024 || 2 * size > budget.bytes {
        return Err(invalid("Content comparison limit reached"));
    }
    budget.bytes -= 2 * size;
    Ok(small_file(dir, name, size)?
        != small_file(resolved.as_ref().unwrap_or(other), &copy_name, size)?)
}

pub fn at_risk_files(worktree: &Path, main: Option<&Path>) -> io::Result<AtRisk> {
    let mut cmd = checkout(worktree)?;
    cmd.args([
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
        "--no-empty-directory",
    ]);
    let rows = crate::changes::bounded_output(cmd)?;
    let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let primary = main
        .map(|p| Dir::open_ambient_dir(p, cap_std::ambient_authority()))
        .transpose()?;
    let listing = rows.text.rsplit_once('\0').map_or("", |(s, _)| s);
    at_risk_entries(
        (worktree, &root),
        main.zip(primary.as_ref()),
        listing.split('\0'),
        !rows.truncated,
        &|_| Ok(true),
    )
}

/// Classify already enumerated ignored paths using pinned directories. Callers can exclude nested grants.
pub fn at_risk_entries<'a>(
    (worktree, root): (&Path, &Dir),
    main: Option<(&Path, &Dir)>,
    paths: impl IntoIterator<Item = &'a str>,
    mut complete: bool,
    allowed: &dyn Fn(&Dir) -> io::Result<bool>,
) -> io::Result<AtRisk> {
    let mut found = Vec::new();
    let mut budget = Budget {
        worktree: (worktree, root),
        primary: main,
        entries: 1000,
        bytes: 32 * 1024 * 1024,
        end: Instant::now() + Duration::from_secs(8),
    };
    for (idx, path) in paths.into_iter().filter(|p| !p.is_empty()).enumerate() {
        if idx >= 5000 || budget.entries == 0 || Instant::now() >= budget.end {
            complete = false;
            break;
        }
        let is_dir = path.ends_with('/');
        let cleaned = path.trim_end_matches('/');
        let parts = cleaned.split('/').collect::<Vec<_>>();
        let (name, parents) = parts.split_last().unwrap();
        if parents.iter().any(|p| disposable(p, true)) || disposable(name, is_dir) {
            continue;
        }
        if cleaned.contains('\u{fffd}') || components(Path::new(cleaned)).is_err() {
            complete = false;
            continue;
        }
        let mut check = || -> io::Result<bool> {
            let mut dir = root.try_clone()?;
            let mut counterpart = main.map(|(_, dir)| dir.try_clone()).transpose()?;
            for p in parents {
                dir = real_dir(&dir, p)?;
                if child_root(&dir)? || !allowed(&dir)? {
                    return Ok(false);
                }
                counterpart = match counterpart.map(|d| real_dir(&d, p)).transpose() {
                    Ok(other) => other,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        None
                    }
                    Err(e) => return Err(e),
                };
                if let Some(other) = &counterpart
                    && (child_root(other)? || !allowed(other)?)
                {
                    return Err(invalid("Main checkout directory is outside the scan"));
                }
            }
            at_risk(
                &dir,
                counterpart.as_ref(),
                Path::new(cleaned),
                &mut budget,
                allowed,
            )
        };
        match check() {
            Ok(true) => found.push(path.to_owned()),
            Ok(false) => (),
            Err(_) => complete = false,
        }
    }
    found.sort_by_cached_key(|p| {
        (
            !p.trim_end_matches('/')
                .rsplit('/')
                .next()
                .is_some_and(|s| s.starts_with(".env")),
            p.matches('/').count(),
            p.clone(),
        )
    });
    let count = found.len();
    found.truncate(200);
    Ok(AtRisk {
        count,
        sample_paths: found.iter().take(3).cloned().collect(),
        paths: found,
        complete,
    })
}
