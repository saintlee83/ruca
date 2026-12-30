//! Undo for what the explorer moved to the trash: the same item goes back to its old place,
//! never over what is there now and never another item of that name.
use super::steps::{Restored, Step, changed, tell};
use super::*;
use crate::{explorer::copy, job::Job};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use std::sync::Arc;

/// Takes one item out of the trash again, into this open folder.
type PutBack = Arc<dyn Fn(&Dir) -> io::Result<()> + Send + Sync>;
/// Moves the item at this path, in this open folder, to the trash. The system's trash takes
/// only a path. Tests use a temporary folder, never the user's trash.
pub(crate) type Bin =
    Arc<dyn Fn(&Dir, &Path, Option<same_file::Handle>) -> io::Result<PutBack> + Send + Sync>;

/// A transcript or skill review holds the original item open until the system operation.
/// Compare the named item in the pinned parent to that handle before handing over the path.
fn reviewed(folder: &Dir, path: &Path, expected: Option<&same_file::Handle>) -> io::Result<()> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let changed = || io::Error::other("The reviewed file or its folder changed. Review it again.");
    let parent = path.parent().ok_or_else(changed)?;
    let name = path.file_name().ok_or_else(changed)?;
    let dir = same_file::Handle::from_file(folder.try_clone()?.into_std_file())?;
    if dir != same_file::Handle::from_path(parent)?
        || folder.symlink_metadata(name)?.is_symlink()
        || *expected != same_file::Handle::from_path(path)?
    {
        return Err(changed());
    }
    Ok(())
}

/// An entry that was renamed or moved.
#[derive(Clone)]
pub(crate) struct Moved {
    pub now: PathBuf,
    pub was: PathBuf,
    /// The real folder it was in, unless that could not be read.
    pub folder: Option<PathBuf>,
    /// What stood at its new path right after, unless that could not be read.
    pub entry: Option<copy::Identity>,
}

#[derive(Clone)]
pub(crate) struct Trashed {
    /// The path in the workspace.
    pub(super) path: PathBuf,
    /// The real folder it was in, from the workspace's top and without a link on the way.
    folder: PathBuf,
    put_back: PutBack,
}

/// Opens a folder from the workspace's top without following a link. The top is opened anew:
/// on Windows the explorer's own handle lets others rename and delete it.
fn open(root: &Dir, folder: &Path) -> io::Result<Dir> {
    folder
        .iter()
        .try_fold(root.open_dir(".")?, |dir, name| dir.open_dir_nofollow(name))
}

/// The real folder that `path` is in, from the workspace's top and without a link on the way.
pub(super) fn folder_of(root: &Dir, path: &Path) -> io::Result<PathBuf> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => root.canonicalize(parent),
        _ => Ok(PathBuf::new()),
    }
}

impl Trashed {
    pub(super) fn throw(bin: &Bin, root: &Dir, workspace: &Path, path: &Path) -> io::Result<Self> {
        let folder = folder_of(root, path)?;
        // Open until the item is in the trash: Windows then lets nothing replace the folder,
        // and elsewhere the item is known by what is in this folder, not by its path.
        let dir = open(root, &folder)?;
        let at = workspace
            .join(&folder)
            .join(path.file_name().unwrap_or_default());
        Ok(Self {
            path: path.to_owned(),
            put_back: bin(&dir, &at, None)?,
            folder,
        })
    }

    /// The folder stays open from the checks to the move, so nothing put at its path in
    /// between can lead the item elsewhere. One made again under the same name will do: it
    /// is reached from the workspace's top without following a link.
    fn restore(&self, root: &Dir) -> io::Result<()> {
        let still = |why: &str| io::Error::other(format!("{why} It is still in the trash."));
        let folder =
            open(root, &self.folder).map_err(|_| still("The folder it was in is gone."))?;
        let name = self.path.file_name().unwrap_or_default();
        if folder.symlink_metadata(name).is_ok() {
            return Err(still("Something else has that name now."));
        }
        (self.put_back)(&folder).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => e,
            io::ErrorKind::AlreadyExists => still("Something else has that name now."),
            _ => io::Error::other(format!("{e}. Take it out of the trash by hand.")),
        })
    }
}

/// What stands at `path`, and when a file was last written. A folder's time changes when it is
/// looked into.
pub(super) fn standing(
    root: &Dir,
    path: &Path,
) -> io::Result<(copy::Identity, Option<cap_std::time::SystemTime>)> {
    let meta = root.symlink_metadata(path)?;
    let written = (!meta.is_dir()).then(|| meta.modified().ok()).flatten();
    Ok((copy::entry(root, path)?, written))
}

/// The items that came back, and those that did not with why.
type Back = (Vec<Restored>, Vec<(Trashed, io::Error)>);

pub(crate) struct Pending {
    workspace: PathBuf,
    /// The folder that was at the workspace's path.
    root: copy::Identity,
    job: Job<Back>,
}

fn not_thrown(path: &Path, why: &io::Error) -> io::Error {
    let path = path.display();
    io::Error::other(format!("Could not move {path} to the trash: {why}"))
}

/// Items that a confirmed dialog has on the way to the trash. The dialog waits for the end.
pub(crate) struct Trashing {
    workspace: PathBuf,
    /// The folder that was at the workspace's path.
    root: copy::Identity,
    job: Job<Thrown>,
}

struct Thrown {
    trashed: Vec<Trashed>,
    /// Why one did not go, and what is still there of all that was asked for.
    stopped: Option<(String, Vec<PathBuf>)>,
    /// That one is no longer what Undo put back, so Redo ends there.
    changed: bool,
}

impl Trashing {
    /// Lets the moves end when no frame will come any more.
    pub(crate) fn finish(&self) {
        self.job.settle(crate::sidebar::END_LIMIT);
    }
}

impl Desktop {
    /// Moves what `prompt` names to the trash, each in turn; the first that cannot go stops the
    /// rest. A refused prompt stays open, and so does one under way.
    pub(crate) fn throw_away(&mut self, ctx: &egui::Context, prompt: Prompt) -> io::Result<()> {
        let (workspace, paths) = match &prompt {
            Prompt::TrashMany { workspace, paths } => (workspace.clone(), paths.clone()),
            Prompt::Trash { workspace, path } => (workspace.clone(), vec![path.clone()]),
            _ => return Ok(()),
        };
        self.prompt = Some(prompt);
        // The same path can be another file there.
        let here = self.workspace.as_ref() == Some(&workspace);
        if here {
            ruca_workspace::reach::answers(&workspace)?;
            self.respell_tabs(&workspace);
        }
        let Some(explorer) = self.explorer.as_mut().filter(|_| here) else {
            return Err(elsewhere(&workspace));
        };
        if self.trashing.is_some() {
            return Err(io::Error::other(
                "Other items are still on their way to the trash. Try again when they are there.",
            ));
        }
        for path in &paths {
            let free = self.file_copy.allow_moving(&workspace, path);
            free.and_then(|()| explorer.removable(path))
                .map_err(|e| not_thrown(path, &e))?;
        }
        let (bin, root, id) = (self.bin.clone(), explorer.root.clone(), explorer.id);
        let top = workspace.clone();
        let restored = self.tree_history.deletes_again().to_vec();
        let job = Job::start(ctx, move || {
            let picked: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
            let mut trashed = vec![];
            let mut stopped = None;
            for path in &paths {
                // What lies in a folder picked with it goes with the folder.
                if path.ancestors().skip(1).any(|a| picked.contains(a)) {
                    continue;
                }
                // The dialog can have been open for long.
                if let Some(why) = changed(&root, &restored, path) {
                    return Ok(Thrown {
                        trashed,
                        stopped: Some((why, vec![])),
                        changed: true,
                    });
                }
                match Trashed::throw(&bin, &root, &top, path) {
                    Ok(item) => trashed.push(item),
                    Err(e) => {
                        let why = not_thrown(path, &e).to_string();
                        // What went would stop the next try again.
                        let left = paths.iter().filter(|p| root.symlink_metadata(p).is_ok());
                        stopped = Some((why, left.cloned().collect()));
                        break;
                    }
                }
            }
            Ok(Thrown {
                trashed,
                stopped,
                changed: false,
            })
        });
        self.trashing = Some(Trashing {
            workspace,
            root: id,
            job,
        });
        Ok(())
    }

    pub(crate) fn finish_trash(&mut self) {
        let Some(result) = self.trashing.as_ref().and_then(|t| t.job.poll()) else {
            return;
        };
        let Some(Trashing {
            workspace, root, ..
        }) = self.trashing.take()
        else {
            return;
        };
        let (trashed, stopped, changed) = match result {
            Ok(thrown) => (thrown.trashed, thrown.stopped, thrown.changed),
            Err(e) => (vec![], Some((e.to_string(), vec![])), false),
        };
        let many = matches!(self.prompt, Some(Prompt::TrashMany { .. }));
        if self.workspace.as_ref() == Some(&workspace) {
            self.review.invalidate();
            self.invalidate_explorer_search();
            // Another folder can be at the same path by now.
            if let Some(explorer) = self.explorer.as_mut().filter(|e| e.id == root) {
                explorer.removed(trashed.iter().map(|item| item.path.as_path()));
                // Command-Z works right after, also for an item deleted from its menu.
                self.tree_keys |= !trashed.is_empty();
                if many && stopped.is_none() {
                    self.tree_selection.clear();
                }
                if !trashed.is_empty() {
                    let step = Step::Trashed(trashed);
                    self.tree_history.add(&workspace, root, step);
                }
            }
        }
        // Neither the step nor its dialog may delete the rest.
        if changed {
            if self.tree_history.asked.take() == Some(true) {
                self.tree_history.leave_out(true);
            }
            if matches!(
                self.prompt,
                Some(Prompt::Trash { .. } | Prompt::TrashMany { .. })
            ) {
                self.prompt = None;
            }
        }
        // Something else can have closed the dialog or asked another question.
        match (&mut self.prompt, stopped) {
            (Some(Prompt::Trash { .. } | Prompt::TrashMany { .. }), None) => self.prompt = None,
            (_, None) => {}
            (prompt, Some((why, left))) => {
                if let Some(Prompt::TrashMany { paths, .. }) = prompt
                    && !left.is_empty()
                {
                    *paths = left;
                }
                self.error = Some(why);
            }
        }
    }

    /// Gives an entry its old name or folder back, or with `redo` the later one again. Another one
    /// that has its new name by now is asked about first.
    pub(super) fn move_back(&mut self, ctx: &egui::Context, moved: Moved, redo: bool) {
        let (Some(workspace), Some(explorer)) = (self.workspace.clone(), &self.explorer) else {
            return;
        };
        let folder = moved.was.parent().unwrap_or(Path::new(""));
        let found = copy::entry(&explorer.root, &moved.now).and_then(|found| {
            let now = folder_of(&explorer.root, &moved.was).ok();
            // A link put in its place can lead anywhere.
            if moved.folder.is_some() && now != moved.folder {
                let gone = format!("the folder {} is no longer there", folder.display());
                return Err(io::Error::other(gone));
            }
            Ok(found)
        });
        let gone = self.tree_history.gone.take();
        // What carries it out takes the exact path from the history.
        self.tree_history.begin(redo, Step::Moved(moved.clone()));
        let (name, undo, back) = if redo {
            ("Redo", "redo", "again")
        } else {
            ("Undo", "undo", "back")
        };
        let path = moved.now.clone();
        let renamed = path.parent() == moved.was.parent();
        let rename = Prompt::Rename {
            workspace: workspace.clone(),
            path: path.clone(),
            name: (moved.was.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let (from, to) = (moved.now.display(), moved.was.display());
        let why = match found {
            Ok(found) if Some(found) == moved.entry => {
                let done = if renamed {
                    self.change_entry(rename)
                } else {
                    self.move_dragged(workspace, path, folder)
                };
                self.prompt = None;
                match done {
                    Ok(()) => {
                        let how = if renamed { "renamed" } else { "moved" };
                        tell(ctx, format!("{name}: {how} {from} to {to}"));
                        return;
                    }
                    Err(e) => format!("Could not {undo}: {e}"),
                }
            }
            // Many programs save a file by putting a new one in its place.
            Ok(_) if renamed => {
                self.prompt = Some(rename);
                format!(
                    "What has this name now is not what you renamed, or it was saved since. Look at it before you rename it {back}."
                )
            }
            Ok(_) => {
                self.prompt = Some(Prompt::Move {
                    workspace,
                    path,
                    folder: folder.display().to_string(),
                });
                format!(
                    "What is here now is not what you moved, or it was saved since. Look at it before you move it {back}."
                )
            }
            Err(e) => {
                let why = format!("Could not {undo} the change to {from}: {e}");
                // Gone for good, it must not keep the other steps out of reach.
                if gone.as_ref() == Some(&moved.now) {
                    self.tree_history.leave_out(redo);
                    format!("{why}. The next {name} leaves it out.")
                } else {
                    self.tree_history.gone = Some(moved.now);
                    why
                }
            }
        };
        self.error = Some(why);
    }

    pub(super) fn put_back(&mut self, ctx: &egui::Context, items: Vec<Trashed>) {
        let (Some(workspace), Some(explorer)) = (self.workspace.clone(), &self.explorer) else {
            return;
        };
        // Not kept with the items, which outlive the explorer.
        let root = match explorer.root.try_clone() {
            Ok(root) => root,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        // A file deleted elsewhere can still own the name in an unsaved editor.
        if let Some(item) = items.iter().find(|item| {
            let mut open = explorer.documents.iter();
            open.any(|doc| doc.path.starts_with(&item.path))
        }) {
            self.error = Some(format!(
                "Could not put back {}: an open file has that name now. Close it and undo again.",
                item.path.display()
            ));
            return;
        }
        let made_in = explorer.id;
        self.tree_history.putting_back();
        let job = Job::start(ctx, move || {
            let (mut back, mut failed) = (vec![], vec![]);
            // In reverse, so a folder is there again before what was deleted from it.
            for item in items.into_iter().rev() {
                match item.restore(&root) {
                    Ok(()) => back.push(item.path),
                    Err(e) => failed.push((item, e)),
                }
            }
            // Only now: what came back into a folder has changed it.
            let back = back.into_iter().rev().map(|path| {
                let stands = standing(&root, &path).ok();
                (path, stands)
            });
            Ok((back.collect(), failed))
        });
        self.putting_back = Some(Pending {
            workspace,
            root: made_in,
            job,
        });
    }

    pub(crate) fn finish_put_back(&mut self, ctx: &egui::Context) {
        if self.prompt.is_none() && self.trashing.is_none() {
            self.tree_history.closed();
        }
        let Some(result) = self.putting_back.as_ref().and_then(|p| p.job.poll()) else {
            return;
        };
        let Some(Pending {
            workspace, root, ..
        }) = self.putting_back.take()
        else {
            return;
        };
        let (restored, mut failed) = result.unwrap_or_else(|e| {
            self.error = Some(e.to_string());
            Default::default()
        });
        match &restored[..] {
            [] => {}
            [(path, _)] => tell(ctx, format!("Undo: put back {}", path.display())),
            many => tell(ctx, format!("Undo: put back {} items", many.len())),
        }
        if let Some((item, error)) = failed.first() {
            let mut text = format!("Could not put back {}: {error}", item.path.display());
            if failed.len() > 1 {
                text.push_str(&format!(" ({} more)", failed.len() - 1));
            }
            self.error = Some(text);
        }
        if self.workspace.as_ref() == Some(&workspace) {
            self.review.invalidate();
            self.invalidate_explorer_search();
            // Another folder can be at the same path by now.
            if let Some(explorer) = &mut self.explorer {
                explorer.refresh_by_hand();
                if explorer.id == root {
                    // Once the name is free, Command-Z can try those still in the trash again.
                    failed.retain(|(_, e)| e.kind() != io::ErrorKind::NotFound);
                    let left = failed.into_iter().rev().map(|(item, _)| item).collect();
                    self.tree_history.put_back(restored, left);
                }
            }
        }
    }
}

fn gone() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "It can no longer be found in the trash.",
    )
}

/// What stays the same when an item is renamed. A folder's time changes when it is looked
/// into, so only a file's counts.
#[cfg(unix)]
type Identity = (u64, u64, Option<(i64, i64)>);

#[cfg(unix)]
fn identity(meta: &cap_std::fs::Metadata) -> Identity {
    use cap_std::fs::MetadataExt;
    let time = (!meta.is_dir()).then(|| (meta.mtime(), meta.mtime_nsec()));
    (meta.dev(), meta.ino(), time)
}

#[cfg(unix)]
fn identity_at(path: &Path) -> io::Result<Identity> {
    let meta = path.symlink_metadata()?;
    Ok(identity(&cap_std::fs::Metadata::from_just_metadata(meta)))
}

/// Runs `trash`, which can only be given a path and says where the item went if it knows.
/// Something put at that path meanwhile is reported, and never taken for the item.
#[cfg(unix)]
fn trash_checked(
    folder: &Dir,
    name: &std::ffi::OsStr,
    trash: impl FnOnce() -> io::Result<Option<PathBuf>>,
) -> io::Result<(Identity, Option<PathBuf>)> {
    let id = identity(&folder.symlink_metadata(name)?);
    let at = trash()?;
    let file = |id: Identity| (id.0, id.1);
    let stayed = folder
        .symlink_metadata(name)
        .is_ok_and(|now| file(identity(&now)) == file(id));
    // On another volume it may be a copy, with a number of its own.
    let other = at
        .as_deref()
        .and_then(|at| identity_at(at).ok())
        .is_some_and(|now| now.0 == id.0 && now.1 != id.1);
    if stayed || other {
        return Err(io::Error::other(
            "Something took its place while it was deleted, so another item of that name is in \
             the trash now. Look there and put it back by hand.",
        ));
    }
    Ok((id, at))
}

/// Moves the item at `at` into `folder`. A trash emptied and filled again can hold another item
/// under the same name, which stays where it is.
#[cfg(unix)]
fn take(at: &Path, id: Identity, folder: &Dir, name: &std::ffi::OsStr) -> io::Result<()> {
    match identity_at(at) {
        Ok(now) if now == id => {
            ruca_workspace::rename_into(at, folder, name).map_err(|e| match e.kind() {
                // The item was there just now, so this is the folder.
                io::ErrorKind::NotFound => io::Error::other("The folder it was in is gone"),
                _ => e,
            })?;
            keep_only(at, id, folder, name)
        }
        Ok(_) => Err(gone()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(gone()),
        Err(e) => Err(e),
    }
}

/// Checks what just came from `at` where it is now, and sends anything but the item back: the move
/// goes by the path, which can lead elsewhere by then. The trash's folder is not held open instead,
/// because macOS can refuse to open it.
#[cfg(unix)]
fn keep_only(at: &Path, id: Identity, folder: &Dir, name: &std::ffi::OsStr) -> io::Result<()> {
    let now = identity(&folder.symlink_metadata(name)?);
    if (now.0, now.1) == (id.0, id.1) {
        return Ok(());
    }
    ruca_workspace::rename_out(folder, name, at).map_err(|e| {
        io::Error::other(format!(
            "Another item came out of the trash instead, and could not go back: {e}"
        ))
    })?;
    Err(gone())
}

#[cfg(target_os = "macos")]
pub(crate) fn system() -> Bin {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    Arc::new(|folder, path, expected| {
        let text = path
            .to_str()
            .ok_or_else(|| io::Error::other("That name is not valid Unicode."))?;
        let name = path.file_name().unwrap_or_default().to_owned();
        let (id, at) = trash_checked(folder, &name, || {
            reviewed(folder, path, expected.as_ref())?;
            let mut at = None;
            NSFileManager::defaultManager()
                .trashItemAtURL_resultingItemURL_error(
                    &NSURL::fileURLWithPath(&NSString::from_str(text)),
                    Some(&mut at),
                )
                .map_err(|e| io::Error::other(e.localizedDescription().to_string()))?;
            Ok(at.and_then(|url| url.path()).map(|p| p.to_string().into()))
        })?;
        Ok(Arc::new(move |folder| {
            take(at.as_deref().ok_or_else(gone)?, id, folder, &name)
        }))
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn system() -> Bin {
    Arc::new(|folder, path, expected| {
        let to = path.file_name().unwrap_or_default().to_owned();
        let (id, _) = trash_checked(folder, &to, || {
            reviewed(folder, path, expected.as_ref())?;
            trash::delete(path).map_err(io::Error::other)?;
            Ok(None)
        })?;
        Ok(Arc::new(move |folder| {
            for item in trash::os_limited::list().map_err(io::Error::other)? {
                // `info/NAME.trashinfo` describes `files/NAME`.
                let info = Path::new(&item.id);
                let (Some(root), Some(name)) = (
                    info.parent().and_then(Path::parent),
                    info.file_stem().filter(|_| item.name == to),
                ) else {
                    continue;
                };
                let at = root.join("files").join(name);
                match take(&at, id, folder, &to) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    moved => {
                        moved?;
                        // A note left behind describes nothing; the item itself is back.
                        let _ = std::fs::remove_file(info);
                        return Ok(());
                    }
                }
            }
            Err(gone())
        }))
    })
}

#[cfg(windows)]
pub(crate) fn system() -> Bin {
    let now = || jiff::Timestamp::now().as_second();
    // The caller holds the folder open, which pins the path as it does for the way back.
    Arc::new(move |folder, path, expected| {
        let from = now();
        reviewed(folder, path, expected.as_ref())?;
        // The shell must be able to move the item with no other handles on it.
        drop(expected);
        trash::delete(path).map_err(io::Error::other)?;
        let when = from..=now();
        let to = path.file_name().unwrap_or_default().to_owned();
        Ok(Arc::new(move |folder| {
            // The crate moves by path. `folder` is open without sharing its deletion, so
            // neither it nor a folder above it can be renamed or replaced until this returns.
            let folder = same_file::Handle::from_file(folder.try_clone()?.into_std_file())?;
            // The Recycle Bin tells two items of one name apart by when they were deleted.
            let mut items = trash::os_limited::list().map_err(io::Error::other)?;
            items.retain(|item| {
                item.name == to
                    && when.contains(&item.time_deleted)
                    && same_file::Handle::from_path(&item.original_parent)
                        .is_ok_and(|parent| parent == folder)
            });
            if items.len() != 1 {
                return Err(gone());
            }
            trash::os_limited::restore_all(items).map_err(|e| match e {
                trash::Error::RestoreCollision { .. } => {
                    io::Error::from(io::ErrorKind::AlreadyExists)
                }
                e => io::Error::other(e),
            })
        }))
    })
}

#[cfg(test)]
pub(super) mod tests;
