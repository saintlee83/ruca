//! Hold the file and folder the picker returned until the PDF is complete.
//! A name that was free must still be free. A replacement needs the same
//! unchanged regular file throughout rendering.
use same_file::Handle;
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(PartialEq, Eq)]
struct Existing {
    handle: Handle,
    length: u64,
    modified: SystemTime,
}

fn changed() -> io::Error {
    io::Error::other("The destination changed during export. Choose the PDF file again.")
}

fn existing(to: &Path) -> io::Result<Option<Existing>> {
    match fs::symlink_metadata(to) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(info) if !info.is_file() => {
            return Err(io::Error::other("Choose a regular destination file."));
        }
        Ok(_) => {}
    }
    let handle = Handle::from_path(to)?;
    let info = handle.as_file().metadata()?;
    if !info.is_file() {
        return Err(changed());
    }
    Ok(Some(Existing {
        handle,
        length: info.len(),
        modified: info.modified()?,
    }))
}

pub(super) struct Target {
    path: PathBuf,
    parent: Handle,
    previous: Option<Existing>,
}

impl Target {
    pub fn capture(path: &Path, source: &Path) -> io::Result<Self> {
        let folder = path.parent().ok_or_else(changed)?;
        let parent = Handle::from_path(folder)?;
        let previous = existing(path)?;
        if let Some(file) = &previous
            && source.try_exists()?
            && Handle::from_path(source)? == file.handle
        {
            return Err(io::Error::other(
                "Choose a file separate from the Markdown source.",
            ));
        }
        Ok(Self {
            path: path.to_owned(),
            parent,
            previous,
        })
    }

    pub fn folder(&self) -> &Path {
        self.path.parent().expect("a checked PDF destination")
    }

    pub fn publish(&mut self, temp: tempfile::TempPath) -> io::Result<()> {
        // A successful printer callback alone cannot guarantee a complete
        // file, especially if the volume ran out of space while printing.
        let mut file = fs::File::open(&temp)?;
        let mut start = [0; 5];
        file.read_exact(&mut start)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(1024)))?;
        let mut tail = Vec::new();
        file.take(1024).read_to_end(&mut tail)?;
        if &start != b"%PDF-" || !tail.windows(5).any(|bytes| bytes == b"%%EOF") {
            return Err(io::Error::other(
                "The PDF writer produced an incomplete file.",
            ));
        }
        if Handle::from_path(self.folder())? != self.parent
            || existing(&self.path)? != self.previous
        {
            return Err(changed());
        }
        // Keep the original handle for the whole comparison. Windows can
        // refuse to replace an open destination, even on this same volume.
        let replace = self.previous.take().is_some();
        let saved = if replace {
            temp.persist(&self.path)
        } else {
            temp.persist_noclobber(&self.path)
        };
        saved.map_err(|error| error.error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_export_does_not_overwrite_a_file_that_arrived_or_changed_during_rendering()
    -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("report.pdf");
        let source = dir.path().join("report.md");
        let staged = |data: &[u8]| -> io::Result<_> {
            let file = tempfile::NamedTempFile::new_in(dir.path())?.into_temp_path();
            fs::write(&file, data)?;
            Ok(file)
        };
        let complete = b"%PDF-1.7\n%%EOF\n";
        let mut empty = Target::capture(&path, &source)?;
        fs::write(&path, b"another file")?;
        assert!(empty.publish(staged(complete)?).is_err());
        let mut before = Target::capture(&path, &source)?;
        fs::write(&path, b"changed")?;
        assert!(before.publish(staged(complete)?).is_err());
        drop(before);
        let mut held = Target::capture(&path, &source)?;
        // Deleting an open file can reserve its name on Windows. Move it
        // aside to model another editor replacing it while rendering.
        let moved = dir.path().join("previous.pdf");
        fs::rename(&path, &moved)?;
        fs::write(&path, b"updated")?;
        assert!(held.publish(staged(complete)?).is_err());
        drop(held);
        assert_eq!(fs::read(&moved)?, b"changed");
        let mut ready = Target::capture(&path, &source)?;
        assert!(ready.publish(staged(b"%PDF-1.7\nbroken")?).is_err());
        assert_eq!(fs::read(&path)?, b"updated");
        ready.publish(staged(complete)?)?;
        assert_eq!(fs::read(&path)?, complete);
        let fresh = dir.path().join("second.pdf");
        Target::capture(&fresh, &source)?.publish(staged(complete)?)?;
        assert_eq!(fs::read(fresh)?, complete);
        Ok(())
    }
}
