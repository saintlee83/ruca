pub(crate) mod copy;
pub(crate) mod sparse;

use crate::document::{Document, FileIdentity};
use crate::job::Job;
use cap_std::fs::{Dir, OpenOptions};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

const MAX_ENTRIES: usize = 512;
pub(crate) const MAX_DOCUMENTS: usize = 64;

pub struct Entry {
    pub name: OsString,
    pub is_dir: bool,
    pub can_open: bool,
}

/// The entries of one listed folder.
pub struct Folder {
    pub entries: Vec<Entry>,
    /// The folder holds more entries than are listed.
    pub truncated: bool,
}

/// One line of the file tree as it is shown.
pub struct Row<'a> {
    /// The path in the workspace.
    pub path: PathBuf,
    pub entry: &'a Entry,
    pub depth: usize,
    pub expanded: bool,
}

/// The path of the entry called `name` in `directory`. A name is one plain component.
fn child(directory: &Path, name: &str) -> io::Result<PathBuf> {
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(directory.join(name)),
        _ => Err(io::Error::other("Enter one name without a path separator.")),
    }
}

/// Where `path` is after the entry at `from` moved to `to`, if it was at or under it.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() {
        to.to_owned()
    } else {
        to.join(rest)
    })
}

pub struct Explorer {
    pub(crate) root: Dir,
    scope: sparse::Scope,
    /// The workspace's folder, where Git is asked what it ignores.
    path: PathBuf,
    /// Orca's file explorer options: Git-ignored entries left out, and symlinked folders
    /// opened when they lead to a folder inside the workspace.
    pub hide_ignored: bool,
    pub follow_symlinks: bool,
    /// Orca's Show Dotfiles off: names that start with a dot left out.
    pub hide_dotfiles: bool,
    /// Git's mark of each changed, untracked or ignored path, read with the tree: `M`, `A`,
    /// `D`, `U` for untracked, `C` for a conflict, `I` for ignored.
    marks: BTreeMap<PathBuf, char>,
    /// The tree was read since the marks were asked for, and the marks being read.
    marks_due: bool,
    marking: Option<Job<BTreeMap<PathBuf, char>>>,
    /// How many entries a folder lists, past the first page of a large one.
    limits: BTreeMap<PathBuf, usize>,
    /// The folders that could not be read, with why.
    pub failed: BTreeMap<PathBuf, String>,
    /// The folders that are open in the tree, by path in the workspace. The workspace root
    /// is the empty path and is always open.
    folders: BTreeMap<PathBuf, Folder>,
    pub documents: Vec<Document>,
    pub active: usize,
}

/// Opens the folder of a workspace for as long as it is shown. cap-std's own way to do that
/// lets nobody delete the folder on Windows meanwhile, Ruca included.
pub(crate) fn open_root(path: &Path) -> io::Result<Dir> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        // The standard library shares the deletion unless it is told otherwise.
        let folder = fs::File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        if !folder.metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Dir::from_std_file(folder))
    }
    #[cfg(not(windows))]
    {
        Dir::open_ambient_dir(path, cap_std::ambient_authority())
    }
}

/// Copies a file, or a folder with what is in it, to `to`; links and other entries are left.
fn copy_in(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_in(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else if meta.is_file() {
        fs::copy(from, to).map(drop)
    } else {
        Ok(())
    }
}

/// Orca's import of a file or folder dropped from the system: copied into `folder` of the
/// workspace under its own name, never over something already there. Links inside a
/// folder copied are left out. The copy shows only once it is whole.
// shortcut: another program that moves `folder` meanwhile makes this fail and leaves the
// part copied in it; copy through folder handles if that ever matters. Ruca itself waits.
pub fn import(workspace: &Path, source: &Path, folder: &Path) -> io::Result<PathBuf> {
    let plain = folder
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    let name = source.file_name().filter(|_| plain);
    let name = name.ok_or_else(|| io::Error::other("Drop onto a folder of the workspace."))?;
    let into = workspace.join(folder);
    // A folder copied into itself would copy its own copy, over and over.
    if let (Ok(from), Ok(into)) = (source.canonicalize(), into.canonicalize())
        && into.starts_with(&from)
    {
        return Err(io::Error::other("A folder cannot be copied into itself."));
    }
    let shown = name.to_string_lossy();
    let kind = source.symlink_metadata()?.file_type();
    if !kind.is_file() && !kind.is_dir() {
        return Err(io::Error::other(format!(
            "{shown} is a link or a special file, which cannot be copied in."
        )));
    }
    let taken = || io::Error::other(format!("{shown} is already there."));
    let target = into.join(name);
    if target.symlink_metadata().is_ok() {
        return Err(taken());
    }
    let stage = tempfile::Builder::new()
        .prefix(".ruca-import-")
        .tempdir_in(&into)?;
    let copy = stage.path().join(name);
    copy_in(source, &copy)
        .map_err(|e| io::Error::new(e.kind(), format!("{shown} was not copied in: {e}")))?;
    ruca_workspace::rename_new(&copy, &target).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => taken(),
        _ => e,
    })?;
    Ok(folder.join(name))
}

/// Git's marks of the workspace's changed, untracked and ignored paths. Best effort: outside
/// a repository, or without Git, there are none.
fn git_marks(workspace: &Path) -> BTreeMap<PathBuf, char> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args([
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "--untracked-files=normal",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stderr(std::process::Stdio::null())
        .output();
    let Some(out) = out.ok().filter(|out| out.status.success()) else {
        return BTreeMap::new();
    };
    marks_of(&String::from_utf8_lossy(&out.stdout))
}

/// Reads `git status --porcelain=v1 -z` into a mark per path.
fn marks_of(status: &str) -> BTreeMap<PathBuf, char> {
    let mut marks = BTreeMap::new();
    let mut fields = status.split('\0').filter(|f| !f.is_empty());
    while let Some(field) = fields.next() {
        let (Some(code), Some(path)) = (field.get(..2), field.get(3..)) else {
            continue;
        };
        // A rename or copy names its source after it.
        if code.starts_with(['R', 'C']) {
            fields.next();
        }
        let mark = match code {
            "??" => 'U',
            "!!" => 'I',
            "DD" | "AA" => 'C',
            _ if code.contains('U') => 'C',
            _ if code.contains('D') => 'D',
            _ if code.starts_with('A') => 'A',
            _ => 'M',
        };
        marks.insert(PathBuf::from(path.trim_end_matches('/')), mark);
    }
    marks
}

/// Which of `paths`, relative to the workspace, Git ignores. Best effort: outside a
/// repository, or without Git, none are.
fn git_ignored(workspace: &Path, paths: &[PathBuf]) -> std::collections::BTreeSet<PathBuf> {
    use std::io::Write;
    let child = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["check-ignore", "--stdin", "-z"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return Default::default();
    };
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_os_str().as_encoded_bytes());
        input.push(0);
    }
    // Written from a thread: Git answers while it reads, and both pipes have a limit.
    let stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(&input);
        }
    });
    let out = child.wait_with_output();
    let _ = writer.join();
    out.map(|out| {
        out.stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
            .collect()
    })
    .unwrap_or_default()
}

impl Explorer {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut explorer = Self {
            root: open_root(path)?,
            scope: Default::default(),
            path: path.to_owned(),
            hide_ignored: false,
            follow_symlinks: false,
            hide_dotfiles: false,
            marks: BTreeMap::new(),
            marks_due: true,
            marking: None,
            limits: BTreeMap::new(),
            failed: BTreeMap::new(),
            folders: BTreeMap::new(),
            documents: vec![],
            active: 0,
        };
        let root = explorer.read(Path::new(""))?;
        explorer.folders.insert(PathBuf::new(), root);
        Ok(explorer)
    }

    fn read(&self, directory: &Path) -> io::Result<Folder> {
        let items = if directory.as_os_str().is_empty() {
            self.root.entries()?
        } else if directory == self.display_root() {
            copy::folder(&self.root, directory)?.entries()?
        } else {
            self.root.read_dir(directory)?
        };
        self.read_folder(directory, items)
    }

    fn read_folder(&self, directory: &Path, items: cap_std::fs::ReadDir) -> io::Result<Folder> {
        let mut entries = Vec::new();
        // Git's own directory is not part of the work, and its files are not for editing.
        let hide_dotfiles = self.hide_dotfiles;
        let mut items = items.filter(|item| {
            !item.as_ref().is_ok_and(|i| {
                let name = i.file_name();
                name == ".git" || (hide_dotfiles && name.to_string_lossy().starts_with('.'))
            })
        });
        let limit = self.limits.get(directory).copied().unwrap_or(MAX_ENTRIES);
        for item in items.by_ref().take(limit) {
            let item = item?;
            let kind = item.file_type()?;
            // A link is followed only inside the workspace: the directory refuses the rest.
            let linked_dir = kind.is_symlink()
                && self.follow_symlinks
                && self
                    .root
                    .metadata(directory.join(item.file_name()))
                    .is_ok_and(|m| m.is_dir());
            entries.push(Entry {
                name: item.file_name(),
                is_dir: kind.is_dir() || linked_dir,
                can_open: kind.is_dir() || kind.is_file() || linked_dir,
            });
        }
        let truncated = items.next().transpose()?.is_some();
        if self.hide_ignored {
            let names: Vec<_> = entries.iter().map(|e| directory.join(&e.name)).collect();
            let ignored = git_ignored(&self.path, &names);
            entries.retain(|e| !ignored.contains(&directory.join(&e.name)));
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
        Ok(Folder { entries, truncated })
    }

    /// Reads Git's marks again after the tree was read, on a worker: in a large repository Git
    /// takes a second, and the tree is read after every change on disk. The last marks stay
    /// until the new ones come.
    pub fn read_marks(&mut self, ctx: &eframe::egui::Context) {
        if let Some(result) = self.marking.as_ref().and_then(Job::poll) {
            self.marking = None;
            self.marks = result.unwrap_or_default();
        }
        if self.marks_due && self.marking.is_none() {
            self.marks_due = false;
            let path = self.path.clone();
            self.marking = Some(Job::start(ctx, move || Ok(git_marks(&path))));
        }
    }

    /// Closes every folder but the workspace's own, as Orca's Collapse All does.
    pub fn collapse_all(&mut self) {
        self.folders
            .retain(|open, _| open.as_os_str().is_empty() || open == &self.scope.root);
    }

    /// Opens a folder in the tree, or closes it together with the folders open inside it.
    pub fn toggle(&mut self, directory: PathBuf) -> io::Result<()> {
        if directory.as_os_str().is_empty() || self.display_root().starts_with(&directory) {
            return Ok(());
        }
        if self.folders.contains_key(&directory) {
            self.folders.retain(|open, _| !open.starts_with(&directory));
        } else {
            // A folder that cannot be read says so under the tree, with Retry.
            let folder = self.read(&directory).inspect_err(|e| {
                self.failed.insert(directory.clone(), e.to_string());
            })?;
            self.failed.remove(&directory);
            self.folders.insert(directory, folder);
        }
        Ok(())
    }

    /// Lists the next page of a large folder.
    pub fn show_more(&mut self, directory: &Path) -> io::Result<()> {
        let limit = self
            .limits
            .entry(directory.to_owned())
            .or_insert(MAX_ENTRIES);
        *limit += MAX_ENTRIES;
        let folder = self.read(directory)?;
        self.folders.insert(directory.to_owned(), folder);
        Ok(())
    }

    /// The open folders that hold more entries than they list.
    pub fn truncated_folders(&self) -> Vec<PathBuf> {
        let cut = self
            .folders
            .iter()
            .filter(|(path, f)| f.truncated && path.starts_with(self.display_root()));
        cut.map(|(path, _)| path.clone()).collect()
    }

    /// Git's mark of a row: its own, an ignored or untracked folder's it is in, or for a
    /// folder the mark of a change inside it.
    pub fn mark(&self, path: &Path, is_dir: bool) -> Option<char> {
        if let Some(mark) = self.marks.get(path) {
            return Some(*mark);
        }
        let above = path
            .ancestors()
            .skip(1)
            .filter(|a| !a.as_os_str().is_empty());
        if let Some(mark) = above
            .filter_map(|a| self.marks.get(a))
            .find(|m| matches!(m, 'I' | 'U'))
        {
            return Some(*mark);
        }
        if !is_dir {
            return None;
        }
        self.marks
            .range(path.to_owned()..)
            .take_while(|(p, _)| p.starts_with(path))
            .map(|(_, m)| *m)
            .find(|m| *m != 'I')
    }

    /// Opens the folders that lead to `path`, so that its row is listed. One that cannot be
    /// read stays closed.
    pub fn reveal(&mut self, path: &Path) {
        self.scope.reveal(path);
        // The outermost first: a folder is listed under an open one.
        let mut leading: Vec<&Path> = path.ancestors().skip(1).collect();
        leading.reverse();
        for directory in leading {
            // Read again even when open: the file may be newer than the listing.
            if let Ok(folder) = self.read(directory) {
                self.folders.insert(directory.to_owned(), folder);
            }
        }
    }

    /// The open documents and folders, by their full path.
    pub fn shown(&self) -> impl Iterator<Item = PathBuf> {
        let documents = self.documents.iter().map(|doc| &doc.path);
        documents
            .chain(self.folders.keys())
            .map(|path| self.path.join(path))
    }

    /// Reads every open folder again. A folder that is gone closes. A document without
    /// edits follows the disk; one whose file is gone stays as it was.
    pub fn refresh(&mut self) -> io::Result<()> {
        self.scope.invalidate();
        self.marks_due = true;
        for doc in &mut self.documents {
            if doc.untouched(&self.root) {
                continue;
            }
            if !doc.dirty() {
                // A watcher echo must not invalidate a pending Undo on a
                // freshly reloaded document that has not actually changed.
                if let Ok(fresh) = Document::open_as(&self.root, doc.path.clone(), doc.read_only)
                    && (doc.read_only != fresh.read_only || doc.stale || !doc.same_disk(&fresh))
                {
                    *doc = fresh;
                }
            } else {
                // Edits over a file that changed: Orca's banner asks what to keep.
                doc.stale = doc.changed_on_disk(&self.root);
            }
        }
        let open: Vec<PathBuf> = self.folders.keys().cloned().collect();
        for directory in open {
            match self.read(&directory) {
                Ok(folder) => drop(self.folders.insert(directory, folder)),
                Err(_) if !directory.as_os_str().is_empty() => {
                    if directory == self.scope.root {
                        self.scope.missing_root();
                    }
                    self.folders.remove(&directory);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Creates an empty file or a folder called `name` in `directory` and lists it.
    pub fn create(&mut self, directory: &Path, name: &str, folder: bool) -> io::Result<PathBuf> {
        let path = child(directory, name)?;
        if folder {
            self.root.create_dir(&path)?;
        } else {
            let mut options = OpenOptions::new();
            self.root
                .open_with(&path, options.write(true).create_new(true))?;
        }
        let listing = self.read(directory)?;
        self.folders.insert(directory.to_owned(), listing);
        Ok(path)
    }

    /// Renames an entry within its folder. Documents open at or under it follow.
    pub fn rename(&mut self, from: &Path, name: &str) -> io::Result<PathBuf> {
        let to = child(from.parent().unwrap_or(Path::new("")), name)?;
        self.relocate(from, to)
    }

    /// Moves an entry into another folder of the workspace under the name it has. The folder
    /// is a path from the workspace's top; the top itself is the empty path.
    pub fn move_into(&mut self, from: &Path, folder: &Path) -> io::Result<PathBuf> {
        let plain = |path: &Path| path.components().all(|c| matches!(c, Component::Normal(_)));
        let name = from.file_name().filter(|_| plain(from) && plain(folder));
        let name = name.ok_or_else(|| io::Error::other("Name a folder inside the workspace."))?;
        if folder.starts_with(from) {
            return Err(io::Error::other("A folder cannot move into itself."));
        }
        let inside = folder.as_os_str().is_empty() || self.root.metadata(folder)?.is_dir();
        if !inside {
            return Err(io::Error::other("That is not a folder."));
        }
        self.relocate(from, folder.join(name))
    }

    fn relocate(&mut self, from: &Path, to: PathBuf) -> io::Result<PathBuf> {
        // shortcut: an entry created at `to` between this check and the move is replaced; use a
        // no-replace rename to lift it.
        // A deleted file can still own the destination in an unsaved editor.
        if self.root.symlink_metadata(&to).is_ok() && !self.respelled(from, &to)?
            || self.documents.iter().any(|doc| doc.path.starts_with(&to))
        {
            return Err(io::Error::other("That name is taken in this folder."));
        }
        self.root.rename(from, &self.root, &to)?;
        for doc in &mut self.documents {
            if let Some(path) = moved(&doc.path, from, &to) {
                doc.path = path;
            }
        }
        // A moved folder closes in the tree and is read again when it opens; the folders it
        // left and arrived in are read again when they are open.
        self.folders.retain(|open, _| !open.starts_with(from));
        for directory in [from.parent(), to.parent()].into_iter().flatten() {
            if self.folders.contains_key(directory) {
                let listing = self.read(directory)?;
                self.folders.insert(directory.to_owned(), listing);
            }
        }
        Ok(to)
    }

    /// Whether `to` finds the entry at `from` itself: its name in other letter case, or composed
    /// another way, where the file system takes both for one. An entry spelled as `to` is another.
    fn respelled(&self, from: &Path, to: &Path) -> io::Result<bool> {
        let (Some(old), Some(new)) = (from.file_name(), to.file_name()) else {
            return Ok(false);
        };
        if from.parent() != to.parent() || copy::reserved_name(old) != copy::reserved_name(new) {
            return Ok(false);
        }
        let mut entries = match from.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(parent) => self.root.read_dir(parent)?,
            None => self.root.entries()?,
        };
        let taken = entries.try_fold(false, |taken, entry| {
            io::Result::Ok(taken || entry?.file_name() == new)
        })?;
        // A disk can tell case apart and still take two ways to compose a letter for one.
        Ok(!taken && copy::same_entry(&self.root, from, to)?)
    }

    /// Copies a file next to itself as `name copy.ext`, or `name copy 2.ext` and so on when
    /// that is taken.
    pub fn duplicate(&mut self, path: &Path) -> io::Result<PathBuf> {
        if !self.root.symlink_metadata(path)?.is_file() {
            return Err(io::Error::other("Only a file can be duplicated."));
        }
        let directory = path.parent().unwrap_or(Path::new(""));
        let source = copy::Selection::new(self, &[path.to_owned()])?;
        let target = copy::Destination::new(self, directory)?;
        let to = source
            .paste(target)?
            .pop()
            .ok_or_else(|| io::Error::other("No copy created."))?;
        let listing = self.read(directory)?;
        self.folders.insert(directory.to_owned(), listing);
        Ok(to)
    }

    /// Whether the entry may be removed: it lies inside the workspace, and no document open
    /// at or under it has unsaved edits.
    pub fn removable(&self, path: &Path) -> io::Result<()> {
        let plain = path.components().next().is_some()
            && path.components().all(|c| matches!(c, Component::Normal(_)));
        if !plain {
            return Err(io::Error::other("Select an entry inside the workspace."));
        }
        if self
            .documents
            .iter()
            .any(|d| d.dirty() && d.path.starts_with(path))
        {
            return Err(io::Error::other(
                "Save or discard your edits inside it first.",
            ));
        }
        self.root.symlink_metadata(path).map(drop)
    }

    /// Forgets an entry that was removed: its documents close and its folders leave the tree.
    pub fn removed(&mut self, path: &Path) -> io::Result<()> {
        self.documents.retain(|d| !d.path.starts_with(path));
        self.active = self.active.min(self.documents.len().saturating_sub(1));
        self.folders.retain(|open, _| !open.starts_with(path));
        self.refresh()
    }

    /// The tree as shown: each open folder's entries under it, folders first.
    pub fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        self.push_rows(self.display_root(), 0, &mut rows);
        rows
    }

    fn push_rows<'a>(&'a self, directory: &Path, depth: usize, rows: &mut Vec<Row<'a>>) {
        let Some(folder) = self.folders.get(directory) else {
            return;
        };
        for entry in &folder.entries {
            let path = directory.join(&entry.name);
            let expanded = entry.is_dir && self.folders.contains_key(&path);
            rows.push(Row {
                path: path.clone(),
                entry,
                depth,
                expanded,
            });
            if expanded {
                self.push_rows(&path, depth + 1, rows);
            }
        }
    }

    pub fn preview(&mut self, path: PathBuf) -> io::Result<()> {
        self.open_in_slot(path, None, false).map(drop)
    }

    /// A clean preview can be replaced even at the document limit. Keep the
    /// old buffer and selection intact until the new document is fully read.
    /// Returns true only when the requested preview slot was reused.
    pub(crate) fn open_in_slot(
        &mut self,
        path: PathBuf,
        replace: Option<&Path>,
        read_only: bool,
    ) -> io::Result<bool> {
        if let Some(i) = self.documents.iter().position(|d| d.path == path) {
            self.active = i;
            return Ok(false);
        }
        let slot = replace.and_then(|old| {
            self.documents
                .iter()
                .position(|d| d.path == old && !d.dirty())
        });
        if slot.is_none() && self.documents.len() >= MAX_DOCUMENTS {
            return Err(io::Error::other(
                "Close an editor tab before opening another file.",
            ));
        }
        let doc = Document::open_as(&self.root, path, read_only)?;
        if let Some(index) = slot {
            self.documents[index] = doc;
            self.active = index;
        } else {
            self.documents.push(doc);
            self.active = self.documents.len() - 1;
        }
        Ok(slot.is_some())
    }

    /// A picture's bytes, read through the same sandbox as the documents.
    pub fn picture(&self, path: &Path) -> io::Result<Vec<u8>> {
        crate::document::read_file(&self.root, path, 16 * 1024 * 1024)
    }

    pub fn close_active(&mut self) {
        if !self.documents.is_empty() {
            self.documents.remove(self.active);
            self.active = self.active.min(self.documents.len().saturating_sub(1));
        }
    }

    /// Closes the document at `path` unless it has unsaved edits. Reports whether it closed.
    pub fn close_saved(&mut self, path: &Path) -> bool {
        let Some(index) = self
            .documents
            .iter()
            .position(|d| d.path == path && !d.dirty())
        else {
            return false;
        };
        if index == self.active {
            self.close_active();
        } else {
            self.documents.remove(index);
            if index < self.active {
                self.active -= 1;
            }
        }
        true
    }

    /// The header checks a dirty file. Only the banner or comparison can
    /// explicitly discard its draft.
    pub fn reload(&mut self) -> io::Result<()> {
        if let Some(doc) = self.documents.get_mut(self.active) {
            if doc.dirty() {
                doc.stale = doc.changed_on_disk(&self.root);
            } else {
                *doc = Document::open_as(&self.root, doc.path.clone(), doc.read_only)?;
            }
        }
        Ok(())
    }

    pub fn save(
        &mut self,
        final_newline: bool,
        crlf: Option<bool>,
        formatted: Option<String>,
    ) -> io::Result<()> {
        if let Some(doc) = self.documents.get_mut(self.active) {
            doc.save_prepared(&self.root, final_newline, crlf, formatted)?;
        }
        Ok(())
    }

    /// Skip unresolved conflicts and retained drafts. A newly detected
    /// conflict reports its first refusal without blocking other files.
    pub fn save_all(
        &mut self,
        final_newline: bool,
        crlf: Option<bool>,
        comparing: Option<&Arc<FileIdentity>>,
        mut saved: impl FnMut(&Document, &FileIdentity),
    ) -> io::Result<()> {
        let mut first = Ok(());
        for doc in self.documents.iter_mut().filter(|doc| {
            doc.dirty()
                && !doc.stale
                && comparing.is_none_or(|owner| !Arc::ptr_eq(owner, &doc.identity))
        }) {
            let previous = doc.identity.clone();
            match doc
                .check_save(&self.root)
                .and_then(|()| doc.save_prepared(&self.root, final_newline, crlf, None))
            {
                Ok(()) => saved(doc, &previous),
                Err(refused) if first.is_ok() => first = Err(refused),
                Err(_) => {}
            }
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn preview_and_directory_reads_stay_inside_the_workspace() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let root = base.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("readme"), "Hi\n")?;
        fs::write(base.path().join("outside"), "private")?;
        fs::create_dir(root.join(".git"))?;
        let mut explorer = Explorer::open(&root)?;
        // Git's own directory is left out of the tree.
        let names: Vec<_> = explorer
            .rows()
            .iter()
            .map(|row| row.entry.name.clone())
            .collect();
        assert_eq!(names, ["readme"]);
        explorer.preview("readme".into())?;
        assert_eq!(explorer.documents[explorer.active].text, "Hi\n");
        assert!(explorer.preview("../outside".into()).is_err());
        assert!(explorer.toggle("..".into()).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.path(), root.join("outside-link"))?;
            assert!(explorer.toggle("outside-link".into()).is_err());
            assert!(explorer.preview("outside-link/outside".into()).is_err());
        }
        Ok(())
    }
    #[test]
    fn a_dropped_file_or_folder_is_copied_in_but_never_over_another() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, outside) = (tmp.path().join("w"), tmp.path().join("o"));
        fs::create_dir_all(root.join("docs"))?;
        fs::create_dir_all(outside.join("kit/inner"))?;
        fs::write(outside.join("kit/inner/a.txt"), "a")?;
        fs::write(outside.join("note.md"), "n")?;
        assert_eq!(
            import(&root, &outside.join("kit"), Path::new("docs"))?,
            Path::new("docs/kit")
        );
        assert_eq!(fs::read_to_string(root.join("docs/kit/inner/a.txt"))?, "a");
        import(&root, &outside.join("note.md"), Path::new(""))?;
        assert!(import(&root, &outside.join("note.md"), Path::new("")).is_err());
        assert!(import(&root, &outside.join("note.md"), Path::new("../x")).is_err());
        // A folder dropped into itself is refused before anything is made.
        assert!(import(&root, &root.join("docs"), Path::new("docs/kit")).is_err());
        assert!(!root.join("docs/kit/docs").exists());
        // A link says it was left, and a copy that fails half-way leaves nothing.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::os::unix::fs::symlink("note.md", outside.join("link"))?;
            assert!(import(&root, &outside.join("link"), Path::new("")).is_err());
            let locked = outside.join("kit/locked");
            fs::write(&locked, "")?;
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
            if fs::File::open(&locked).is_err() {
                assert!(import(&root, &outside.join("kit"), Path::new("")).is_err());
            }
        }
        let mut left: Vec<_> = fs::read_dir(&root)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<io::Result<_>>()?;
        left.sort();
        assert_eq!(left, ["docs", "note.md"]);
        Ok(())
    }

    #[test]
    fn a_name_changes_in_letter_case_alone_but_never_takes_another_s_place() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::write(root.join("readme.md"), "one")?;
        fs::write(root.join("Notes.md"), "two")?;
        let mut e = Explorer::open(root)?;
        e.preview("readme.md".into())?;
        e.documents[0].text.push('!');
        assert_eq!(
            e.rename(Path::new("readme.md"), "README.md")?,
            Path::new("README.md")
        );
        let names = |e: &Explorer| -> Vec<OsString> {
            e.rows().iter().map(|row| row.entry.name.clone()).collect()
        };
        assert_eq!(names(&e), ["Notes.md", "README.md"]);
        // The open file follows with its edits and still saves.
        assert_eq!(e.documents[0].path, Path::new("README.md"));
        e.save(false, None, None)?;
        assert_eq!(fs::read_to_string(root.join("README.md"))?, "one!");
        assert!(e.rename(Path::new("README.md"), "README.md").is_err());
        // Where case does not tell names apart, this one finds another file.
        if root.join("NOTES.md").exists() {
            assert!(e.rename(Path::new("README.md"), "NOTES.md").is_err());
        }
        assert_eq!(fs::read_to_string(root.join("Notes.md"))?, "two");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("nowhere", root.join("link"))?;
            assert_eq!(e.rename(Path::new("link"), "Link")?, Path::new("Link"));
        }
        // Some disks tell case apart, yet take two ways to compose a letter for one.
        assert!(copy::same_entry(
            &e.root,
            Path::new("README.md"),
            Path::new("README.md")
        )?);
        assert!(!copy::same_entry(
            &e.root,
            Path::new("README.md"),
            Path::new("Notes.md")
        )?);
        Ok(())
    }

    #[test]
    fn git_s_marks_are_read_off_the_ui_thread() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let git = std::process::Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["init", "-q"])
            .status()?;
        assert!(git.success());
        fs::write(tmp.path().join("new"), "")?;
        let mut e = Explorer::open(tmp.path())?;
        assert_eq!(e.mark(Path::new("new"), false), None);
        let ctx = eframe::egui::Context::default();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while e.mark(Path::new("new"), false) != Some('U') {
            assert!(std::time::Instant::now() < until, "no marks came");
            e.read_marks(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // They stay while the next ones are read.
        e.refresh()?;
        e.read_marks(&ctx);
        assert_eq!(e.mark(Path::new("new"), false), Some('U'));
        Ok(())
    }

    #[test]
    fn git_s_status_marks_each_path_and_folders_take_their_insides() {
        let status = " M src/main.rs\0?? new/\0!! target/\0R  b.rs\0a.rs\0UU both\0 D gone\0";
        let marks = marks_of(status);
        assert_eq!(marks[Path::new("src/main.rs")], 'M');
        assert_eq!(marks[Path::new("new")], 'U');
        assert_eq!(marks[Path::new("target")], 'I');
        assert_eq!(marks[Path::new("b.rs")], 'M');
        assert!(!marks.contains_key(Path::new("a.rs")));
        assert_eq!(marks[Path::new("both")], 'C');
        assert_eq!(marks[Path::new("gone")], 'D');
    }

    #[cfg(unix)]
    #[test]
    fn ignored_entries_and_linked_folders_follow_orca_s_options() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .status()
                .map(|s| assert!(s.success()))
        };
        git(&["init", "-q"])?;
        fs::write(root.join(".gitignore"), "build/\n*.log\n")?;
        fs::create_dir(root.join("build"))?;
        fs::create_dir(root.join("src"))?;
        fs::write(root.join("run.log"), "")?;
        // Tracked, though a pattern matches it: still listed.
        fs::write(root.join("kept.log"), "")?;
        git(&["add", "-f", "kept.log"])?;
        std::os::unix::fs::symlink("src", root.join("linked"))?;
        let mut e = Explorer::open(root)?;
        let names = |e: &Explorer| -> Vec<(String, bool)> {
            e.rows()
                .iter()
                .map(|r| (r.path.display().to_string(), r.entry.is_dir))
                .collect()
        };
        assert!(names(&e).contains(&("build".into(), true)));
        assert!(names(&e).contains(&("linked".into(), false)));
        e.hide_ignored = true;
        e.follow_symlinks = true;
        e.refresh()?;
        let shown = names(&e);
        assert!(
            !shown.iter().any(|(n, _)| n == "build" || n == "run.log"),
            "{shown:?}"
        );
        assert!(shown.contains(&("kept.log".into(), false)));
        assert!(shown.contains(&("linked".into(), true)));
        Ok(())
    }

    #[test]
    fn entries_are_created_renamed_and_removed_inside_the_workspace() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let root = base.path().join("project");
        fs::create_dir(&root)?;
        let mut e = Explorer::open(&root)?;
        let src = e.create(Path::new(""), "src", true)?;
        let file = e.create(&src, "a.rs", false)?;
        assert_eq!(file, Path::new("src/a.rs"));
        // An existing name is never replaced, and a name is one component.
        fs::write(root.join("src/a.rs"), "kept")?;
        assert!(e.create(&src, "a.rs", false).is_err());
        assert!(e.create(&src, "../escape", false).is_err());
        assert!(e.create(&src, "deep/er", true).is_err());
        assert_eq!(fs::read_to_string(root.join("src/a.rs"))?, "kept");

        // An open document follows its file and its folder, and still saves.
        e.preview(file.clone())?;
        fs::write(root.join("src/b.rs"), "other")?;
        assert!(e.rename(&file, "b.rs").is_err());
        let file = e.rename(&file, "c.rs")?;
        let lib = e.rename(&src, "lib")?;
        assert_eq!(e.documents[0].path, Path::new("lib/c.rs"));
        assert_eq!(moved(&file, &src, &lib), Some("lib/c.rs".into()));
        e.documents[0].text.push('!');
        assert!(e.removable(&lib).is_err());
        e.save(false, None, None)?;
        assert_eq!(fs::read_to_string(root.join("lib/c.rs"))?, "kept!");

        // An entry moves into another folder under its own name, never out of the workspace,
        // onto a taken name or into itself.
        e.create(Path::new(""), "docs", true)?;
        let copy = e.create(&lib, "note.md", false)?;
        assert_eq!(
            e.move_into(&copy, Path::new("docs"))?,
            Path::new("docs/note.md")
        );
        assert!(root.join("docs/note.md").is_file() && !root.join("lib/note.md").exists());
        assert_eq!(
            e.move_into(Path::new("docs/note.md"), Path::new(""))?,
            Path::new("note.md")
        );
        assert!(e.move_into(Path::new("note.md"), Path::new("..")).is_err());
        assert!(
            e.move_into(Path::new("note.md"), Path::new("missing"))
                .is_err()
        );
        assert!(e.move_into(Path::new("docs"), Path::new("docs")).is_err());
        fs::write(root.join("docs/note.md"), "there")?;
        assert!(
            e.move_into(Path::new("note.md"), Path::new("docs"))
                .is_err()
        );
        assert_eq!(e.move_into(&lib, Path::new("docs"))?, Path::new("docs/lib"));
        assert_eq!(e.documents[0].path, Path::new("docs/lib/c.rs"));
        let lib = e.move_into(Path::new("docs/lib"), Path::new(""))?;
        let file = lib.join("c.rs");
        for path in ["note.md", "docs/note.md"] {
            fs::remove_file(root.join(path))?;
        }
        fs::remove_dir(root.join("docs"))?;
        e.refresh()?;

        // A copy takes the first free name beside the file; a folder is not copied.
        assert_eq!(e.duplicate(&file)?, Path::new("lib/c copy.rs"));
        assert_eq!(e.duplicate(&file)?, Path::new("lib/c copy 2.rs"));
        assert_eq!(fs::read_to_string(root.join("lib/c copy 2.rs"))?, "kept!");
        assert!(e.duplicate(&lib).is_err());
        assert!(e.duplicate(Path::new("../outside")).is_err());

        // The workspace itself and paths outside it are never removable.
        assert!(e.removable(Path::new("")).is_err());
        assert!(e.removable(Path::new("..")).is_err());
        assert!(e.removable(Path::new("gone")).is_err());
        e.removable(&lib)?;
        fs::remove_dir_all(root.join("lib"))?;
        e.removed(&lib)?;
        assert!(e.documents.is_empty());
        assert!(e.rows().is_empty());
        Ok(())
    }

    #[test]
    fn file_tabs_retain_each_buffer_while_browsing_and_reopening() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("one"), "first")?;
        fs::create_dir(root.path().join("sub"))?;
        fs::write(root.path().join("sub/two"), "second")?;
        let mut e = Explorer::open(root.path())?;
        e.preview("one".into())?;
        e.documents[e.active].text.push('!');
        e.toggle("sub".into())?;
        let tree: Vec<(PathBuf, usize)> = e
            .rows()
            .iter()
            .map(|row| (row.path.clone(), row.depth))
            .collect();
        // Folders come first, and an open folder's entries sit one level under it.
        assert_eq!(
            tree,
            [("sub".into(), 0), ("sub/two".into(), 1), ("one".into(), 0)]
        );
        e.preview("sub/two".into())?;
        e.documents[e.active].text.push('?');
        e.preview("one".into())?;
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.documents[e.active].text, "first!");
        e.save(false, None, None)?;
        e.close_active();
        assert_eq!(e.documents[e.active].text, "second?");
        assert_eq!(fs::read_to_string(root.path().join("sub/two"))?, "second");
        // A new file shows after a refresh, and closing a folder closes what is inside it.
        fs::create_dir(root.path().join("sub/deep"))?;
        e.preview("one".into())?;
        fs::write(root.path().join("one"), "changed on disk")?;
        fs::write(root.path().join("sub/two"), "changed on disk")?;
        e.refresh()?;
        // The saved document follows the disk; the one with edits keeps them.
        let texts: Vec<&str> = e.documents.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(texts, ["second?", "changed on disk"]);
        e.close_active();
        e.toggle("sub/deep".into())?;
        assert_eq!(e.rows().len(), 4);
        e.toggle("sub".into())?;
        assert_eq!(e.rows().len(), 2);
        fs::remove_dir_all(root.path().join("sub"))?;
        e.refresh()?;
        assert_eq!(e.rows().len(), 1);
        Ok(())
    }
}
