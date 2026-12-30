//! Only a native picker or drop supplies a path. The other possible
//! sources are an existing attachment selected from this conversation and
//! a long paste, whose text is kept here. Transcript strings never reach this loader.

use super::{Destination, Text};
use crate::{
    chat::{
        hidden,
        pictures::{self, media::local},
    },
    image_decode::Revision,
};
use cap_std::fs::Dir;
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        attachments::{CHUNK, MAX_BYTES, READ_CHUNK},
        files,
    },
};
use std::{
    borrow::Cow,
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub(super) const PASTED: &str = "Pasted text";
pub(super) const PASTED_FILE: &str = "Pasted text.txt";

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Source {
    Workspace(PathBuf),
    External(PathBuf),
    Stored {
        chat: Uuid,
        id: Uuid,
        name: String,
    },
    /// Orca's long paste, its hidden characters already taken out.
    Pasted {
        id: Uuid,
        text: Arc<str>,
    },
    /// A file of a message that came back into the composer.
    Kept {
        id: Uuid,
        name: String,
        bytes: Arc<[u8]>,
    },
}

#[derive(Clone)]
pub(super) enum Permission {
    Reference {
        token: String,
        stamp: Arc<Revision>,
    },
    Contents {
        text: Arc<str>,
        stamp: Option<Arc<Revision>>,
    },
    /// The chat keeps a copy, which the agent opens with its own tools.
    Copy {
        size: u64,
        stamp: Option<Arc<Revision>>,
    },
}

/// What the chat is to keep a copy of, agreed to by choosing it.
#[derive(Clone)]
pub(in crate::chat) struct Copy {
    source: Source,
    size: u64,
    stamp: Option<Arc<Revision>>,
}

impl Copy {
    /// Looks at the file only, also at one of the workspace, which is copied like any other.
    pub fn chosen(path: PathBuf, room: u64) -> io::Result<Self> {
        let source = Source::chosen(&path.join("no workspace"), path)?;
        let Permission::Copy { size, stamp } = source.copy(None, room)? else {
            return Err(refused());
        };
        Ok(Self {
            source,
            size,
            stamp,
        })
    }

    pub fn held(file: pictures::File) -> Self {
        Self {
            size: file.bytes.len() as u64,
            source: Source::Kept {
                id: Uuid::new_v4(),
                name: file.name,
                bytes: file.bytes,
            },
            stamp: None,
        }
    }

    pub fn name(&self) -> &str {
        self.source.name()
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn read(&self) -> io::Result<pictures::File> {
        self.source
            .copied(None, self.size, self.stamp.as_deref())
            .map_err(|e| io::Error::other(format!("{}: {e}", self.name())))
    }

    pub(super) fn agreed(self) -> (Source, Permission) {
        let Self {
            source,
            size,
            stamp,
        } = self;
        (source, Permission::Copy { size, stamp })
    }
}

/// Whether the disk takes `size` more bytes of files.
pub(super) fn fits(size: u64, room: u64) -> io::Result<()> {
    if size > room {
        return Err(io::Error::other(format!(
            "The disk is nearly full: {} is left for attachments. Free up disk space, or attach a smaller file.",
            files::size(room)
        )));
    }
    Ok(())
}

pub(super) struct Review {
    pub text: Text,
    pub stamp: Option<Arc<Revision>>,
}

pub(super) fn changed() -> io::Error {
    io::Error::other("An attached file changed. Review it again before sending.")
}

pub(super) fn refused() -> io::Error {
    io::Error::other("Choose a regular local file with a readable name.")
}

fn validate_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 255
        && !name.chars().any(char::is_control)
        && !name.contains(['\\', '/', ':'])
        && hidden::strip(name, None, None).1.is_none()
}

pub(in crate::chat) fn eligible(text: &str) -> bool {
    !text.is_empty() && text.len() <= CHUNK && !text.contains('\0') && !cleaned(text).0.is_empty()
}

/// A document's text as it is sent: without its hidden characters, and what went.
pub(super) fn cleaned(text: &str) -> (Cow<'_, str>, Option<hidden::Removal>) {
    match hidden::strip(text, None, None) {
        (clean, Some(removed)) => (clean.into(), Some(removed)),
        (_, None) => (text.into(), None),
    }
}

/// A path as a prompt names it, or none if it cannot be written there.
pub(in crate::chat) fn mention(path: &Path) -> Option<String> {
    let path = crate::slash_path(path);
    if path.len() > 2048 {
        return None;
    }
    if path
        .chars()
        .all(|ch| ch.is_alphanumeric() || "-_./".contains(ch))
    {
        Some(format!("@{path}"))
    } else if !path.contains('"') {
        Some(format!("@\"{path}\""))
    } else if !path.contains('\'') {
        Some(format!("@'{path}'"))
    } else {
        None
    }
}

impl Source {
    /// This step only classifies the user's selection. Opening the file
    /// needs a separate request to preview the contents or use a reference.
    pub fn chosen(workspace: &Path, path: PathBuf) -> io::Result<Self> {
        let raw = path.to_str().ok_or_else(refused)?;
        if raw.len() > 8192
            || raw.starts_with("//")
            || raw.starts_with(r"\\")
            || raw.contains("://")
            || raw.chars().any(char::is_control)
            || hidden::strip(raw, None, None).1.is_some()
            || path.components().any(|c| matches!(c, Component::ParentDir))
            || !path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(validate_name)
        {
            return Err(refused());
        }
        let relative = if path.is_absolute() {
            match path.strip_prefix(workspace) {
                Ok(path) => path,
                Err(_) => return Ok(Self::External(path)),
            }
        } else {
            &path
        };
        let mut clean = PathBuf::new();
        for part in relative.components() {
            match part {
                Component::CurDir => (),
                Component::Normal(name)
                    if !ruca_workspace::spelling::is_git(name)
                        && name.to_str().is_some_and(validate_name) =>
                {
                    clean.push(name)
                }
                _ => return Err(refused()),
            }
        }
        if clean.as_os_str().is_empty() {
            return Err(refused());
        }
        Ok(Self::Workspace(clean))
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Workspace(file) | Self::External(file) => {
                file.file_name().and_then(|s| s.to_str()).unwrap_or("file")
            }
            Self::Stored { name, .. } | Self::Kept { name, .. } => name,
            Self::Pasted { .. } => PASTED,
        }
    }

    /// Whether it is held here and belongs to the draft, wherever that goes.
    pub fn is_held(&self) -> bool {
        matches!(self, Self::Pasted { .. } | Self::Kept { .. })
    }

    pub fn token(&self) -> Option<String> {
        let Self::Workspace(path) = self else {
            return None;
        };
        mention(path)
    }

    /// The reference written into plain text: outside the workspace, the whole path.
    pub fn written(&self) -> io::Result<String> {
        match self {
            Self::Workspace(path) | Self::External(path) => mention(path),
            _ => None,
        }
        .ok_or_else(refused)
    }

    pub fn root(&self, destination: Destination<'_>) -> io::Result<Option<Dir>> {
        match self {
            Self::Workspace(_) => Ok(Some(destination.root()?)),
            _ => Ok(None),
        }
    }

    fn file<'a>(&'a self, root: Option<&Dir>) -> io::Result<(Dir, &'a Path)> {
        match self {
            Self::Workspace(file) => Ok((root.ok_or_else(refused)?.try_clone()?, file)),
            Self::External(file) => {
                let parent = file.parent().ok_or_else(refused)?;
                let dir = Dir::open_ambient_dir(parent, cap_std::ambient_authority())
                    .map_err(|_| refused())?;
                Ok((dir, Path::new(file.file_name().ok_or_else(refused)?)))
            }
            Self::Stored { .. } | Self::Pasted { .. } | Self::Kept { .. } => Err(refused()),
        }
    }

    fn inspect_reference(&self, root: &Dir) -> io::Result<Revision> {
        let Self::Workspace(path) = self else {
            return Err(refused());
        };
        // Verify only metadata and eligibility. No file contents are read.
        let stamp = Revision::read(root, path).ok_or_else(refused)?;
        local::regular(root, path).map_err(|_| refused())?;
        if Revision::read(root, path).as_ref() != Some(&stamp) {
            return Err(changed());
        }
        Ok(stamp)
    }

    pub fn reference(&self, root: &Dir) -> io::Result<Permission> {
        Ok(Permission::Reference {
            token: self.token().ok_or_else(refused)?,
            stamp: Arc::new(self.inspect_reference(root)?),
        })
    }

    /// Looks at the file only. It is read as the message is sent.
    pub fn copy(&self, root: Option<&Dir>, room: u64) -> io::Result<Permission> {
        let (dir, path) = self.file(root)?;
        let stamp = Revision::read(&dir, path).ok_or_else(refused)?;
        let file = local::regular(&dir, path).map_err(|_| refused())?;
        let size = file.metadata()?.len();
        if size > MAX_BYTES {
            return Err(io::Error::other("Choose files up to 50 MB."));
        }
        fits(size, room)?;
        Ok(Permission::Copy {
            size,
            stamp: Some(Arc::new(stamp)),
        })
    }

    /// The bytes that were agreed to, and never more than those.
    pub fn copied(
        &self,
        root: Option<&Dir>,
        size: u64,
        stamp: Option<&Revision>,
    ) -> io::Result<pictures::File> {
        let mut name = self.name();
        let bytes = if let Self::Kept { bytes, .. } = self {
            bytes.clone()
        } else if let Self::Pasted { text, .. } = self {
            name = PASTED_FILE;
            text.clone().into()
        } else {
            let changed = || {
                io::Error::other("An attached file changed. Attach the copy again before sending.")
            };
            let (dir, path) = self.file(root)?;
            let same = || Revision::read(&dir, path).as_ref() == stamp;
            if !same() {
                return Err(changed());
            }
            let bytes = local::read(&dir, path, size as usize).map_err(|_| changed())?;
            if bytes.len() as u64 != size || !same() {
                return Err(changed());
            }
            bytes.into()
        };
        Ok(pictures::File {
            name: files::name(name),
            bytes,
            existing: 0,
        })
    }

    pub fn preview(
        &self,
        sessions: &ruca_sessions::Store,
        current: Option<Uuid>,
        root: Option<&Dir>,
    ) -> io::Result<Vec<u8>> {
        match self {
            Self::Stored { chat, id, name } => {
                if Some(*chat) != current {
                    return Err(refused());
                }
                let (item, bytes) = sessions
                    .chats()?
                    .verified_attachment(*chat, *id, MAX_BYTES)?;
                if item.name != *name {
                    return Err(changed());
                }
                Ok(bytes)
            }
            Self::Pasted { text, .. } => Ok(text.as_bytes().to_vec()),
            Self::Kept { bytes, .. } => Ok(bytes.to_vec()),
            Self::External(_) | Self::Workspace(_) => {
                let (dir, path) = self.file(root)?;
                let before = Revision::read(&dir, path).ok_or_else(refused)?;
                let bytes = local::read(&dir, path, MAX_BYTES as usize).map_err(|_| refused())?;
                if bytes.len() as u64 > MAX_BYTES {
                    return Err(io::Error::other("Choose files up to 50 MB."));
                }
                if Revision::read(&dir, path).as_ref() != Some(&before) {
                    return Err(changed());
                }
                Ok(bytes)
            }
        }
    }

    pub fn review(
        &self,
        chats: &Chats,
        current: Option<Uuid>,
        root: Option<&Dir>,
    ) -> io::Result<Review> {
        let (bytes, stamp) = if let Self::Stored { chat, id, name } = self {
            if Some(*chat) != current {
                return Err(refused());
            }
            let (item, bytes) = chats.verified_attachment(*chat, *id, CHUNK as u64)?;
            if &item.name != name {
                return Err(changed());
            }
            (bytes, None)
        } else if let Self::Pasted { text, .. } = self {
            (text.as_bytes().to_vec(), None)
        } else {
            let (dir, path) = self.file(root)?;
            let initial = Revision::read(&dir, path).ok_or_else(refused)?;
            let bytes = local::read(&dir, path, READ_CHUNK).map_err(|_| refused())?;
            if Revision::read(&dir, path).as_ref() != Some(&initial) {
                return Err(changed());
            }
            (bytes, Some(Arc::new(initial)))
        };
        Ok(Review {
            text: Text::new(bytes, false)?,
            stamp,
        })
    }

    pub fn verify(
        &self,
        permission: &Permission,
        chats: &Chats,
        current: Option<Uuid>,
        root: Option<&Dir>,
    ) -> io::Result<()> {
        // What is held is its own copy: nothing on disk can have changed under it.
        if self.is_held() {
            return Ok(());
        }
        match permission {
            Permission::Reference { token, stamp } => {
                let version = self.inspect_reference(root.ok_or_else(refused)?)?;
                if self.token().as_ref() != Some(token) || version != **stamp {
                    return Err(io::Error::other(
                        "The workspace file changed. Refresh the reference before sending.",
                    ));
                }
            }
            // `copied` has done it.
            Permission::Copy { .. } => {}
            Permission::Contents { text, stamp } => {
                if let Some(expected) = stamp {
                    let (dir, file) = self.file(root)?;
                    if Revision::read(&dir, file).as_ref() != Some(expected.as_ref()) {
                        return Err(changed());
                    }
                }
                let read = self.review(chats, current, root).map_err(|_| changed())?;
                if &read.stamp != stamp
                    || read.text.partial
                    || cleaned(&read.text.body).0 != text.as_ref()
                {
                    return Err(changed());
                }
            }
        }
        Ok(())
    }

    pub fn approve(&self, body: &str, stamp: Option<Arc<Revision>>) -> io::Result<Permission> {
        if !validate_name(self.name()) || !eligible(body) {
            return Err(io::Error::other("Choose complete UTF-8 text up to 64 KiB."));
        }
        Ok(Permission::Contents {
            text: Arc::from(cleaned(body).0),
            stamp,
        })
    }
}
