use crate::document::Document;
use cap_std::fs::Dir;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 512;

pub struct Entry {
    pub name: OsString,
    pub is_dir: bool,
    pub can_open: bool,
}

pub struct Explorer {
    root: Dir,
    pub directory: PathBuf,
    pub entries: Vec<Entry>,
    pub truncated: bool,
    pub documents: Vec<Document>,
    pub active: usize,
}

impl Explorer {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut explorer = Self {
            root: Dir::open_ambient_dir(path, cap_std::ambient_authority())?,
            directory: PathBuf::new(),
            entries: Vec::new(),
            truncated: false,
            documents: vec![],
            active: 0,
        };
        explorer.list(PathBuf::new())?;
        Ok(explorer)
    }

    pub fn list(&mut self, directory: PathBuf) -> io::Result<()> {
        let mut items = if directory.as_os_str().is_empty() {
            self.root.entries()?
        } else {
            self.root.read_dir(&directory)?
        };
        let mut entries = Vec::new();
        for item in items.by_ref().take(MAX_ENTRIES) {
            let item = item?;
            let kind = item.file_type()?;
            entries.push(Entry {
                name: item.file_name(),
                is_dir: kind.is_dir(),
                can_open: kind.is_dir() || kind.is_file(),
            });
        }
        let truncated = items.next().transpose()?.is_some();
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
        self.directory = directory;
        self.entries = entries;
        self.truncated = truncated;
        Ok(())
    }

    pub fn preview(&mut self, path: PathBuf) -> io::Result<()> {
        if let Some(i) = self.documents.iter().position(|d| d.path == path) {
            self.active = i;
            return Ok(());
        }
        if self.documents.len() >= 64 {
            return Err(io::Error::other(
                "Close an editor tab before opening another file.",
            ));
        }
        let doc = Document::open(&self.root, path)?;
        self.documents.push(doc);
        self.active = self.documents.len() - 1;
        Ok(())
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
        self.documents.remove(index);
        if index < self.active || self.active == self.documents.len() {
            self.active = self.active.saturating_sub(1);
        }
        true
    }

    pub fn reload(&mut self) -> io::Result<()> {
        if let Some(doc) = self.documents.get_mut(self.active) {
            *doc = Document::open(&self.root, doc.path.clone())?;
        }
        Ok(())
    }

    pub fn save(&mut self) -> io::Result<()> {
        if let Some(doc) = self.documents.get_mut(self.active) {
            doc.save(&self.root)?;
        }
        Ok(())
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
        let mut explorer = Explorer::open(&root)?;
        explorer.preview("readme".into())?;
        assert_eq!(explorer.documents[explorer.active].text, "Hi\n");
        assert!(explorer.preview("../outside".into()).is_err());
        assert!(explorer.list("..".into()).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.path(), root.join("outside-link"))?;
            assert!(explorer.list("outside-link".into()).is_err());
            assert!(explorer.preview("outside-link/outside".into()).is_err());
        }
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
        e.list("sub".into())?;
        e.preview("sub/two".into())?;
        e.documents[e.active].text.push('?');
        e.preview("one".into())?;
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.documents[e.active].text, "first!");
        e.save()?;
        e.close_active();
        assert_eq!(e.documents[e.active].text, "second?");
        assert_eq!(fs::read_to_string(root.path().join("sub/two"))?, "second");
        Ok(())
    }
}
