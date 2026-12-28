//! The watcher coalesces all workspace activity into one notification. Check
//! only files shown as pictures, without reading or hashing their bytes again.
use crate::terminal::LinkWorkspace;
use cap_std::{
    fs::{Dir, Metadata},
    time::SystemTime,
};
use eframe::egui;
use ruca_workspace::reach;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long a file in a preview is not asked for again. A change on disk is told later than this.
const REST: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 250 });
/// The same for one that was waited for in vain.
const LONG_REST: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq)]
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
        meta.is_file().then(|| Self::of(&meta))
    }

    /// Whether a file of the workspace is in another state than `was` by now, for the window's
    /// thread. One whose disk does not answer is taken to be as it was.
    pub(crate) fn outdated(
        ctx: &egui::Context,
        files: LinkWorkspace<'_>,
        path: &Path,
        was: Option<&Self>,
    ) -> std::io::Result<bool> {
        // A preview asks in each frame, and each time takes a thread.
        let id = egui::Id::new(("outdated", path));
        let next = ctx.data(|d| d.get_temp::<Instant>(id));
        if next.is_some_and(|next| Instant::now() < next) {
            return Ok(false);
        }
        let (root, path) = (files.root.try_clone()?, path.to_owned());
        let now = reach::within(files.path, move || Self::read(&root, &path));
        let rest = if now.is_ok() { REST } else { LONG_REST };
        ctx.data_mut(|d| d.insert_temp(id, Instant::now() + rest));
        Ok(now.is_ok_and(|now| now.as_ref() != was))
    }

    pub(crate) fn of(meta: &Metadata) -> Self {
        Self {
            bytes: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            identity: {
                use cap_std::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            },
        }
    }
}

pub(crate) struct Link {
    pub path: PathBuf,
    /// None if it could not be read, as if there was no file: once there is one that can be
    /// looked at, it is read again.
    pub revision: Option<Revision>,
    pub seen: u64,
}

impl crate::Desktop {
    pub(crate) fn refresh_pictures(&mut self, ctx: &crate::egui::Context) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return;
        };
        self.pictures.retain(|key, _| key.starts_with(workspace));
        let pictures = self.pictures.keys();
        let shown = pictures.filter_map(|key| key.strip_prefix(workspace).ok());
        let shown = shown.chain(self.md_images.values().map(|link| &*link.path));
        // While the disk does not answer they stay as they are.
        let Some(now) = explorer.revisions(shown) else {
            return;
        };
        let same = |path: &Path, was: Option<Revision>| now.get(path) == Some(&was);
        self.pictures.retain(|key, picture| {
            key.strip_prefix(workspace)
                .is_ok_and(|path| same(path, picture.revision))
        });
        self.md_images.retain(|uri, link| {
            let same = same(&link.path, link.revision);
            if !same {
                ctx.forget_image(uri);
            }
            same
        });
    }
}
