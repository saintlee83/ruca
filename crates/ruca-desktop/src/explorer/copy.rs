//! A clipboard entry holds a workspace capability and source revisions, never
//! document buffers. Paste reads only that selection, even after a workspace switch.
use super::Explorer;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    fs::{Dir, File, Metadata, OpenOptions},
    time::SystemTime,
};
use ruca_sessions::Uuid;
use ruca_workspace::{file_import::publish::move_new, reach};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity(u64, u64, Option<SystemTime>);

impl Identity {
    // All metadata used for identity comes from opened handles, including on Windows.
    pub(super) fn of(meta: &Metadata) -> Self {
        Self(meta.dev(), meta.ino(), meta.created().ok())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    id: Identity,
    dir: bool,
    size: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    change: (i64, i64),
}

impl Revision {
    fn of(meta: &Metadata) -> Self {
        Self {
            id: Identity::of(meta),
            dir: meta.is_dir(),
            size: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            change: {
                use cap_std::fs::MetadataExt;
                (meta.ctime(), meta.ctime_nsec())
            },
        }
    }
}

fn changed() -> io::Error {
    io::Error::other("The copied files changed. Copy them again before pasting.")
}

fn valid_name(name: &OsStr) -> io::Result<()> {
    #[cfg(windows)]
    if name.to_string_lossy().contains(':') || name.to_string_lossy().ends_with([' ', '.']) {
        return Err(io::Error::other("Choose a regular filename."));
    }
    if ruca_workspace::spelling::is_git(name)
        || name.to_str().is_none()
        || !matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == name)
    {
        return Err(io::Error::other(
            "Choose a regular name inside the workspace.",
        ));
    }
    Ok(())
}

pub(super) fn folder(root: &Dir, path: &Path) -> io::Result<Dir> {
    let mut dir = root.try_clone()?;
    for part in path.components() {
        let Component::Normal(name) = part else {
            return Err(io::Error::other("Choose a folder inside the workspace."));
        };
        valid_name(name)?;
        dir = dir.open_dir_nofollow(name)?;
    }
    Ok(dir)
}

/// The entry at `path`, be it a link.
pub(crate) fn entry(root: &Dir, path: &Path) -> io::Result<Identity> {
    Ok(Identity::of(&root.symlink_metadata(path)?))
}

/// Whether both paths find one and the same entry, be it a link.
pub(super) fn same_entry(root: &Dir, one: &Path, other: &Path) -> io::Result<bool> {
    Ok(entry(root, one)? == entry(root, other)?)
}

fn split<'a>(root: &Dir, path: &'a Path) -> io::Result<(Dir, &'a OsStr)> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Select a file or folder."))?;
    valid_name(name)?;
    Ok((folder(root, path.parent().unwrap_or(Path::new("")))?, name))
}

enum Entry {
    File(File),
    Folder(Dir),
}

impl Entry {
    fn open(parent: &Dir, name: &OsStr) -> io::Result<Self> {
        valid_name(name)?;
        let meta = parent.symlink_metadata(name)?;
        if meta.is_dir() {
            Ok(Self::Folder(parent.open_dir_nofollow(name)?))
        } else if meta.is_file() {
            Ok(Self::File(crate::document::regular_file(
                parent,
                Path::new(name),
                false,
            )?))
        } else {
            Err(io::Error::other(
                "Links and special files cannot be copied.",
            ))
        }
    }

    fn metadata(&self) -> io::Result<Metadata> {
        match self {
            Self::File(file) => file.metadata(),
            Self::Folder(dir) => dir.dir_metadata(),
        }
    }

    fn revision(&self) -> io::Result<Revision> {
        Ok(Revision::of(&self.metadata()?))
    }
}

struct Node {
    name: OsString,
    revision: Revision,
    children: Vec<Self>,
}

impl Node {
    fn scan(parent: &Dir, name: &OsStr, depth: usize, count: &mut usize) -> io::Result<Self> {
        *count += 1;
        if depth > 128 || *count > 100_000 {
            return Err(io::Error::other(
                "The selection is too large or too deeply nested.",
            ));
        }
        let entry = Entry::open(parent, name)?;
        let revision = entry.revision()?;
        let mut children = Vec::new();
        if let Entry::Folder(dir) = &entry {
            for item in dir.entries()? {
                children.push(Self::scan(dir, &item?.file_name(), depth + 1, count)?);
            }
            if entry.revision()? != revision {
                return Err(changed());
            }
        }
        Ok(Self {
            name: name.to_owned(),
            revision,
            children,
        })
    }

    fn contains(&self, id: Identity) -> bool {
        self.revision.dir
            && (self.revision.id == id || self.children.iter().any(|child| child.contains(id)))
    }

    fn verify(&self, parent: &Dir) -> io::Result<()> {
        if let Entry::Folder(dir) = self.checked(parent)? {
            for child in &self.children {
                child.verify(&dir)?;
            }
        }
        Ok(())
    }

    fn checked(&self, parent: &Dir) -> io::Result<Entry> {
        let current = Entry::open(parent, &self.name)?;
        if current.revision()? != self.revision {
            return Err(changed());
        }
        Ok(current)
    }
}

/// A drag pins only the rows the user actually picked. Never scan a
/// folder or read attachment contents to prepare a drag.
pub(crate) struct DragRows {
    root: Identity,
    items: Vec<(PathBuf, Revision)>,
}

impl DragRows {
    pub fn capture(explorer: &Explorer, workspace: &Path, paths: &[PathBuf]) -> io::Result<Self> {
        if explorer.path != workspace {
            return Err(io::Error::other("The source workspace changed."));
        }
        // Match Orca's workspace file transfer limits before touching disk.
        let bytes = paths
            .iter()
            .map(|p| workspace.as_os_str().len() + 1 + p.as_os_str().len())
            .sum::<usize>();
        if paths.is_empty() || paths.len() > 256 || bytes > 256 * 1024 {
            return Err(io::Error::other(
                "Choose up to 256 items with at most 256 KiB of paths.",
            ));
        }
        reach::answers(workspace)?;
        let root = &explorer.root;
        same_root(root, workspace)?;
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for path in paths.iter().filter(|p| seen.insert(*p)) {
            let (dir, name) = split(root, path)?;
            items.push((path.clone(), Entry::open(&dir, name)?.revision()?));
        }
        Ok(Self {
            root: Identity::of(&root.dir_metadata()?),
            items,
        })
    }

    pub fn includes(&self, folder: &Path) -> bool {
        self.items.iter().any(|(path, _)| folder.starts_with(path))
    }

    /// The regular files among the dragged rows.
    #[cfg(target_os = "macos")]
    pub fn files(&self) -> Vec<PathBuf> {
        let files = self.items.iter().filter(|(_, revision)| !revision.dir);
        files.map(|(path, _)| path.clone()).collect()
    }

    /// Verify every source against the open workspace before delivering
    /// anything. Editor and composer targets each need the explicitly
    /// selected files. Moving or typing a directory includes its children.
    pub fn resolve(
        &self,
        explorer: &Explorer,
        workspace: &Path,
        keep_descendants: bool,
        into: Option<&Path>,
    ) -> io::Result<Vec<(PathBuf, bool)>> {
        reach::answers(workspace)?;
        if workspace != explorer.path || Identity::of(&explorer.root.dir_metadata()?) != self.root {
            return Err(io::Error::other("The source workspace changed."));
        }
        same_root(&explorer.root, workspace)?;
        if let Some(target) = into {
            if self.includes(target) {
                return Err(io::Error::other("A folder cannot be moved into itself."));
            }
            folder(&explorer.root, target)?;
        }
        let mut result = Vec::new();
        for (path, revision) in &self.items {
            let (dir, name) = split(&explorer.root, path)?;
            if Entry::open(&dir, name)?.revision()? != *revision {
                return Err(io::Error::other(
                    "The dragged items changed. Select them again.",
                ));
            }
            if keep_descendants || !path.parent().is_some_and(|parent| self.includes(parent)) {
                result.push((path.clone(), revision.dir));
            }
        }
        Ok(result)
    }
}

pub(crate) struct Selection {
    root: Dir,
    workspace: PathBuf,
    paths: Vec<(PathBuf, Revision)>,
    tree: OnceLock<io::Result<Vec<Node>>>,
}

impl Selection {
    pub fn new(explorer: &Explorer, paths: &[PathBuf]) -> io::Result<Self> {
        same_root(&explorer.root, &explorer.path)?;
        let selected: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let mut seen = HashSet::new();
        let mut roots = Vec::new();
        for path in paths {
            if !seen.insert(path) || path.ancestors().skip(1).any(|p| selected.contains(p)) {
                continue;
            }
            let (dir, name) = split(&explorer.root, path)?;
            roots.push((path.clone(), Entry::open(&dir, name)?.revision()?));
        }
        if roots.is_empty() {
            return Err(io::Error::other("Select a file or folder to copy."));
        }
        Ok(Self {
            root: explorer.root.try_clone()?,
            workspace: explorer.path.clone(),
            paths: roots,
            tree: OnceLock::new(),
        })
    }

    pub fn needs_scan(&self) -> bool {
        self.paths.iter().any(|(_, revision)| revision.dir)
    }

    pub fn files(&self) -> Vec<PathBuf> {
        self.paths
            .iter()
            .map(|(path, _)| self.workspace.join(path))
            .collect()
    }

    fn snapshot(&self) -> io::Result<&[Node]> {
        self.tree
            .get_or_init(|| {
                let mut count = 0;
                self.paths
                    .iter()
                    .map(|(path, revision)| {
                        let (dir, name) = split(&self.root, path)?;
                        let node = Node::scan(&dir, name, 0, &mut count)?;
                        if node.revision != *revision {
                            return Err(changed());
                        }
                        Ok(node)
                    })
                    .collect()
            })
            .as_deref()
            .map_err(|e| io::Error::new(e.kind(), e.to_string()))
    }

    pub fn prepare(&self) -> io::Result<()> {
        self.snapshot().map(drop)
    }
}

/// Pin the destination selected by the user. A later workspace change never
/// retargets an operation already in flight.
pub(crate) struct Destination {
    workspace: PathBuf,
    root: Dir,
    path: PathBuf,
    dir: Dir,
    reserved: HashSet<OsString>,
}

pub(super) fn same_root(root: &Dir, workspace: &Path) -> io::Result<()> {
    let current = Dir::open_ambient_dir(workspace, cap_std::ambient_authority())?;
    if Identity::of(&current.dir_metadata()?) != Identity::of(&root.dir_metadata()?) {
        return Err(io::Error::other("The workspace folder was replaced."));
    }
    Ok(())
}

// A missing file can still have an open draft under a case variant of
// the proposed name on the usual macOS and Windows filesystems.
pub(super) fn reserved_name(name: &OsStr) -> OsString {
    #[cfg(any(target_os = "macos", windows))]
    {
        use unicode_normalization::UnicodeNormalization;
        name.to_string_lossy()
            .nfc()
            .flat_map(char::to_lowercase)
            .collect::<String>()
            .into()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        name.to_owned()
    }
}

impl Destination {
    pub fn new(explorer: &Explorer, path: &Path) -> io::Result<Self> {
        reach::answers(&explorer.path)?;
        // Even a missing file can have an unsaved editor at that name.
        let reserved = explorer
            .documents
            .iter()
            .filter_map(|doc| {
                let relative = doc.path.strip_prefix(path).ok()?;
                relative
                    .components()
                    .next()
                    .map(|part| reserved_name(part.as_os_str()))
            })
            .collect();
        Ok(Self {
            workspace: explorer.path.clone(),
            root: explorer.root.try_clone()?,
            path: path.to_owned(),
            dir: folder(&explorer.root, path)?,
            reserved,
        })
    }

    fn check(&self) -> io::Result<Identity> {
        same_root(&self.root, &self.workspace)?;
        let id = Identity::of(&self.dir.dir_metadata()?);
        if Identity::of(&folder(&self.root, &self.path)?.dir_metadata()?) != id {
            return Err(io::Error::other("The destination folder changed."));
        }
        Ok(id)
    }

    /// Lets `create` make an entry under the first of the names for a copy that is free.
    fn free<T>(
        &self,
        name: &str,
        create: impl Fn(&OsStr) -> io::Result<T>,
    ) -> io::Result<(OsString, T)> {
        for number in 0..10_000 {
            let to = OsString::from(candidate(name, number));
            if self.reserved.contains(&reserved_name(&to)) || self.dir.symlink_metadata(&to).is_ok()
            {
                continue;
            }
            match create(&to) {
                Ok(entry) => return Ok((to, entry)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("Too many copies with the same name."))
    }

    /// Writes a new file and tells its name, which is another one if `name` is taken. Only a
    /// whole file gets that name, so a crash leaves none cut short under it.
    pub fn save(&self, name: &str, bytes: &[u8]) -> io::Result<String> {
        valid_name(OsStr::new(name))?;
        self.check()?;
        let stage = format!(".ruca-save-{}", Uuid::new_v4());
        let mut options = OpenOptions::new();
        only_new(&mut options);
        #[cfg(windows)]
        {
            use cap_std::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
            };
            // Without `DELETE` it could not be renamed.
            options.access_mode(FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE);
        }
        let mut file = self.dir.open_with(&stage, &options)?.into_std();
        let mut write = || {
            file.write_all(bytes)?;
            file.sync_all()?;
            self.check()?;
            self.free(name, |to| {
                move_new(&file, &self.dir, &stage, &self.dir, &to.to_string_lossy())
            })
        };
        let saved = write();
        if saved.is_err()
            && let Ok(meta) = Metadata::from_file(&file)
        {
            let written = Written {
                path: PathBuf::from(&stage),
                revision: Revision::of(&meta),
            };
            drop(file);
            // Why it was not saved is what counts.
            let _ = written.remove(&self.dir);
        }
        Ok(saved?.0.to_string_lossy().into_owned())
    }
}

/// Match Orca's "name copy.ext", "name copy 2.ext" and so on. Retain a
/// leading dot and never truncate a UTF-8 character in a bounded name.
pub(super) fn candidate(name: &str, number: usize) -> String {
    if number == 0 {
        return name.to_owned();
    }
    let suffix = if number == 1 {
        " copy".to_owned()
    } else {
        format!(" copy {number}")
    };
    let split = name.rfind('.').filter(|i| *i > 0).unwrap_or(name.len());
    let (stem, ext) = name.split_at(split);
    let limit = 255 - suffix.len();
    let prefix = &stem[..stem.floor_char_boundary(limit.saturating_sub(ext.len()))];
    if prefix.is_empty() {
        format!("{}{suffix}", &name[..name.floor_char_boundary(limit)])
    } else {
        format!("{prefix}{suffix}{ext}")
    }
}

/// Never opens what is there already, be it a link that leads nowhere.
fn only_new(options: &mut OpenOptions) {
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
}

fn exclusive(parent: &Dir, name: &OsStr, source: &Entry) -> io::Result<Entry> {
    match source {
        Entry::Folder(_) => {
            parent.create_dir(name)?;
            Ok(Entry::Folder(parent.open_dir_nofollow(name)?))
        }
        Entry::File(_) => {
            let mut options = OpenOptions::new();
            only_new(&mut options);
            #[cfg(unix)]
            {
                use cap_std::fs::{OpenOptionsExt, PermissionsExt};
                options.mode(source.metadata()?.permissions().mode() & 0o777);
            }
            Ok(Entry::File(parent.open_with(name, &options)?))
        }
    }
}

struct Written {
    path: PathBuf,
    revision: Revision,
}

impl Written {
    fn remove(&self, destination: &Dir) -> io::Result<()> {
        let (parent, name) = split(destination, &self.path)?;
        let current = Entry::open(&parent, name)?.revision()?;
        if current.id != self.revision.id || (!current.dir && self.revision != current) {
            return Err(io::Error::other(
                "A destination entry changed during paste.",
            ));
        }
        // Remove only empty folders we created. A concurrent writer may have
        // populated a folder while a later file was being copied.
        if current.dir {
            parent.remove_dir(name)
        } else {
            parent.remove_file(name)
        }
    }
}

fn write_entry(
    node: &Node,
    source: Entry,
    destination: Entry,
    path: PathBuf,
    created: &mut Vec<Written>,
) -> io::Result<()> {
    let at = created.len();
    created.push(Written {
        path: path.clone(),
        revision: destination.revision()?,
    });
    match (&source, destination) {
        (Entry::File(input), Entry::File(mut output)) => {
            let written = io::copy(
                &mut input.take(node.revision.size.saturating_add(1)),
                &mut output,
            );
            created[at].revision = Revision::of(&output.metadata()?);
            if written? != node.revision.size {
                return Err(changed());
            }
        }
        (Entry::Folder(from), Entry::Folder(to)) => {
            for child in &node.children {
                let original = child.checked(from)?;
                let target = exclusive(&to, &child.name, &original)?;
                write_entry(child, original, target, path.join(&child.name), created)?;
            }
        }
        _ => return Err(changed()),
    }
    if source.revision()? != node.revision {
        return Err(changed());
    }
    Ok(())
}

impl Selection {
    pub fn paste(&self, target: Destination) -> io::Result<Vec<PathBuf>> {
        let nodes = self.snapshot()?;
        let id = target.check()?;
        same_root(&self.root, &self.workspace)?;
        if nodes.iter().any(|node| node.contains(id)) {
            return Err(io::Error::other("A folder cannot be copied into itself."));
        }
        let mut written = Vec::new();
        let result = self.write(nodes, &target, &mut written);
        if let Err(error) = &result {
            let mut incomplete = false;
            for item in written.iter().rev() {
                incomplete |= item.remove(&target.dir).is_err();
            }
            if incomplete {
                return Err(io::Error::other(format!(
                    "{error} Some items could not be removed safely."
                )));
            }
        }
        result
    }

    fn write(
        &self,
        nodes: &[Node],
        target: &Destination,
        written: &mut Vec<Written>,
    ) -> io::Result<Vec<PathBuf>> {
        let mut pasted = Vec::new();
        for (node, (path, _)) in nodes.iter().zip(&self.paths) {
            let (parent, _) = split(&self.root, path)?;
            let original = node.checked(&parent)?;
            let name = node
                .name
                .to_str()
                .ok_or_else(|| io::Error::other("Unreadable name."))?;
            let (to, entry) = target.free(name, |to| exclusive(&target.dir, to, &original))?;
            write_entry(node, original, entry, PathBuf::from(&to), written)?;
            pasted.push(target.path.join(to));
        }
        target.check()?;
        same_root(&self.root, &self.workspace)?;
        for (node, (path, _)) in nodes.iter().zip(&self.paths) {
            node.verify(&split(&self.root, path)?.0)?;
        }
        Ok(pasted)
    }
}

#[cfg(test)]
mod tests;
