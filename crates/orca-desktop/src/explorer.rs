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
    pub preview: Option<Document>,
}

impl Explorer {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut explorer = Self {
            root: Dir::open_ambient_dir(path, cap_std::ambient_authority())?,
            directory: PathBuf::new(),
            entries: Vec::new(),
            truncated: false,
            preview: None,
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
        self.preview = None;
        Ok(())
    }

    pub fn preview(&mut self, path: PathBuf) -> io::Result<()> {
        let doc = Document::open(&self.root, path)?;
        self.preview = Some(doc);
        Ok(())
    }

    pub fn save(&mut self) -> io::Result<()> {
        if let Some(doc) = &mut self.preview {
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
        assert_eq!(explorer.preview.as_ref().unwrap().text, "Hi\n");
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
}
