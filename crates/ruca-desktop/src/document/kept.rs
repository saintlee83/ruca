//! The text of a document that is not saved, as it is kept for the next start, and how it opens
//! again.
pub(crate) use super::encoding::Format;
use super::{Document, FileIdentity, Text};
use cap_std::fs::Dir;
use std::{
    cell::Cell,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// The unsaved text of one file.
pub(crate) struct Kept {
    /// The file that holds it, and those of earlier texts that it takes the place of.
    pub name: String,
    pub replaces: Vec<String>,
    pub workspace: String,
    /// From the top of the workspace.
    pub path: String,
    pub format: Format,
    /// A digest of the file that the edits were made to. None if that was not the one on disk any
    /// more: such edits stay in conflict with whatever is there.
    pub base: Option<String>,
    pub written_ms: u64,
    pub text: Text,
}

impl Kept {
    /// All files that go with this text.
    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        self.replaces.iter().chain([&self.name])
    }
}

/// Tells whether a document is still as it was when it was kept.
#[derive(Clone, PartialEq)]
pub(crate) struct State {
    stamps: [u64; 2],
    formats: [Format; 2],
    stale: bool,
    path: PathBuf,
}

pub(super) fn id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The identity of no file: the workspace's folder. An open document is never a folder, so edits
/// with it are never written over anything before the banner is answered.
fn nobody(root: &Dir) -> io::Result<Arc<FileIdentity>> {
    let folder = root.try_clone()?.into_std_file();
    Ok(Arc::new(FileIdentity::from_file(folder)?))
}

impl Document {
    pub(crate) fn state(&self) -> State {
        State {
            stamps: [self.text.stamp(), self.saved.stamp()],
            formats: [self.format, self.disk_format],
            stale: self.stale,
            path: self.path.clone(),
        }
    }

    /// Whether nothing changed since it came back with this text.
    pub(crate) fn is_as(&self, kept: &Kept) -> bool {
        self.path.to_str() == Some(&kept.path)
            && self.text.stamp() == kept.text.stamp()
            && self.format == kept.format
    }

    /// The text on disk that the edits lead back to.
    pub(crate) fn saved(&self) -> &str {
        &self.saved
    }

    /// Its unsaved text, to be kept in the file called `name`. None if its path, or that of the
    /// workspace, is no Unicode text.
    pub(crate) fn keep(
        &self,
        workspace: &Path,
        name: String,
        replaces: Vec<String>,
    ) -> Option<Kept> {
        let base = self.disk_format.encode(&self.saved);
        Some(Kept {
            name,
            replaces,
            workspace: workspace.to_str()?.to_owned(),
            path: self.path.to_str()?.to_owned(),
            format: self.format,
            base: base.ok().filter(|_| !self.stale).map(|b| digest(&b)),
            written_ms: crate::sidebar::now_ms(),
            text: self.text.clone(),
        })
    }

    /// Opens kept text over what is on disk now. It counts as edits of that only if it was typed
    /// into exactly these bytes. Otherwise the banner asks, and nothing is written before.
    pub(crate) fn restored(
        found: io::Result<Self>,
        path: &Path,
        kept: &Arc<Kept>,
        root: &Dir,
    ) -> io::Result<Self> {
        let there = found.is_ok();
        let mut doc = match found {
            Ok(doc) => doc,
            // There is nothing to offer, or it can be there still: its disk does not answer, or
            // macOS refuses the folder.
            Err(e)
                if kept.text.is_empty()
                    || e.kind() == io::ErrorKind::TimedOut
                    || crate::refused_folder::is(&e) =>
            {
                return Err(e);
            }
            Err(_) => Self {
                path: path.to_owned(),
                real: None,
                text: "".into(),
                saved: "".into(),
                compared: Cell::new(([0; 2], true)),
                format: kept.format,
                disk_format: kept.format,
                identity: nobody(root)?,
                stale: true,
                read_only: false,
                seen: None,
                writing: None,
                replaced: None,
                id: id(),
                kept: None,
                undoes_to_disk: false,
                given_up: false,
            },
        };
        doc.text = kept.text.clone();
        doc.format = kept.format;
        if there && doc.dirty() {
            let disk = doc.disk_format.encode(&doc.saved)?;
            if kept.base.as_ref() != Some(&digest(&disk)) {
                doc.identity = nobody(root)?;
                doc.stale = true;
            }
            // From the version on disk, Redo would bring the text back without the question.
            doc.undoes_to_disk = !doc.stale;
        }
        doc.kept = Some(kept.clone());
        Ok(doc)
    }
}
