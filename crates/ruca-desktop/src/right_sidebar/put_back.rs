//! Undo for what the explorer moved to the trash: the same item goes back to its old place,
//! never over what is there now and never another item of that name.
use super::*;
use crate::job::Job;
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use std::sync::Arc;

/// Takes one item out of the trash again, into this open folder.
type PutBack = Arc<dyn Fn(&Dir) -> io::Result<()> + Send + Sync>;
/// Moves an item to the trash. Tests use a temporary folder, never the user's trash.
pub(crate) type Bin = Arc<dyn Fn(&Path) -> io::Result<PutBack> + Send + Sync>;

/// What Command-Z takes back in the explorer.
#[derive(Clone)]
pub(crate) enum Undo {
    /// Where an entry is now and where it was.
    Moved(PathBuf, PathBuf),
    Trashed(Vec<Trashed>),
}

#[derive(Clone)]
pub(crate) struct Trashed {
    /// The path in the workspace.
    path: PathBuf,
    /// The real folder it was in, from the workspace's top and without a link on the way.
    folder: PathBuf,
    put_back: PutBack,
}

impl Trashed {
    pub(super) fn throw(bin: &Bin, root: &Dir, workspace: &Path, path: &Path) -> io::Result<Self> {
        let folder = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => root.canonicalize(parent)?,
            _ => PathBuf::new(),
        };
        Ok(Self {
            path: path.to_owned(),
            put_back: bin(&workspace.join(path))?,
            folder,
        })
    }

    /// The folder stays open from the checks to the move, so nothing put at its path in
    /// between can lead the item elsewhere. One made again under the same name will do: it
    /// is reached from the workspace's top without following a link.
    fn restore(&self, root: &Dir) -> io::Result<()> {
        let still = |why: &str| io::Error::other(format!("{why} It is still in the trash."));
        let folder = self
            .folder
            .iter()
            .try_fold(root.try_clone()?, |dir, name| dir.open_dir_nofollow(name))
            .map_err(|_| still("The folder it was in is gone."))?;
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

/// The items that did not come back, with why.
type Failed = Vec<(Trashed, io::Error)>;

pub(crate) struct Pending {
    workspace: PathBuf,
    job: Job<Failed>,
}

impl Desktop {
    pub(super) fn put_back(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        items: Vec<Trashed>,
    ) {
        if self.putting_back.is_some() {
            self.tree_undo = Some((workspace, Undo::Trashed(items)));
            return;
        }
        // Not kept with the items: on Windows an open folder cannot be deleted.
        let root = match self.explorer.as_ref().map(|e| e.root.try_clone()) {
            Some(Ok(root)) => root,
            Some(Err(e)) => {
                self.error = Some(e.to_string());
                self.tree_undo = Some((workspace, Undo::Trashed(items)));
                return;
            }
            None => return,
        };
        // A file deleted elsewhere can still own the name in an unsaved editor.
        if let Some(explorer) = &self.explorer
            && let Some(item) = items.iter().find(|item| {
                let mut open = explorer.documents.iter();
                open.any(|doc| doc.path.starts_with(&item.path))
            })
        {
            self.error = Some(format!(
                "Could not put back {}: an open file has that name now. Close it and undo again.",
                item.path.display()
            ));
            self.tree_undo = Some((workspace, Undo::Trashed(items)));
            return;
        }
        let job = Job::start(ctx, move || {
            // In reverse, so a folder is there again before what was deleted from it.
            Ok(items
                .into_iter()
                .rev()
                .filter_map(|item| item.restore(&root).err().map(|e| (item, e)))
                .collect())
        });
        self.putting_back = Some(Pending { workspace, job });
    }

    pub(crate) fn finish_put_back(&mut self) {
        let Some(result) = self.putting_back.as_ref().and_then(|p| p.job.poll()) else {
            return;
        };
        let Some(Pending { workspace, .. }) = self.putting_back.take() else {
            return;
        };
        if self.workspace.as_ref() == Some(&workspace) {
            self.review.invalidate();
            self.invalidate_explorer_search();
            if let Some(explorer) = &mut self.explorer
                && let Err(e) = explorer.refresh()
            {
                self.error = Some(e.to_string());
            }
        }
        match result {
            Ok(mut failed) => {
                let Some((item, error)) = failed.first() else {
                    return;
                };
                let mut text = format!("Could not put back {}: {error}", item.path.display());
                if failed.len() > 1 {
                    text.push_str(&format!(" ({} more)", failed.len() - 1));
                }
                self.error = Some(text);
                // Once the name is free, Command-Z can try those still in the trash again.
                failed.retain(|(_, e)| e.kind() != io::ErrorKind::NotFound);
                if self.tree_undo.is_none() && !failed.is_empty() {
                    let items = failed.into_iter().rev().map(|(item, _)| item).collect();
                    self.tree_undo = Some((workspace, Undo::Trashed(items)));
                }
            }
            Err(e) => self.error = Some(e.to_string()),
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
fn identity(path: &Path) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    let meta = path.symlink_metadata()?;
    let time = (!meta.is_dir()).then(|| (meta.mtime(), meta.mtime_nsec()));
    Ok((meta.dev(), meta.ino(), time))
}

/// Moves the item at `at` into `folder`. A trash emptied and filled again can hold another item
/// under the same name, which stays where it is.
#[cfg(unix)]
fn take(at: &Path, id: Identity, folder: &Dir, name: &std::ffi::OsStr) -> io::Result<()> {
    match identity(at) {
        Ok(now) if now == id => {
            ruca_workspace::rename_into(at, folder, name).map_err(|e| match e.kind() {
                // The item was there just now, so this is the folder.
                io::ErrorKind::NotFound => io::Error::other("The folder it was in is gone"),
                _ => e,
            })
        }
        Ok(_) => Err(gone()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(gone()),
        Err(e) => Err(e),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn system() -> Bin {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    Arc::new(|path| {
        let id = identity(path)?;
        let name = path
            .to_str()
            .ok_or_else(|| io::Error::other("That name is not valid Unicode."))?;
        let mut at = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(
                &NSURL::fileURLWithPath(&NSString::from_str(name)),
                Some(&mut at),
            )
            .map_err(|e| io::Error::other(e.localizedDescription().to_string()))?;
        let at = at.and_then(|url| url.path()).map(|p| p.to_string());
        let name = path.file_name().unwrap_or_default().to_owned();
        Ok(Arc::new(move |folder| {
            let at = Path::new(at.as_deref().ok_or_else(gone)?);
            take(at, id, folder, &name)
        }))
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn system() -> Bin {
    Arc::new(|path| {
        let id = identity(path)?;
        trash::delete(path).map_err(io::Error::other)?;
        let to = path.file_name().unwrap_or_default().to_owned();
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
    Arc::new(move |path| {
        let from = now();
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
mod tests;
