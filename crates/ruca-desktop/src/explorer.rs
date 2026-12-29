pub(crate) mod copy;
mod expected;
mod listing;
pub(crate) mod sparse;

use crate::document::{Document, FileIdentity, Look};
use crate::image_decode::Revision;
use crate::job::Job;
use crate::refused_folder::explain;
use cap_std::fs::{Dir, OpenOptions};
use listing::{Listed, Reader};
use ruca_workspace::{reach, spelling};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 512;
/// How long a worker may read before the tree says that it waits.
const SLOW: Duration = Duration::from_millis(300);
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
    /// Its entries are still being read for the first time.
    pub opening: bool,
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

/// What was found of each document looked at, and those that a further look is needed for.
type Looked = (Vec<(Look, Option<io::Result<Document>>)>, BTreeSet<PathBuf>);

/// How much text one look brings back: a few of the largest documents.
const LOOK_BYTES: usize = 4 * crate::document::MAX_BYTES;

pub struct Explorer {
    /// Shared with the worker that reads, which stops once the tree is let go of.
    pub(crate) root: Arc<Dir>,
    /// Tells this folder from another one that is at its path later.
    pub(crate) id: copy::Identity,
    scope: sparse::Scope,
    /// The workspace's folder, where Git is asked what it ignores.
    pub(crate) path: PathBuf,
    /// Orca's file explorer options: Git-ignored entries left out, and symlinked folders
    /// opened when they lead to a folder inside the workspace.
    hide_ignored: bool,
    follow_symlinks: bool,
    /// Orca's Show Dotfiles off: names that start with a dot left out.
    hide_dotfiles: bool,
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
    /// The folders that open once they are read, and whether the user is told if they cannot be.
    opening: BTreeMap<PathBuf, bool>,
    /// The folders to read, for the first time or again, once the worker is free.
    due: BTreeSet<PathBuf>,
    reading: Option<(Job<Listed>, Instant)>,
    /// Ruca changed something since the worker began, which its answer may not have yet.
    outdated: bool,
    /// The documents whose files to look at, once the worker is free, and what it found.
    looks: BTreeSet<PathBuf>,
    looking: Option<Job<Looked>>,
    expected: expected::Expected,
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
        fs::copy(from, to)?;
        #[cfg(target_os = "macos")]
        unlock(to)?;
        Ok(())
    } else {
        Ok(())
    }
}

/// The copy of a file that is locked in the Finder is locked too, so that it could neither get
/// its name nor be taken away again.
#[cfg(target_os = "macos")]
fn unlock(file: &Path) -> io::Result<()> {
    use std::os::{macos::fs::MetadataExt, unix::ffi::OsStrExt};
    let flags = file.symlink_metadata()?.st_flags();
    let locks = libc::UF_IMMUTABLE | libc::UF_APPEND;
    if flags & locks == 0 {
        return Ok(());
    }
    let file = std::ffi::CString::new(file.as_os_str().as_bytes())?;
    // SAFETY: the path is a C string that outlives the call.
    match unsafe { libc::chflags(file.as_ptr(), flags & !locks) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Orca's import of a file or folder dropped from the system, or copied in a file manager: it is
/// copied into `folder` of the workspace under its own name, or that of a copy if something is
/// already there. Links inside a folder copied are left out. The copy shows only once it is whole.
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
    let failed = |e: io::Error| io::Error::new(e.kind(), format!("{shown} was not copied in: {e}"));
    let kind = source.symlink_metadata().map_err(failed)?.file_type();
    if !kind.is_file() && !kind.is_dir() {
        return Err(io::Error::other(format!(
            "{shown} is a link or a special file, which cannot be copied in."
        )));
    }
    let stage = tempfile::Builder::new()
        .prefix(".ruca-import-")
        .tempdir_in(&into)
        .map_err(failed)?;
    let copy = stage.path().join(name);
    copy_in(source, &copy).map_err(failed)?;
    for number in 0..10_000 {
        let free = match number {
            0 => name.to_owned(),
            _ => copy::candidate(&shown, number).into(),
        };
        let target = into.join(&free);
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match ruca_workspace::rename_new(&copy, &target) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            done => return done.map(|()| folder.join(free)).map_err(failed),
        }
    }
    Err(io::Error::other(format!(
        "There are too many copies of {shown}."
    )))
}

/// The largest picture that is shown.
pub(crate) const PICTURE_BYTES: usize = 16 * 1024 * 1024;

/// The longest that Git may take for the marks: a large repository can need a while.
const MARKS_LIMIT: Duration = Duration::from_secs(60);

/// Git's marks of the workspace's changed, untracked and ignored paths. Best effort: outside
/// a repository, or without Git, there are none. An error only when Git took longer than `limit`.
fn git_marks(workspace: &Path, limit: Duration) -> io::Result<BTreeMap<PathBuf, char>> {
    let read = |untracked: &str| {
        let out = sparse::comparing(workspace).and_then(|mut git| {
            git.args(["status", "--porcelain=v1", "-z", "--ignored=matching"])
                .arg(untracked);
            ruca_workspace::output_within(&mut git, limit)
        });
        match out {
            Ok(out) if out.status.success() => Ok(marks_of(&String::from_utf8_lossy(&out.stdout))),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Err(e),
            _ => Ok(BTreeMap::new()),
        }
    };
    let mut marks = read("--untracked-files=normal")?;
    if leave_out_doubles(workspace, &mut marks) {
        // A folder that Git has under another name is new as a whole then, and hides in it which
        // files are.
        marks = read("--untracked-files=all")?;
        leave_out_doubles(workspace, &mut marks);
    }
    // The tree has its names from the disk, which can differ from Git's.
    let rows = spelling::all_on_disk(workspace, marks.keys().map(PathBuf::as_path));
    Ok(rows.zip(marks.values().copied()).collect())
}

/// Takes out what is only new because Git has it under another name. Whether that was a folder.
fn leave_out_doubles(workspace: &Path, marks: &mut BTreeMap<PathBuf, char>) -> bool {
    let new = marks.iter().filter(|(_, mark)| **mark == 'U');
    let doubles = spelling::doubles(workspace, new.filter_map(|(path, _)| path.to_str()));
    let doubles = doubles.unwrap_or_default().into_iter();
    let doubles: Vec<PathBuf> = doubles.map(PathBuf::from).collect();
    for path in &doubles {
        marks.remove(path);
    }
    doubles.iter().any(|path| workspace.join(path).is_dir())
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

impl Explorer {
    pub fn open(path: &Path) -> io::Result<Self> {
        let root = open_root(path)?;
        Ok(Self {
            id: copy::Identity::of(&root.dir_metadata()?),
            root: Arc::new(root),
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
            opening: [(PathBuf::new(), true)].into(),
            due: [PathBuf::new()].into(),
            reading: None,
            outdated: false,
            looks: BTreeSet::new(),
            looking: None,
            expected: Default::default(),
            documents: vec![],
            active: 0,
        })
    }

    /// Goes on with the tree of `before` if that is of the same folder, which was only opened
    /// again: it stays as it is until it was read.
    pub fn go_on(&mut self, before: Self) {
        if before.path != self.path || before.id != self.id {
            return;
        }
        self.folders = before.folders;
        self.opening.extend(before.opening);
        self.failed = before.failed;
        self.limits = before.limits;
        self.marks = before.marks;
        self.scope = before.scope;
        self.refresh();
    }

    /// Takes in what a worker read, then has it read what is due: one read at a time, and one
    /// that begins after the last change. Until then the tree stays as it is. Fails when a
    /// folder the user asked for cannot be read.
    pub fn poll(&mut self, ctx: &eframe::egui::Context) -> io::Result<()> {
        self.read_marks(ctx);
        let answer = self.reading.as_ref().and_then(|(job, _)| job.poll());
        let told = answer.map_or(Ok(()), |answer| self.answered(answer));
        if self.reading.is_none() {
            // Not what was closed again meanwhile.
            let mut due = std::mem::take(&mut self.due);
            due.retain(|directory| self.is_open(directory));
            if !due.is_empty() {
                self.outdated = false;
                let reader = self.reader();
                let job = Job::on(ctx, &self.path, move || Ok(reader.list(due)));
                self.reading = Some((job, Instant::now()));
            }
        }
        told
    }

    /// Takes in what a worker found of the open documents, then has it look at what is due.
    pub(crate) fn poll_documents(&mut self, ctx: &eframe::egui::Context) {
        if let Some(answer) = self.looking.as_ref().and_then(Job::poll) {
            self.looked(answer);
        }
        if self.looking.is_some() || self.looks.is_empty() {
            return;
        }
        let due = std::mem::take(&mut self.looks);
        let mut looks = vec![];
        for doc in self.documents.iter_mut() {
            if !due.contains(&doc.path) {
                continue;
            }
            // Till its save has landed there is nothing to compare its file with.
            if doc.landed() {
                looks.push(doc.look());
            } else {
                self.looks.insert(doc.path.clone());
            }
        }
        if looks.is_empty() {
            return;
        }
        let root = Arc::downgrade(&self.root);
        self.looking = Some(Job::on(ctx, &self.path, move || {
            let (mut found, mut left, mut bytes) = (vec![], BTreeSet::new(), 0);
            for look in looks {
                let Some(root) = root.upgrade() else {
                    break;
                };
                if bytes >= LOOK_BYTES {
                    left.insert(look.path);
                    continue;
                }
                let document = look.run(&root);
                if let Some(Ok(document)) = &document {
                    bytes += document.text.len();
                }
                found.push((look, document));
            }
            Ok((found, left))
        }));
    }

    /// Takes in the saves that were not waited for, and tells `saved` of each. Whether one still
    /// goes on.
    pub(crate) fn poll_saves(&mut self, mut saved: impl FnMut(&Document, &FileIdentity)) -> bool {
        let mut writing = false;
        for doc in &mut self.documents {
            writing |= !doc.landed();
            if let Some(previous) = doc.take_replaced() {
                saved(doc, &previous);
            }
        }
        writing
    }

    fn looked(&mut self, answer: io::Result<Looked>) {
        self.looking = None;
        let (found, left) = match answer {
            Ok(answer) => answer,
            // The worker has waited, so it can ask again at once.
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return self.refresh(),
            // One that died looks again after the next change.
            Err(_) => return,
        };
        self.looks.extend(left);
        for (look, found) in found {
            let mut open = self.documents.iter_mut();
            let Some(doc) = open.find(|doc| doc.path == look.path) else {
                continue;
            };
            if doc.landed() && Arc::ptr_eq(&doc.identity, &look.identity) {
                doc.take_in(found);
            } else {
                // It was saved or read meanwhile, and this may be older than that.
                self.looks.insert(look.path);
            }
        }
    }

    /// Lets a read that goes on end, and has it done again. On Windows a folder can be neither
    /// moved nor deleted while something in it is read.
    pub fn end_read(&mut self) {
        self.end_expected();
        let looking = self.looking.as_ref();
        if let Some(answer) = looking.and_then(|job| job.settle(Duration::from_secs(2))) {
            self.looked(answer);
        }
        let reading = self.reading.as_ref();
        if let Some(answer) = reading.and_then(|(job, _)| job.settle(Duration::from_secs(2))) {
            self.outdated = true;
            let _ = self.answered(answer);
        }
    }

    /// Waits for the last state asked for, which the window takes in frame by frame.
    #[cfg(test)]
    pub fn settle(&mut self) -> io::Result<()> {
        let ctx = eframe::egui::Context::default();
        let until = Instant::now() + Duration::from_secs(90);
        let mut told = self.poll(&ctx);
        self.poll_documents(&ctx);
        while !self.settled() || !self.looked_at() {
            assert!(Instant::now() < until, "the tree was never read");
            std::thread::sleep(Duration::from_millis(2));
            told = told.and(self.poll(&ctx));
            self.poll_documents(&ctx);
        }
        told
    }

    /// Whether the documents follow the last state of their files that was asked for.
    #[cfg(test)]
    pub fn looked_at(&self) -> bool {
        self.looking.is_none() && self.looks.is_empty()
    }

    /// Whether the tree shows the last state it was asked for.
    pub fn settled(&self) -> bool {
        self.reading.is_none() && self.due.is_empty()
    }

    /// Whether the workspace's folder was read yet, or the one chosen to be its root.
    pub fn listed(&self) -> bool {
        self.folders.contains_key(self.display_root())
    }

    /// Whether a read takes long enough to say so. Most end before the next frame.
    pub fn slow(&self, ctx: &eframe::egui::Context) -> bool {
        let Some((_, began)) = &self.reading else {
            return false;
        };
        let wait = SLOW.saturating_sub(began.elapsed());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
        }
        wait.is_zero()
    }

    fn reader(&self) -> Reader {
        Reader {
            root: self.root.clone(),
            path: self.path.clone(),
            chosen: self.scope.chosen(),
            hide_ignored: self.hide_ignored,
            follow_symlinks: self.follow_symlinks,
            hide_dotfiles: self.hide_dotfiles,
            limits: self.limits.clone(),
        }
    }

    /// Whether the tree wants this folder's entries. The workspace's own is always open.
    fn is_open(&self, directory: &Path) -> bool {
        directory.as_os_str().is_empty()
            || self.folders.contains_key(directory)
            || self.opening.contains_key(directory)
            || self.scope.next.as_deref() == Some(directory)
    }

    fn answered(&mut self, answer: io::Result<Listed>) -> io::Result<()> {
        self.reading = None;
        if (answer.as_ref()).is_err_and(|e| e.kind() == io::ErrorKind::TimedOut) {
            // What is open is still wanted, and the tree stays as it is.
            self.refresh();
            return Ok(());
        }
        let listed = answer.inspect_err(|e| {
            // The worker died: what waits for it says so instead of waiting forever.
            self.scope.next = None;
            for (directory, _) in std::mem::take(&mut self.opening) {
                self.failed.insert(directory, e.to_string());
            }
        });
        self.take_in(listed?)
    }

    fn take_in(&mut self, listed: Listed) -> io::Result<()> {
        if self.outdated {
            // It could bring back for a moment what Ruca itself renamed or deleted since.
            self.due.extend(listed.into_iter().map(|(path, _)| path));
            return Ok(());
        }
        let mut told = Ok(());
        for (directory, folder) in listed {
            // It was closed meanwhile, or a newer answer comes that knows better.
            let again = self.due.contains(&directory);
            if !self.is_open(&directory) || again && folder.is_err() {
                continue;
            }
            let asked = !again && self.opening.remove(&directory) == Some(true);
            let chosen = self.scope.next.take_if(|next| *next == directory).is_some();
            match folder {
                Ok(folder) => {
                    // What it no longer holds is not in need of a Retry either.
                    let held = |path: &Path| {
                        let mut names = folder.entries.iter().map(|entry| Some(&*entry.name));
                        names.any(|name| name == path.file_name())
                    };
                    self.failed.retain(|path, _| {
                        *path != directory && (path.parent() != Some(&*directory) || held(path))
                    });
                    self.folders.insert(directory.clone(), folder);
                    if chosen {
                        self.scope.switch(directory);
                    }
                }
                Err(e) => {
                    // The workspace's own folder keeps the entries it had.
                    if !directory.as_os_str().is_empty() {
                        self.folders.remove(&directory);
                        // Nor does the tree show what could not be read further down in it.
                        self.failed
                            .retain(|path, _| *path == directory || !path.starts_with(&directory));
                        if directory == self.scope.root {
                            self.scope.missing_root();
                        }
                    }
                    // A folder that cannot be read says so under the tree, with Retry.
                    if asked && !self.folders.contains_key(&directory) {
                        self.failed.insert(directory, e.to_string());
                    }
                    if (asked || chosen) && told.is_ok() {
                        told = Err(e);
                    }
                }
            }
        }
        told
    }

    /// Has a folder read, and opens it in the tree then if it is not open.
    fn want(&mut self, directory: &Path, tell: bool) {
        if !self.folders.contains_key(directory) {
            *self.opening.entry(directory.to_owned()).or_default() |= tell;
        }
        self.due.insert(directory.to_owned());
    }

    /// Closes a folder together with the folders open inside it.
    fn close(&mut self, directory: &Path) {
        self.folders.retain(|open, _| !open.starts_with(directory));
        self.opening.retain(|open, _| !open.starts_with(directory));
        self.failed.retain(|open, _| !open.starts_with(directory));
    }

    /// Reads Git's marks again after the tree was read, on a worker: in a large repository Git
    /// takes a second, and the tree is read after every change on disk. The last marks stay
    /// until the new ones come, and longer when Git gives none in time.
    fn read_marks(&mut self, ctx: &eframe::egui::Context) {
        if let Some(result) = self.marking.as_ref().and_then(Job::poll) {
            self.marking = None;
            match result {
                Ok(marks) => self.marks = marks,
                Err(_) => self.marks_due |= reach::silent(&self.path),
            }
        }
        if self.marks_due && self.marking.is_none() {
            self.marks_due = false;
            let path = self.path.clone();
            self.marking = Some(Job::on(ctx, &self.path, move || {
                git_marks(&path, MARKS_LIMIT)
            }));
        }
    }

    /// Closes every folder but the workspace's own, as Orca's Collapse All does.
    pub fn collapse_all(&mut self) {
        let stays = |open: &Path| open.as_os_str().is_empty() || open == self.scope.root;
        self.folders.retain(|open, _| stays(open));
        self.opening.retain(|open, _| stays(open));
    }

    /// Opens a folder in the tree, or closes it together with the folders open inside it.
    pub fn toggle(&mut self, directory: &Path) {
        if directory.as_os_str().is_empty() || self.display_root().starts_with(directory) {
            return;
        }
        if self.folders.contains_key(directory) || self.opening.contains_key(directory) {
            self.close(directory);
        } else {
            self.want(directory, true);
        }
    }

    /// Reads a folder again that could not be read.
    pub fn retry(&mut self, directory: &Path) {
        self.failed.remove(directory);
        self.want(directory, true);
    }

    /// Lists the next page of a large folder.
    pub fn show_more(&mut self, directory: &Path) {
        let limit = self
            .limits
            .entry(directory.to_owned())
            .or_insert(MAX_ENTRIES);
        *limit += MAX_ENTRIES;
        self.due.insert(directory.to_owned());
    }

    /// Takes up the options of the settings, and reads the tree again when they changed.
    pub fn set_options(&mut self, hide_ignored: bool, follow_symlinks: bool, hide_dotfiles: bool) {
        let options = (hide_ignored, follow_symlinks, hide_dotfiles);
        if options != (self.hide_ignored, self.follow_symlinks, self.hide_dotfiles) {
            (self.hide_ignored, self.follow_symlinks, self.hide_dotfiles) = options;
            self.refresh_by_hand();
            self.outdated = true;
        }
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
        for directory in path.ancestors().skip(1) {
            // Read again even when open: the file may be newer than the listing.
            self.want(directory, false);
        }
    }

    /// The open documents and folders, by their full path.
    pub fn shown(&self) -> impl Iterator<Item = PathBuf> {
        let documents = self.documents.iter().map(|doc| &doc.path);
        documents
            .chain(self.folders.keys())
            .chain(self.opening.keys())
            .map(|path| self.path.join(path))
    }

    /// Has every open folder read again, and every document looked at. A folder that is gone
    /// closes.
    pub fn refresh(&mut self) {
        self.scope.invalidate();
        self.marks_due = true;
        self.looks
            .extend(self.documents.iter().map(|doc| doc.path.clone()));
        self.expect_again();
        let open = self.folders.keys().chain(self.opening.keys());
        self.due.extend(open.chain(&self.scope.next).cloned());
        self.due.insert(PathBuf::new());
    }

    /// Gives up what is being read, as [`crate::review::Review::let_go`] does, and reads all again.
    pub(crate) fn let_go(&mut self) {
        (self.reading, self.looking, self.marking) = (None, None, None);
        self.expected_let_go();
        self.refresh();
    }

    /// Has the file of an open document looked at beside the frames.
    pub(crate) fn look_at(&mut self, path: PathBuf) {
        self.looks.insert(path);
    }

    /// An open document as it is now, without waiting for the next refresh.
    pub(crate) fn current(&mut self, path: &Path) -> Option<&Document> {
        let doc = self.documents.iter_mut().find(|doc| doc.path == path)?;
        let (look, root) = (doc.look(), self.root.clone());
        if doc.landed()
            && let Ok(found) = reach::within(&self.path, move || look.run(&root))
        {
            doc.take_in(found);
        }
        Some(doc)
    }

    /// The name under which a file opens. Git, an agent or the user can tell it in other letter
    /// case, or with Hangul composed that the disk keeps in parts, and one file must not open
    /// twice.
    pub(crate) fn spelled(&self, path: &Path) -> PathBuf {
        let open = self.documents.iter().map(|doc| &doc.path);
        let open: Vec<_> = open.chain(self.expected_paths()).cloned().collect();
        let (root, told) = (self.path.clone(), path.to_owned());
        // It can be open by the name that it had until something wrote it anew.
        let spelled = reach::within(&self.path, move || {
            let mut open = open.into_iter();
            open.find(|open| spelling::one_file(&root, open, &told))
                .unwrap_or_else(|| spelling::on_disk(&root, &told))
        });
        spelled.unwrap_or_else(|_| path.to_owned())
    }

    /// Reads a file for the window's thread.
    fn read(&self, path: &Path, anyway: bool) -> io::Result<Document> {
        let (root, path) = (self.root.clone(), path.to_owned());
        let read = reach::within(&self.path, move || Document::open_as(&root, path, anyway));
        read.flatten().map_err(|e| explain(&self.path, e))
    }

    /// The same because the user asked for it, who is told when the workspace cannot be read.
    pub fn refresh_by_hand(&mut self) {
        self.refresh();
        self.opening.insert(PathBuf::new(), true);
    }

    /// Creates an empty file or a folder called `name` in `directory`, which opens in the tree.
    pub fn create(&mut self, directory: &Path, name: &str, folder: bool) -> io::Result<PathBuf> {
        let path = child(directory, name)?;
        reach::answers(&self.path)?;
        if folder {
            self.root.create_dir(&path)?;
        } else {
            let mut options = OpenOptions::new();
            self.root
                .open_with(&path, options.write(true).create_new(true))?;
        }
        self.want(directory, false);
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
        reach::answers(&self.path)?;
        let inside = folder.as_os_str().is_empty() || self.root.metadata(folder)?.is_dir();
        if !inside {
            return Err(io::Error::other("That is not a folder."));
        }
        self.relocate(from, folder.join(name))
    }

    /// Moves an entry to a path that is known to be one of the workspace, as an old one of its own.
    pub fn relocate(&mut self, from: &Path, to: PathBuf) -> io::Result<PathBuf> {
        reach::answers(&self.path)?;
        // shortcut: an entry created at `to` between this check and the move is replaced; use a
        // no-replace rename to lift it.
        // A deleted file can still own the destination in an unsaved editor.
        let names = |path: &Path| path.iter().map(copy::reserved_name).collect::<PathBuf>();
        let owned = |path: &PathBuf| {
            path.starts_with(&to)
                || !path.starts_with(from)
                    && names(path).starts_with(names(&to))
                    && self.root.symlink_metadata(path).is_err()
        };
        let open = self.documents.iter().map(|doc| &doc.path);
        if self.root.symlink_metadata(&to).is_ok() && !self.respelled(from, &to)? || { open }
            .chain(self.expected_paths())
            .any(owned)
        {
            return Err(io::Error::other("That name is taken in this folder."));
        }
        if cfg!(windows) {
            self.end_read();
        }
        self.root.rename(from, &self.root, &to)?;
        for doc in &mut self.documents {
            if let Some(path) = moved(&doc.path, from, &to) {
                doc.path = path;
                // An answer about the old path does not find it any more.
                self.looks.insert(doc.path.clone());
            }
        }
        self.expected_moved(from, &to);
        // A moved folder closes in the tree and is read again when it opens; the folders it
        // left and arrived in are read again when they are open. Its row moves at once.
        let hidden = self.hide_dotfiles && listing::is_dotfile(to.file_name());
        if let Some(mut entry) = self.take_out(from)
            && let (Some(folder), Some(name)) = (to.parent(), to.file_name())
            && let Some(folder) = self.folders.get_mut(folder).filter(|_| !hidden)
        {
            entry.name = name.to_owned();
            folder.entries.retain(|old| old.name != name);
            folder.entries.push(entry);
            folder.sort();
        }
        let parents = [from.parent(), to.parent()].into_iter().flatten();
        self.due.extend(parents.map(Path::to_owned));
        Ok(to)
    }

    /// Takes an entry that Ruca moved or deleted out of the tree at once, with what is open in
    /// it, instead of when its folder was read again.
    fn take_out(&mut self, path: &Path) -> Option<Entry> {
        self.outdated = true;
        self.close(path);
        if self.scope.root.starts_with(path) {
            self.scope.missing_root();
        }
        let entries = &mut self.folders.get_mut(path.parent()?)?.entries;
        let at = entries
            .iter()
            .position(|entry| Some(&*entry.name) == path.file_name())?;
        Some(entries.remove(at))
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
        reach::answers(&self.path)?;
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
        self.want(directory, false);
        Ok(to)
    }

    /// Whether an entry may be removed: it lies inside the workspace, and no document open
    /// at or under it has unsaved edits. It need not be there.
    pub fn removable(&mut self, path: &Path) -> io::Result<()> {
        let plain = path.components().next().is_some()
            && path.components().all(|c| matches!(c, Component::Normal(_)));
        if !plain {
            return Err(io::Error::other("Select an entry inside the workspace."));
        }
        if self
            .documents
            .iter()
            .any(|d| d.dirty() && d.path.starts_with(path))
            || self.waits_unsaved(path)
        {
            return Err(io::Error::other(
                "Save or discard your edits inside it first.",
            ));
        }
        if cfg!(windows) {
            self.end_read();
        }
        Ok(())
    }

    /// Forgets entries that were removed: their documents close and their folders leave the tree.
    /// One that has unsaved edits by now stays open.
    pub fn removed<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>) {
        for path in paths {
            let kept = |d: &Document| d.dirty() || !d.path.starts_with(path);
            self.documents.retain(kept);
            self.expect_no_more(|file| file.starts_with(path));
            self.take_out(path);
        }
        self.active = self.active.min(self.documents.len().saturating_sub(1));
        self.refresh();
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
            let open = entry.is_dir && self.folders.contains_key(&path);
            let opening = entry.is_dir && !open && self.opening.contains_key(&path);
            rows.push(Row {
                path,
                entry,
                depth,
                expanded: open || opening,
                opening,
            });
            if open {
                self.push_rows(&directory.join(&entry.name), depth + 1, rows);
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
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
        let late = |read: &io::Result<Document>| {
            let failed = read.as_ref().err().map(io::Error::kind);
            !read_only && failed == Some(io::ErrorKind::TimedOut)
        };
        if self.expects(&path) {
            let read = self.read_waiting(&path, read_only);
            if late(&read) {
                self.expect_slowly(&path);
                return Ok(false);
            }
            self.documents.push(read?);
            self.active = self.documents.len() - 1;
            return Ok(false);
        }
        let slot = replace.and_then(|old| {
            self.documents
                .iter()
                .position(|d| d.path == old && !d.dirty())
        });
        if slot.is_none() && self.full() {
            return Err(io::Error::other(expected::FULL));
        }
        let read = self.read(&path, read_only);
        // Its tab opens now, and the file in it as soon as the disk gave it.
        if late(&read) && !self.full() {
            self.expect_slowly(&path);
            return Ok(false);
        }
        let doc = read?;
        if let Some(index) = slot {
            self.documents[index] = doc;
            self.active = index;
        } else {
            self.documents.push(doc);
            self.active = self.documents.len() - 1;
        }
        Ok(slot.is_some())
    }

    /// A picture's state and bytes, read through the same sandbox as the documents.
    pub fn picture(&self, path: &Path) -> io::Result<(Option<Revision>, Vec<u8>)> {
        let (root, path) = (self.root.clone(), path.to_owned());
        let read = reach::within(&self.path, move || {
            let revision = Revision::read(&root, &path);
            let bytes = crate::document::read_file(&root, &path, PICTURE_BYTES)?;
            Ok((revision, bytes))
        });
        read.flatten().map_err(|e| explain(&self.path, e))
    }

    /// The state that each of these files is in now, unless the disk does not answer.
    pub(crate) fn revisions<'a>(
        &self,
        paths: impl Iterator<Item = &'a Path>,
    ) -> Option<BTreeMap<PathBuf, Option<Revision>>> {
        let paths: Vec<_> = paths.map(Path::to_owned).collect();
        if paths.is_empty() {
            return Some(BTreeMap::new());
        }
        let root = self.root.clone();
        let read = move |path: PathBuf| {
            let revision = Revision::read(&root, &path);
            (path, revision)
        };
        reach::within(&self.path, move || paths.into_iter().map(read).collect()).ok()
    }

    pub fn close_active(&mut self) {
        if !self.documents.is_empty() {
            self.documents.remove(self.active);
            self.active = self.active.min(self.documents.len().saturating_sub(1));
        }
    }

    /// Closes the document at `path` unless it has unsaved edits. Reports whether it closed.
    pub fn close_saved(&mut self, path: &Path) -> bool {
        if self.waits_unsaved(path) {
            self.open_expected(path);
        }
        if self.expect_no_more(|file| file == path) {
            return true;
        }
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
        let Some(doc) = self.documents.get_mut(self.active) else {
            return Ok(());
        };
        if doc.dirty() {
            doc.stale = doc.changed(&self.root, &self.path)?;
        } else {
            let (path, anyway, given_up) = (doc.path.clone(), doc.read_only, doc.given_up);
            self.documents[self.active] = self.read(&path, anyway)?;
            self.documents[self.active].undoes_to_disk = given_up;
        }
        Ok(())
    }

    /// Whether the document in front can be saved, before anything of it is changed for that.
    pub fn check_save(&mut self) -> io::Result<()> {
        let doc = self.documents.get_mut(self.active);
        let checked = doc.map_or(Ok(()), |doc| doc.check_save(&self.root, &self.path));
        checked.map_err(|e| explain(&self.path, e))
    }

    pub fn save(
        &mut self,
        final_newline: bool,
        crlf: Option<bool>,
        formatted: Option<String>,
    ) -> io::Result<()> {
        if let Some(doc) = self.documents.get_mut(self.active) {
            doc.save_prepared(&self.root, &self.path, final_newline, crlf, formatted)
                .map_err(|e| explain(&self.path, e))?;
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
            let (root, path) = (&self.root, &self.path);
            // It compares the file itself. Done before it, a file that hangs would leave a thread
            // behind each time.
            match doc.save_prepared(root, path, final_newline, crlf, None) {
                Ok(()) => saved(doc, &previous),
                // The others would each wait as long, unless only this one hangs.
                Err(e) if e.kind() == io::ErrorKind::TimedOut && reach::silent(path) => {
                    return Err(e);
                }
                Err(refused) if first.is_ok() => first = Err(refused),
                Err(_) => {}
            }
        }
        first.map_err(|e| explain(&self.path, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_file_is_spelled_as_on_the_disk_but_a_link_is_not_followed() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let root = base.path();
        fs::create_dir(root.join("dir"))?;
        let parts = "\u{1112}\u{1161}\u{11ab}.txt";
        for name in ["dir/file.txt", parts] {
            fs::write(root.join(name), "text")?;
        }
        let explorer = Explorer::open(root)?;
        for name in ["dir/file.txt", "missing", parts] {
            assert_eq!(explorer.spelled(Path::new(name)), Path::new(name));
        }
        #[cfg(target_os = "macos")]
        for (told, name) in [("\u{d55c}.txt", parts), ("Dir/FILE.txt", "dir/file.txt")] {
            assert_eq!(explorer.spelled(Path::new(told)), Path::new(name));
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("dir/file.txt", root.join("link"))?;
            assert_eq!(explorer.spelled(Path::new("link")), Path::new("link"));
        }
        Ok(())
    }

    #[test]
    fn a_late_look_at_a_file_never_takes_the_place_of_what_came_after_it() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("file");
        fs::write(&file, "old")?;
        let mut e = Explorer::open(tmp.path())?;
        // What a worker finds, and gives only once `meanwhile` was done.
        let mut late = |disk: &str, meanwhile: &dyn Fn(&mut Explorer)| -> io::Result<_> {
            fs::write(&file, disk)?;
            e.preview("file".into())?;
            e.refresh();
            let looks = std::mem::take(&mut e.looks);
            assert!(looks.contains(Path::new("file")));
            let look = e.documents[0].look();
            fs::write(&file, format!("{disk}, changed"))?;
            let found = look.run(&e.root);
            assert!(found.is_some());
            meanwhile(&mut e);
            e.looked(Ok((vec![(look, found)], BTreeSet::new())));
            let docs = e.documents.iter();
            let docs: Vec<_> = docs
                .map(|d| (d.text.to_string(), d.dirty(), d.stale))
                .collect();
            let again = !e.looks.is_empty();
            e.documents.clear();
            Ok((docs, again))
        };
        let one = |text: &str, dirty, stale| vec![(text.to_owned(), dirty, stale)];
        assert_eq!(
            late("a", &|_| {})?,
            (one("a, changed", false, false), false)
        );
        // Typed meanwhile: the letters stay, and the banner asks.
        let typed = late("b", &|e| e.documents[0].text.push('!'))?;
        assert_eq!(typed, (one("b!", true, true), false));
        // Saved over it meanwhile: what the worker read is not the file any more.
        let saved = late("c", &|e| {
            fs::write(e.path.join("file"), "c").unwrap();
            e.documents[0] = Document::open(&e.root, "file".into()).unwrap();
            e.documents[0].text.push_str(" mine");
            e.documents[0].save(&e.root).unwrap();
        })?;
        assert_eq!(saved, (one("c mine", false, false), true));
        // Closed, or another file under another name.
        assert_eq!(late("d", &|e| e.documents.clear())?, (vec![], false));
        let moved = late("e", &|e| e.documents[0].path = "other".into())?;
        assert_eq!(moved, (one("e", false, false), false));
        Ok(())
    }

    #[test]
    fn preview_and_directory_reads_stay_inside_the_workspace() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let root = base.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("readme"), "Hi\n")?;
        fs::write(base.path().join("outside"), "private")?;
        fs::create_dir(root.join(".git"))?;
        let mut explorer = Explorer::open(&root)?;
        explorer.settle()?;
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
        explorer.toggle(Path::new(".."));
        assert!(explorer.settle().is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.path(), root.join("outside-link"))?;
            explorer.toggle(Path::new("outside-link"));
            assert!(explorer.settle().is_err());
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
        // A name that is taken stays with what has it, and the copy gets Orca's name for one.
        for name in ["note.md", "note copy.md", "note copy 2.md"] {
            let copied = import(&root, &outside.join("note.md"), Path::new(""))?;
            assert_eq!(copied, Path::new(name));
            assert_eq!(fs::read_to_string(root.join(name))?, "n");
            fs::write(root.join(name), "kept")?;
        }
        assert_eq!(fs::read_to_string(root.join("note.md"))?, "kept");
        let again = import(&root, &outside.join("kit"), Path::new("docs"))?;
        assert_eq!(again, Path::new("docs/kit copy"));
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
        assert_eq!(left, ["docs", "note copy 2.md", "note copy.md", "note.md"]);
        Ok(())
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_file_locked_in_the_finder_is_copied_in_unlocked() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, outside) = (tmp.path().join("w"), tmp.path().join("o"));
        fs::create_dir(&root)?;
        fs::create_dir_all(outside.join("kit"))?;
        let locked = ["note.md", "kit/a.txt"].map(|name| outside.join(name));
        let lock = |flag: &str| {
            let mut chflags = std::process::Command::new("chflags");
            assert!(chflags.arg(flag).args(&locked).status().unwrap().success());
        };
        for file in &locked {
            fs::write(file, "n")?;
        }
        lock("uchg");
        let copied = ["note.md", "kit"].map(|name| import(&root, &outside.join(name), "".as_ref()));
        lock("nouchg");
        for file in copied {
            assert!(root.join(file?).exists());
        }
        for name in ["note.md", "kit/a.txt"] {
            fs::write(root.join(name), "changed")?;
        }
        assert_eq!(fs::read_dir(&root)?.count(), 2);
        Ok(())
    }

    #[test]
    fn a_name_changes_in_letter_case_alone_but_never_takes_another_s_place() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::write(root.join("readme.md"), "one")?;
        fs::write(root.join("Notes.md"), "two")?;
        let mut e = Explorer::open(root)?;
        e.settle()?;
        e.preview("readme.md".into())?;
        e.documents[0].text.push('!');
        assert_eq!(
            e.rename(Path::new("readme.md"), "README.md")?,
            Path::new("README.md")
        );
        let names = |e: &Explorer| -> Vec<OsString> {
            e.rows().iter().map(|row| row.entry.name.clone()).collect()
        };
        // At once, and still once the folder was read again.
        assert_eq!(names(&e), ["Notes.md", "README.md"]);
        e.settle()?;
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
        e.refresh();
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
        e.settle()?;
        let names = |e: &Explorer| -> Vec<(String, bool)> {
            e.rows()
                .iter()
                .map(|r| (r.path.display().to_string(), r.entry.is_dir))
                .collect()
        };
        assert!(names(&e).contains(&("build".into(), true)));
        assert!(names(&e).contains(&("linked".into(), false)));
        e.set_options(true, true, false);
        e.settle()?;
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
        e.refresh();

        // A copy takes the first free name beside the file; a folder is not copied.
        assert_eq!(e.duplicate(&file)?, Path::new("lib/c copy.rs"));
        assert_eq!(e.duplicate(&file)?, Path::new("lib/c copy 2.rs"));
        assert_eq!(fs::read_to_string(root.join("lib/c copy 2.rs"))?, "kept!");
        assert!(e.duplicate(&lib).is_err());
        assert!(e.duplicate(Path::new("../outside")).is_err());

        // The workspace itself and paths outside it are never removable.
        assert!(e.removable(Path::new("")).is_err());
        assert!(e.removable(Path::new("..")).is_err());
        e.removable(&lib)?;
        fs::remove_dir_all(root.join("lib"))?;
        e.removed([&*lib]);
        e.settle()?;
        assert!(e.documents.is_empty());
        assert!(e.listed() && e.rows().is_empty());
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
        e.toggle(Path::new("sub"));
        e.settle()?;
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
        e.refresh();
        e.settle()?;
        // The saved document follows the disk; the one with edits keeps them.
        let texts: Vec<&str> = e.documents.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(texts, ["second?", "changed on disk"]);
        e.close_active();
        e.toggle(Path::new("sub/deep"));
        e.settle()?;
        assert_eq!(e.rows().len(), 4);
        e.toggle(Path::new("sub"));
        assert_eq!(e.rows().len(), 2);
        fs::remove_dir_all(root.path().join("sub"))?;
        e.refresh();
        e.settle()?;
        assert_eq!(e.rows().len(), 1);
        Ok(())
    }
}
