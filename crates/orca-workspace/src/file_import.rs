//! Explicit local file-explorer imports. Each item is copied and verified before exclusive publication.
pub mod manifest;
pub mod publish;
mod stage;
pub use stage::publish_new_directory;
mod tree;
use crate::{Project, Store, canonical_path, invalid};
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::{Dir, Metadata};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    io,
    path::{Component, Path, PathBuf},
};

const PREFIX: &str = ".orca-create-stage-";
const PAYLOAD: &str = ".orca-create-stage-payload";
type Id = (u64, u64);
fn id(m: &Metadata) -> Id {
    (m.dev(), m.ino())
}
fn redirected(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as Windows;
        m.is_symlink() || Windows::file_attributes(m) & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        m.is_symlink()
    }
}
fn local(path: &Path) -> bool {
    #[cfg(windows)]
    {
        matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        path.is_absolute()
    }
}
fn name_ok(name: &OsStr) -> bool {
    let Some(s) = name.to_str() else { return false };
    let lower = s.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end_matches(' ');
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.chars().any(char::is_control)
        && !s.contains(['\\', '/', ':', '<', '>', '"', '|', '?', '*'])
        && !s.ends_with(['.', ' '])
        && lower != ".git"
        && !lower.starts_with(PREFIX)
        && !matches!(
            stem,
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" | "clock$"
        )
        && !["com", "lpt"].iter().any(|p| {
            stem.strip_prefix(p).is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
        && !s
            .as_bytes()
            .windows(2)
            .any(|p| p[0] == b'~' && p[1].is_ascii_digit())
}
fn child_dir(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    let dir = parent.open_dir_nofollow(name)?;
    if redirected(&dir.dir_metadata()?) {
        return Err(invalid("Redirected directory"));
    }
    Ok(dir)
}
fn root_dir(path: &Path) -> io::Result<Dir> {
    if !local(path) || path.components().any(|c| c == Component::ParentDir) {
        return Err(invalid("Select a local absolute directory"));
    }
    crate::index::scoped::root(path)
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum Item {
    #[serde(rename_all = "camelCase")]
    Imported {
        source_path: PathBuf,
        dest_path: PathBuf,
        kind: &'static str,
        renamed: bool,
    },
    #[serde(rename_all = "camelCase")]
    Skipped {
        source_path: PathBuf,
        reason: &'static str,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        source_path: PathBuf,
        reason: String,
    },
}
impl Item {
    pub fn label(&self) -> String {
        match self {
            Self::Imported {
                source_path,
                dest_path,
                ..
            } => format!("{} -> {}", source_path.display(), dest_path.display()),
            Self::Skipped {
                source_path,
                reason,
            } => format!("{}: skipped ({reason})", source_path.display()),
            Self::Failed {
                source_path,
                reason,
            } => format!("{}: failed ({reason})", source_path.display()),
        }
    }
}
enum Problem {
    Skip(&'static str),
    Failed(io::Error),
}
type CopyResult<T> = Result<T, Problem>;
impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::PermissionDenied {
            Self::Skip("permission-denied")
        } else {
            Self::Failed(e)
        }
    }
}
fn changed() -> Problem {
    Problem::Failed(io::Error::other(
        "Source or destination changed during import",
    ))
}

struct Bounds {
    upload: bool,
    paths: Vec<PathBuf>,
    ids: BTreeSet<Id>,
}
impl Bounds {
    fn new(store: &Store, work: &Path, primary: &Project) -> io::Result<Self> {
        let mut paths = vec![canonical_path(store.profile_dir())?];
        paths.extend(
            store
                .list()?
                .into_iter()
                .filter(|p| p.path != primary.path)
                .map(|p| p.path),
        );
        let (active, archived) = store.partition_workspaces(primary)?;
        if !active.iter().any(|r| r.path == work) {
            return Err(invalid("Select an active registered worktree"));
        }
        paths.extend(
            active
                .into_iter()
                .chain(archived)
                .map(|r| r.path)
                .filter(|p| p != work),
        );
        // A linked checkout can itself live below the profile or its primary. Its exact pinned root
        // is the entry point; sibling registrations and nested roots remain independent.
        let ids = paths
            .iter()
            .filter(|p| local(p))
            .filter_map(|p| root_dir(p).ok()?.dir_metadata().ok().map(|m| id(&m)))
            .collect();
        Ok(Self {
            paths,
            ids,
            upload: false,
        })
    }
    fn path(&self, p: &Path, work: &Path) -> bool {
        !self
            .paths
            .iter()
            .any(|b| p.starts_with(b) && !(work.starts_with(b) && p.starts_with(work)))
    }
    fn source_parent(&self, parent: &Path, work: &Path) -> io::Result<Dir> {
        let start = if parent.starts_with(work) {
            work
        } else {
            parent
                .ancestors()
                .last()
                .ok_or_else(|| invalid("Invalid source volume"))?
        };
        let mut dir = root_dir(start)?;
        for part in parent.strip_prefix(start).map_err(io::Error::other)? {
            dir = child_dir(&dir, part)?;
            if self.ids.contains(&id(&dir.dir_metadata()?)) || admin(&dir)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Protected source ancestor",
                ));
            }
        }
        Ok(dir)
    }

    fn dir(&self, dir: &Dir) -> CopyResult<()> {
        if self.ids.contains(&id(&dir.dir_metadata()?)) {
            return Err(Problem::Skip("permission-denied"));
        }
        for marker in [".git", PAYLOAD] {
            match dir.symlink_metadata(marker) {
                Ok(_) => return Err(Problem::Skip("permission-denied")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        if admin(dir)? {
            return Err(Problem::Skip("permission-denied"));
        }
        Ok(())
    }
}
fn present(dir: &Dir, name: &str) -> io::Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
fn admin(dir: &Dir) -> io::Result<bool> {
    Ok(present(dir, PAYLOAD)?
        || (present(dir, "HEAD")? && present(dir, "objects")? && present(dir, "refs")?))
}
fn destination(root: &Dir, relative: &Path, bounds: &Bounds) -> io::Result<Dir> {
    let mut d = root.try_clone()?;
    if admin(&d)? {
        return Err(invalid("Protected destination root"));
    }
    for c in relative.components() {
        match c {
            Component::CurDir => continue,
            Component::Normal(n) if name_ok(n) => {
                d = child_dir(&d, n)?;
                bounds
                    .dir(&d)
                    .map_err(|_| invalid("Destination crosses a protected directory"))?;
            }
            _ => {
                return Err(invalid(
                    "Select an existing directory relative to the worktree",
                ));
            }
        }
    }
    Ok(d)
}
fn candidate(original: &str, n: usize) -> String {
    if n == 0 {
        return original.into();
    }
    let (stem, ext) = original
        .rfind('.')
        .filter(|i| *i > 0)
        .map_or((original, ""), |i| original.split_at(i));
    if n == 1 {
        format!("{stem} copy{ext}")
    } else {
        format!("{stem} copy {n}{ext}")
    }
}
fn catalog_file(store: &Store) -> io::Result<cap_std::fs::File> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    let profile = root_dir(&canonical_path(store.profile_dir())?)?;
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    profile.open_with("projects.json", &opts)
}

struct Import<'a> {
    store: &'a Store,
    project: Project,
    catalog: cap_std::fs::File,
    work: PathBuf,
    root: Dir,
    dest: Dir,
    relative: &'a Path,
    bounds: Bounds,
    private_stage: Option<&'a Dir>,
}
impl Store {
    /// Import selected paths into an active checkout. Windows callers supply an owner-protected
    /// staging directory on the destination volume; Unix can create a mode-0700 sibling.
    pub fn import_files(
        &self,
        work: &Path,
        dest: &Path,
        sources: &[PathBuf],
        private_stage: Option<&Dir>,
    ) -> io::Result<Vec<Item>> {
        self.import_selected(work, dest, sources, private_stage, |_| {})
    }
    fn import_selected(
        &self,
        work: &Path,
        dest: &Path,
        sources: &[PathBuf],
        private_stage: Option<&Dir>,
        mut after_copy: impl FnMut(&Path),
    ) -> io::Result<Vec<Item>> {
        if sources.is_empty()
            || sources.len() > 256
            || sources
                .iter()
                .map(|p| p.as_os_str().as_encoded_bytes().len())
                .sum::<usize>()
                > 256 * 1024
        {
            return Err(invalid(
                "Choose up to 256 sources and 256 KiB of path names",
            ));
        }
        #[cfg(windows)]
        if private_stage.is_none() {
            return Err(invalid(
                "Windows import requires an owner-protected staging directory",
            ));
        }
        // Pin the committed catalog file without modifying it. Catalog writers replace this inode
        // atomically, including remove/re-register transactions on the same project path.
        let guard = self.catalog_lock()?;
        guard.lock_shared()?;
        let catalog = catalog_file(self)?;
        let work = std::path::absolute(work)?;
        if !local(&work) {
            return Err(invalid("Select a local registered checkout"));
        }
        let root = root_dir(&work)?;
        let work = canonical_path(&work)?;
        if id(&root.dir_metadata()?) != id(&root_dir(&work)?.dir_metadata()?) {
            return Err(invalid("Selected worktree changed"));
        }
        let project = self
            .list()?
            .into_iter()
            .find(|p| {
                local(&p.path)
                    && (p.path == work
                        || self
                            .workspaces(p, false)
                            .is_ok_and(|xs| xs.iter().any(|w| w.path == work)))
            })
            .ok_or_else(|| invalid("Select an active registered checkout"))?;
        let bounds = Bounds::new(self, &work, &project)?;
        let profile = canonical_path(self.profile_dir())?;
        if work.starts_with(&profile)
            && !(work != project.path && work.starts_with(profile.join("worktrees")))
        {
            return Err(invalid("The host profile is outside the import scope"));
        }
        let folder = destination(&root, dest, &bounds)?;
        drop(guard);
        let op = Import {
            store: self,
            project,
            catalog,
            work,
            root,
            dest: folder,
            relative: dest,
            bounds,
            private_stage,
        };
        Ok(sources
            .iter()
            .map(|source| match op.one(source, || after_copy(source)) {
                Ok(i) => i,
                Err(Problem::Skip(reason)) => Item::Skipped {
                    source_path: source.clone(),
                    reason,
                },
                Err(Problem::Failed(e)) => Item::Failed {
                    source_path: source.clone(),
                    reason: e.to_string(),
                },
            })
            .collect())
    }
}
impl Import<'_> {
    fn one(&self, source: &Path, after_copy: impl FnOnce()) -> CopyResult<Item> {
        let abs = std::path::absolute(source)?;
        if !local(&abs) || abs.components().any(|c| c == Component::ParentDir) {
            return Err(Problem::Skip("unsupported"));
        }
        let leaf = abs
            .file_name()
            .filter(|n| name_ok(n))
            .ok_or(Problem::Skip("unsupported"))?;
        let original = leaf.to_str().ok_or(Problem::Skip("unsupported"))?;
        let raw_parent = abs.parent().ok_or(Problem::Skip("unsupported"))?;
        let open_parent = |bounds: &Bounds| -> io::Result<(PathBuf, Dir)> {
            // Check the operator's spelling before canonicalization can erase an ancestor link.
            let selected = root_dir(raw_parent)?;
            let p = canonical_path(raw_parent)?;
            if p.components()
                .any(|c| matches!(c,Component::Normal(n) if !name_ok(n)))
                || !bounds.path(&p.join(leaf), &self.work)
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Protected source",
                ));
            }
            let dir = bounds.source_parent(&p, &self.work)?;
            if id(&selected.dir_metadata()?) != id(&dir.dir_metadata()?) {
                return Err(io::Error::other("Selected source parent changed"));
            }
            Ok((p, dir))
        };
        let (src_base, src) = match open_parent(&self.bounds) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Problem::Skip("missing")),
            other => other?,
        };
        let sm = match src.symlink_metadata(leaf) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Problem::Skip("missing")),
            other => other?,
        };
        if redirected(&sm) {
            return Err(Problem::Skip("symlink"));
        }
        if !sm.is_file() && !sm.is_dir() {
            return Err(Problem::Skip("unsupported"));
        }
        let source_pin = if sm.is_dir() {
            cap_std::fs::File::from_std(child_dir(&src, leaf)?.into_std_file())
        } else {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            let mut options = cap_std::fs::OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_fs_ext::OpenOptionsSyncExt;
                options.nonblock(true);
            }
            src.open_with(leaf, &options)?
        };
        let source_meta = source_pin.metadata()?;
        if redirected(&source_meta)
            || source_meta.is_dir() != sm.is_dir()
            || (!sm.is_dir() && (!source_meta.is_file() || source_meta.nlink() != 1))
        {
            return Err(Problem::Skip("unsupported"));
        }
        let dest_path = if self.relative == Path::new(".") {
            self.work.clone()
        } else {
            self.work.join(self.relative)
        };
        if sm.is_dir() && dest_path.starts_with(src_base.join(leaf)) {
            return Err(invalid("Destination is within the source directory").into());
        }
        let initial_src_id = id(&src.dir_metadata()?);
        let dest_id = id(&self.dest.dir_metadata()?);
        let mut stage = stage::Stage::new(self.private_stage.unwrap_or(&self.dest))?;
        let copied = tree::scan(&src, leaf, &self.bounds, Some(&mut stage))?;
        if copied.get(Path::new("")).is_none_or(|mark| {
            mark.id != id(&source_meta) || mark.directory != source_meta.is_dir()
        }) {
            return Err(changed());
        }
        if copied
            .values()
            .any(|stamp| stamp.directory && stamp.id == dest_id)
        {
            return Err(invalid("Destination is within the source directory").into());
        }
        after_copy();
        let lease = self.store.catalog_lock()?;
        lease.lock_shared()?;
        if id(&catalog_file(self.store)?.metadata()?) != id(&self.catalog.metadata()?) {
            return Err(changed());
        }
        let current_bounds = Bounds::new(self.store, &self.work, &self.project)?;
        let current_root = root_dir(&self.work)?;
        let current_dest = destination(&current_root, self.relative, &current_bounds)?;
        let (base, now) = open_parent(&current_bounds)?;
        if id(&current_root.dir_metadata()?) != id(&self.root.dir_metadata()?)
            || id(&current_dest.dir_metadata()?) != dest_id
            || base != src_base
            || id(&now.dir_metadata()?) != initial_src_id
            || !current_bounds.path(&base.join(leaf), &self.work)
            || tree::scan(&now, leaf, &current_bounds, None)? != copied
        {
            return Err(changed());
        }
        let pinned = stage.publish_source()?;
        let staged_id = id(&cap_std::fs::File::from_std(pinned.try_clone()?).metadata()?);
        for n in 0..10000 {
            let name = candidate(original, n);
            match stage.commit(&pinned, &current_dest, &name) {
                Ok(()) => {
                    let result_matches = (|| -> io::Result<bool> {
                        let root = root_dir(&self.work)?;
                        let dest = destination(&root, self.relative, &current_bounds)?;
                        if id(&dest.dir_metadata()?) != dest_id {
                            return Ok(false);
                        }
                        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
                        let mut opts = cap_std::fs::OpenOptions::new();
                        opts.read(true).follow(FollowSymlinks::No);
                        #[cfg(unix)]
                        {
                            use cap_fs_ext::OpenOptionsSyncExt;
                            opts.nonblock(true);
                        }
                        #[cfg(windows)]
                        {
                            use cap_std::fs::OpenOptionsExt;
                            use windows_sys::Win32::Storage::FileSystem::{
                                FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
                                FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
                            };
                            // The rename handle remains open with DELETE access. Read attributes
                            // on both files and directories while sharing that existing handle.
                            opts.access_mode(FILE_READ_ATTRIBUTES)
                                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
                        }
                        let meta = dest.open_with(&name, &opts)?.metadata()?;
                        Ok(!redirected(&meta)
                            && meta.is_dir() == sm.is_dir()
                            && id(&meta) == staged_id)
                    })();
                    if !result_matches.unwrap_or(false) {
                        return Err(io::Error::other(format!(
                            "Copy was published but the destination changed; inspect {}",
                            dest_path.join(&name).display()
                        ))
                        .into());
                    }
                    return Ok(Item::Imported {
                        source_path: source.to_owned(),
                        dest_path: dest_path.join(name),
                        kind: if sm.is_dir() { "directory" } else { "file" },
                        renamed: n != 0,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(invalid("No available sibling name").into())
    }
}

#[cfg(all(test, unix))]
mod tests;
