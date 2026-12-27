use super::{Note, templates};
use crate::{
    document::{Document, FileIdentity},
    explorer::{Explorer, MAX_DOCUMENTS},
};
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use ruca_workspace::{file_import::publish::move_new, spelling};
use std::{
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

fn changed() -> io::Error {
    io::Error::other("The Markdown file changed on disk. Its contents have been kept.")
}

// A disposable name never aliases a preexisting file. A failed restore must leave
// the displaced entry recoverable, so never recursively delete the staging folder.
fn staged<T>(root: &Dir, work: impl FnOnce(&Dir) -> io::Result<T>) -> io::Result<T> {
    let name = format!(".ruca-markdown-{}", ruca_sessions::Uuid::new_v4());
    #[cfg(unix)]
    {
        use cap_std::fs::{DirBuilder, DirBuilderExt};
        root.create_dir_with(&name, DirBuilder::new().mode(0o700))?;
    }
    #[cfg(windows)]
    root.create_dir(&name)?;
    let result = root.open_dir_nofollow(&name).and_then(|dir| work(&dir));
    if root.remove_dir(&name).is_err()
        && let Err(error) = &result
    {
        return Err(io::Error::other(format!(
            "{error} Check {name} in this workspace for the preserved file."
        )));
    }
    result
}

fn file(dir: &Dir, name: &str, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(create)
        .create_new(create)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::{
            Foundation::{GENERIC_READ, GENERIC_WRITE},
            Storage::FileSystem::{DELETE, FILE_SHARE_DELETE, FILE_SHARE_READ},
        };
        options
            .access_mode(GENERIC_READ | DELETE | if create { GENERIC_WRITE } else { 0 })
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    }
    let file = dir.open_with(name, &options)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(changed());
    }
    Ok(file)
}

fn identity(file: &File) -> io::Result<FileIdentity> {
    FileIdentity::from_file(file.try_clone()?.into_std())
}

fn verify(dir: &Dir, name: &str, expected: &FileIdentity) -> io::Result<()> {
    let file = file(dir, name, false)?;
    if identity(&file)? != *expected {
        return Err(changed());
    }
    Ok(())
}

/// Create exclusively. A template is fully written before it becomes visible.
fn publish(root: &Dir, name: &str, content: Option<&str>) -> io::Result<FileIdentity> {
    let Some(text) = content else {
        return identity(&file(root, name, true)?);
    };
    staged(root, |stage| {
        let mut new = file(stage, name, true)?;
        new.write_all(text.as_bytes())?;
        new.sync_all()?;
        let pin = new.into_std();
        if let Err(error) = move_new(&pin, stage, name, root, name) {
            let expected = FileIdentity::from_file(pin)?;
            verify(stage, name, &expected)?;
            if crate::document::read_file(stage, Path::new(name), text.len())? != text.as_bytes() {
                return Err(changed());
            }
            stage.remove_file(name)?;
            return Err(error);
        }
        // NTFS can transfer a former destination's creation time during publication.
        FileIdentity::from_file(pin)
    })
}

pub(super) fn create(
    explorer: &mut Explorer,
    template: Option<&Path>,
) -> io::Result<(PathBuf, Note)> {
    if explorer.documents.len() >= MAX_DOCUMENTS {
        return Err(io::Error::other(
            "Close an editor tab before opening another file.",
        ));
    }
    let root = &explorer.root;
    let text = template
        .map(|path| templates::read(root, path))
        .transpose()?;
    let now = jiff::Zoned::now();
    for n in 1..=100 {
        let name = if n == 1 {
            "untitled.md".to_owned()
        } else {
            format!("untitled-{n}.md")
        };
        let path = PathBuf::from(&name);
        if explorer.documents.iter().any(|d| d.path == path) || root.symlink_metadata(&path).is_ok()
        {
            continue;
        }
        let content = text
            .as_ref()
            .map(|text| templates::render(text, &name, &now))
            .transpose()?;
        let expected = match publish(root, &name, content.as_deref()) {
            Ok(id) => id,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let doc = Document::open(root, path.clone())?;
        if *doc.identity != expected {
            return Err(changed());
        }
        let pristine = if text.is_none() && doc.text.is_empty() {
            root.symlink_metadata(&path)?.modified().ok()
        } else {
            None
        };
        let note = Note {
            identity: doc.identity.clone(),
            pristine,
        };
        explorer.documents.push(doc);
        explorer.active = explorer.documents.len() - 1;
        explorer.reveal(&path);
        return Ok((path, note));
    }
    Err(io::Error::other(
        "No free Markdown name from untitled.md through untitled-100.md.",
    ))
}

/// Only the original empty placeholder qualifies. Recheck after an exclusive
/// move so a replacement racing the first check cannot be unlinked by name.
pub(super) fn remove_blank(root: &Dir, path: &Path, note: &Note) -> io::Result<bool> {
    let Some(modified) = note.pristine else {
        return Ok(false);
    };
    let name = path.to_str().ok_or_else(changed)?;
    let pin = file(root, name, false)?;
    if identity(&pin)? != *note.identity {
        return Err(changed());
    }
    let pin = pin.into_std();
    pin.try_lock().map_err(io::Error::from)?;
    let check = |dir: &Dir, handle: &std::fs::File| {
        verify(dir, name, &note.identity)?;
        let meta = cap_std::fs::Metadata::from_file(handle)?;
        if meta.nlink() != 1 || meta.len() != 0 || meta.modified()? != modified {
            return Err(changed());
        }
        Ok(())
    };
    check(root, &pin)?;
    staged(root, move |stage| {
        move_new(&pin, root, name, stage, name)?;
        if let Err(error) = check(stage, &pin).and_then(|()| stage.remove_file(name)) {
            move_new(&pin, stage, name, root, name)?;
            return Err(error);
        }
        Ok(true)
    })
}

/// Resolve every folder below the open workspace without traversing links.
pub(super) fn destination(
    root: &Dir,
    workspace: &Path,
    folder: &str,
    name: &str,
) -> io::Result<(Dir, PathBuf)> {
    let name = name.trim();
    let stem = name.strip_suffix(".md").unwrap_or(name).trim();
    if matches!(stem, "" | "." | "..") || stem.contains(['/', '\\', ':', '\0']) {
        return Err(io::Error::other(
            "Enter a file name without path separators.",
        ));
    }
    let outside = || io::Error::other("Choose a folder inside the current workspace.");
    let folder = Path::new(folder.trim());
    if folder.as_os_str().is_empty() {
        return Err(outside());
    }
    let relative = if folder.is_absolute() {
        &spelling::within(workspace, folder).ok_or_else(outside)?
    } else {
        folder
    };
    let mut dir = root.try_clone()?;
    let mut path = PathBuf::new();
    for part in relative.components() {
        let part = match part {
            Component::CurDir => continue,
            Component::Normal(name) if !name.eq_ignore_ascii_case(".git") => name,
            _ => return Err(outside()),
        };
        path.push(part);
    }
    for part in path.iter() {
        dir = match dir.open_dir_nofollow(part) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                dir.create_dir(part)?;
                dir.open_dir_nofollow(part)?
            }
            result => result?,
        };
    }
    Ok((dir, path.join(format!("{stem}.md"))))
}

pub(super) fn rename(
    root: &Dir,
    doc: &Document,
    dest: &Dir,
    name: &str,
) -> io::Result<FileIdentity> {
    let old = doc.path.to_str().ok_or_else(changed)?;
    let source = file(root, old, false)?;
    if identity(&source)? != *doc.identity || doc.changed_on_disk(root) {
        return Err(changed());
    }
    let pin = source.into_std();
    move_new(&pin, root, old, dest, name)?;
    let installed = FileIdentity::from_file(pin)?;
    verify(dest, name, &installed).map_err(|_| {
        io::Error::other(format!(
            "The file moved but its identity changed. Check {old} and {name} before editing again."
        ))
    })?;
    Ok(installed)
}
