//! Saving a document, and whether its file is still the one that the edits started from. The
//! window's thread waits for neither longer than [`reach::within`] does. A save that takes longer
//! goes on, and the document takes it in once it ended.
use super::{DISK_CONFLICT, Document, FileIdentity, Format, Text, read_bytes, regular_file};
use crate::reach::cut_off;
use cap_std::fs::Dir;
use ruca_workspace::reach;
use same_file::Handle;
use std::{
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, TryRecvError},
    },
};

/// The file as it was when the edits started.
struct Base {
    path: PathBuf,
    saved: Text,
    format: Format,
    identity: Arc<FileIdentity>,
}

struct Draft {
    base: Base,
    text: Text,
    format: Format,
    /// Gone once the document was closed or its edits were discarded.
    wanted: Weak<()>,
}

struct Written {
    identity: FileIdentity,
    text: Text,
    format: Format,
}

pub(super) struct Writing {
    ended: Receiver<io::Result<Written>>,
    _wanted: Arc<()>,
    /// What was typed, where that is not what is written.
    typed: Option<Text>,
}

impl Base {
    /// Another file in its place, other text in it, or none. An error where its disk is gone or
    /// macOS refuses the folder.
    fn changed(&self, root: &Dir) -> io::Result<bool> {
        #[cfg(all(test, unix))]
        super::held::wait(&self.path.join("compared"));
        let same = regular_file(root, &self.path, false).and_then(|file| {
            Ok(self.matches(&file)? && FileIdentity::from_file(file.into_std())? == *self.identity)
        });
        match same {
            Err(e) if cut_off(&e) || crate::refused_folder::is(&e) => Err(e),
            same => Ok(!same.unwrap_or(false)),
        }
    }

    /// Compare the serialized bytes, including the BOM, even if both files
    /// decode to the same editor text. The locked save checks these again.
    fn matches(&self, file: impl Read) -> io::Result<bool> {
        Ok(read_bytes(file)? == self.format.encode(&self.saved)?.as_ref())
    }
}

impl Draft {
    fn write(self, root: &Dir) -> io::Result<Written> {
        let bytes = self.format.encode(&self.text)?;
        let path = &self.base.path;
        #[cfg(all(test, unix))]
        super::held::wait(path);

        let parent = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(path) => root.open_dir(path)?,
            None => root.try_clone()?,
        };
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("Missing filename."))?;
        let file = regular_file(&parent, Path::new(name), true)?;
        let permissions = file.metadata()?.permissions();
        if permissions.readonly() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "This file is read-only.",
            ));
        }
        let current = Handle::from_file(file.into_std())?;
        let conflict = || io::Error::other(DISK_CONFLICT);
        #[cfg(windows)]
        let same = FileIdentity::read(current.as_file())? == *self.base.identity;
        #[cfg(unix)]
        let same = current == *self.base.identity;
        if !same {
            return Err(conflict());
        }
        // A lock can outlive its holder for a moment: a process spawned elsewhere in the app
        // between fork and exec carries the descriptor with it. A busy lock is tried again.
        let mut tries = 0;
        loop {
            match current.as_file().try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if tries < 20 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => return Err(io::Error::from(e)),
            }
        }
        let mut replacement = cap_tempfile::TempFile::new(&parent)?;
        crate::file_metadata::preserve(current.as_file(), replacement.as_file())?;
        replacement.write_all(&bytes)?;
        replacement.as_file().sync_all()?;
        let staged = replacement.as_file().try_clone()?.into_std();
        #[cfg(unix)]
        let identity = FileIdentity::from_file(staged)?;
        if !self.base.matches(current.as_file())? {
            return Err(conflict());
        }
        let final_path = regular_file(&parent, Path::new(name), false)?;
        if Handle::from_file(final_path.into_std())? != current {
            return Err(conflict());
        }
        if self.wanted.strong_count() == 0 {
            return Err(io::Error::other("These edits were discarded."));
        }
        replacement.replace(name)?;
        // Windows can tunnel the destination's creation time onto the replacement.
        // Read the installed identity from the staged handle, never a fresh path lookup.
        #[cfg(windows)]
        let identity = FileIdentity::from_file(staged).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("File saved, but its identity could not be verified. Reload before saving again. {error}"),
            )
        })?;
        Ok(Written {
            identity,
            text: self.text,
            format: self.format,
        })
    }
}

impl Document {
    fn base(&self) -> Base {
        Base {
            path: self.path.clone(),
            saved: self.saved.clone(),
            format: self.disk_format,
            identity: self.identity.clone(),
        }
    }

    /// Whether the file on disk is no longer the one the edits started from: another file
    /// in its place, other text in it, or none.
    pub fn changed_on_disk(&self, root: &Dir) -> bool {
        self.base().changed(root).unwrap_or(true)
    }

    /// The same for the window's thread. An error only when the disk of the `workspace` is gone or
    /// does not answer, which tells nothing about the file.
    pub(crate) fn changed(&self, root: &Dir, workspace: &Path) -> io::Result<bool> {
        let (base, root) = (self.base(), root.try_clone()?);
        reach::within(workspace, move || base.changed(&root))?
    }

    /// Check before formatting or adding a final newline can change a draft.
    /// The write itself still checks again under the file lock.
    pub(crate) fn check_save(&mut self, root: &Dir, workspace: &Path) -> io::Result<()> {
        if !self.landed() {
            return Err(reach::no_answer(workspace));
        }
        if self.dirty() && (self.stale || self.changed(root, workspace)?) {
            self.stale = true;
            return Err(io::Error::other(DISK_CONFLICT));
        }
        Ok(())
    }

    /// Saves on a thread that can wait for the disk.
    pub fn save(&mut self, root: &Dir) -> io::Result<()> {
        self.save_in(root, Path::new(""))
    }

    pub(super) fn save_in(&mut self, root: &Dir, workspace: &Path) -> io::Result<()> {
        let result = self.write_checked(root, workspace);
        let refused = |e: &io::Error| e.kind() != ErrorKind::TimedOut;
        if result.as_ref().is_err_and(refused)
            && self.dirty()
            && self.changed(root, workspace).unwrap_or(false)
        {
            self.stale = true;
            return Err(io::Error::other(DISK_CONFLICT));
        }
        result
    }

    fn write_checked(&mut self, root: &Dir, workspace: &Path) -> io::Result<()> {
        // shortcut: a save that never ends, though its disk is back, stops the next ones of this
        // file until it is opened anew; which of two would be the last to land is not certain.
        if !self.landed() {
            return Err(reach::no_answer(workspace));
        }
        if !self.dirty() {
            return Ok(());
        }
        if self.read_only {
            return Err(io::Error::other(
                "This file was opened anyway: it is kept as it is on disk.",
            ));
        }
        let wanted = Arc::new(());
        let draft = Draft {
            base: self.base(),
            text: self.text.clone(),
            format: self.format,
            wanted: Arc::downgrade(&wanted),
        };
        let (tx, ended) = mpsc::channel();
        let root = root.try_clone()?;
        let done = reach::within(workspace, move || {
            let _ = tx.send(draft.write(&root));
        });
        if let Err(e) = done {
            self.writing = Some(Writing {
                ended,
                _wanted: wanted,
                typed: None,
            });
            return Err(e);
        }
        let written = ended.recv().map_err(io::Error::other)?;
        self.wrote(written?);
        Ok(())
    }

    fn wrote(&mut self, written: Written) {
        self.identity = Arc::new(written.identity);
        self.disk_format = written.format;
        self.saved = written.text;
        self.seen = None;
        self.stale = false;
    }

    /// The save that was not waited for wrote something else than the draft that is shown again.
    pub(super) fn typed(&mut self) {
        if let Some(writing) = self.writing.as_mut().filter(|w| w.typed.is_none()) {
            writing.typed = Some(self.text.clone());
        }
    }

    /// Takes in a save that was not waited for, if it ended by now. Whether none goes on any more.
    pub(crate) fn landed(&mut self) -> bool {
        let Some(writing) = &self.writing else {
            return true;
        };
        let ended = match writing.ended.try_recv() {
            Err(TryRecvError::Empty) => return false,
            // It was never begun.
            Err(TryRecvError::Disconnected) => None,
            Ok(ended) => ended.ok(),
        };
        let typed = self.writing.take().and_then(|writing| writing.typed);
        // One that failed leaves the edits as they are.
        if let Some(written) = ended {
            if typed.is_some_and(|typed| *typed == *self.text) {
                self.text = written.text.clone();
                self.format = written.format;
            }
            self.replaced.get_or_insert_with(|| self.identity.clone());
            self.wrote(written);
        }
        true
    }

    /// The file that a save replaced which was not waited for. Told once.
    pub(crate) fn take_replaced(&mut self) -> Option<Arc<FileIdentity>> {
        self.replaced.take()
    }
}

#[cfg(all(test, unix))]
mod tests;
