//! The queue and scheduled turns own their copies only after SQLite
//! commits. Until then, track only files newly created by this attempt.
use super::{Attached, db_err, invalid};
use crate::{
    control::{file_id, open_directory},
    private,
};
use ring::digest::{self, SHA256};
use rusqlite::Transaction;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

struct Folder {
    path: PathBuf,
    handle: File,
    new: bool,
}

impl Folder {
    fn check(&self) -> io::Result<()> {
        private::existing_directory(&self.path)?;
        if file_id(&open_directory(&self.path)?)? != file_id(&self.handle)? {
            return Err(invalid("The attachment folder has changed."));
        }
        Ok(())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // An empty directory with an upload ID would look like an abandoned
        // message to the regular housekeeping pass.
        if self.new && self.check().is_ok() {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

pub(in crate::chat) struct Staged {
    pub file: Attached,
    temp: tempfile::NamedTempFile,
    folder: Folder,
    hash: digest::Digest,
    len: u64,
}

impl Staged {
    pub(super) fn new(file: Attached, place: PathBuf, new: bool, bytes: &[u8]) -> io::Result<Self> {
        let folder = Folder {
            handle: open_directory(&place)?,
            path: place,
            new,
        };
        let mut temp = tempfile::NamedTempFile::new_in(&folder.path)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        Ok(Self {
            file,
            temp,
            folder,
            hash: digest::digest(&SHA256, bytes),
            len: bytes.len() as u64,
        })
    }

    /// Explicit local CLI action to regenerate a stored copy from its original.
    pub(super) fn restore_local(self) -> io::Result<Attached> {
        self.folder.check()?;
        self.temp.persist(self.folder.path.join(&self.file.name))?;
        Ok(self.file)
    }
}

fn exact(path: &Path, len: u64, hash: &digest::Digest) -> io::Result<File> {
    let mut file = private::ownership_file(path, false)?;
    let conflict = || invalid("This attachment copy changed. The existing file was left in place.");
    if file.metadata()?.len() != len {
        return Err(conflict());
    }
    let mut digest = digest::Context::new(&SHA256);
    let mut buf = [0; 16 * 1024];
    let mut read = (&mut file).take(len + 1);
    loop {
        let n = read.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    if digest.finish().as_ref() != hash.as_ref() {
        return Err(conflict());
    }
    Ok(file)
}

struct Created {
    target: PathBuf,
    handle: File,
    folder: Folder,
    len: u64,
    hash: digest::Digest,
}

impl Created {
    fn rollback(self) -> io::Result<()> {
        self.folder.check()?;
        let found = exact(&self.target, self.len, &self.hash)?;
        if file_id(&found)? == file_id(&self.handle)? {
            fs::remove_file(&self.target)?;
        }
        Ok(())
    }
}

#[must_use = "Keep the guard until the enclosing transaction commits"]
#[derive(Default)]
pub(in crate::chat) struct Publication(Vec<Created>);

impl Publication {
    pub(in crate::chat) fn publish(staged: Vec<Staged>) -> io::Result<Self> {
        let mut placed = Self::default();
        for Staged {
            file,
            temp,
            folder,
            hash,
            len,
        } in staged
        {
            folder.check()?;
            let target = folder.path.join(file.name);
            match temp.persist_noclobber(&target) {
                Ok(handle) => placed.0.push(Created {
                    target,
                    handle,
                    folder,
                    len,
                    hash,
                }),
                // A second prompt may reuse the same committed upload. Never
                // claim an existing file for cleanup or overwrite user edits.
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                    exact(&target, len, &hash)?;
                }
                Err(e) => return Err(e.error),
            }
        }
        Ok(placed)
    }

    pub(in crate::chat) fn commit(self, tx: Transaction<'_>) -> io::Result<()> {
        tx.commit().map_err(db_err)?;
        self.keep();
        Ok(())
    }

    pub(super) fn keep(mut self) {
        for file in &mut self.0 {
            file.folder.new = false;
        }
        self.0.clear();
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        for file in self.0.drain(..).rev() {
            let _ = file.rollback();
        }
    }
}

#[cfg(test)]
mod tests;
