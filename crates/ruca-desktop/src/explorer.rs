use crate::document::Document;
use cap_std::fs::Dir;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 512;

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

pub struct Explorer {
    root: Dir,
    /// The folders that are open in the tree, by path in the workspace. The workspace root
    /// is the empty path and is always open.
    folders: BTreeMap<PathBuf, Folder>,
    pub documents: Vec<Document>,
    pub active: usize,
}

impl Explorer {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut explorer = Self {
            root: Dir::open_ambient_dir(path, cap_std::ambient_authority())?,
            folders: BTreeMap::new(),
            documents: vec![],
            active: 0,
        };
        let root = explorer.read(Path::new(""))?;
        explorer.folders.insert(PathBuf::new(), root);
        Ok(explorer)
    }

    fn read(&self, directory: &Path) -> io::Result<Folder> {
        let mut items = if directory.as_os_str().is_empty() {
            self.root.entries()?
        } else {
            self.root.read_dir(directory)?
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
        Ok(Folder { entries, truncated })
    }

    /// Opens a folder in the tree, or closes it together with the folders open inside it.
    pub fn toggle(&mut self, directory: PathBuf) -> io::Result<()> {
        if directory.as_os_str().is_empty() {
            return Ok(());
        }
        if self.folders.contains_key(&directory) {
            self.folders.retain(|open, _| !open.starts_with(&directory));
        } else {
            let folder = self.read(&directory)?;
            self.folders.insert(directory, folder);
        }
        Ok(())
    }

    /// Reads every open folder again. A folder that is gone closes. A document without
    /// edits follows the disk; one whose file is gone stays as it was.
    pub fn refresh(&mut self) -> io::Result<()> {
        for doc in &mut self.documents {
            if !doc.dirty()
                && let Ok(fresh) = Document::open(&self.root, doc.path.clone())
            {
                *doc = fresh;
            }
        }
        let open: Vec<PathBuf> = self.folders.keys().cloned().collect();
        for directory in open {
            match self.read(&directory) {
                Ok(folder) => drop(self.folders.insert(directory, folder)),
                Err(_) if !directory.as_os_str().is_empty() => {
                    self.folders.remove(&directory);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// The tree as shown: each open folder's entries under it, folders first.
    pub fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        self.push_rows(Path::new(""), 0, &mut rows);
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

    /// Whether any open folder lists only part of its entries.
    pub fn truncated(&self) -> bool {
        self.folders.values().any(|folder| folder.truncated)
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
    fn file_tabs_retain_each_buffer_while_browsing_and_reopening() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("one"), "first")?;
        fs::create_dir(root.path().join("sub"))?;
        fs::write(root.path().join("sub/two"), "second")?;
        let mut e = Explorer::open(root.path())?;
        e.preview("one".into())?;
        e.documents[e.active].text.push('!');
        e.toggle("sub".into())?;
        let tree: Vec<(String, usize)> = e
            .rows()
            .iter()
            .map(|row| (row.path.display().to_string(), row.depth))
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
        e.save()?;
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
