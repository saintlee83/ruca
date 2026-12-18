//! The watcher coalesces all workspace activity into one notification. Check
//! only files shown as pictures, without reading or hashing their bytes again.
use cap_std::{fs::Dir, time::SystemTime};
use std::path::{Path, PathBuf};

#[derive(PartialEq)]
pub(crate) struct Revision {
    bytes: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    // Detect atomic replacements and writes that preserve the mtime.
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Revision {
    pub(crate) fn read(root: &Dir, path: &Path) -> Option<Self> {
        let meta = root.symlink_metadata(path).ok()?;
        meta.is_file().then(|| Self {
            bytes: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            identity: {
                use cap_std::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            },
        })
    }
}

pub(crate) struct Link {
    pub path: PathBuf,
    pub revision: Option<Revision>,
    pub seen: u64,
}

impl crate::Desktop {
    pub(crate) fn refresh_pictures(&mut self, ctx: &crate::egui::Context) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return;
        };
        self.pictures.retain(|key, picture| {
            key.strip_prefix(workspace)
                .is_ok_and(|path| picture.revision == Revision::read(&explorer.root, path))
        });
        self.md_images.retain(|uri, link| {
            let same = link.revision == Revision::read(&explorer.root, &link.path);
            if !same {
                ctx.forget_image(uri);
            }
            same
        });
    }
}
