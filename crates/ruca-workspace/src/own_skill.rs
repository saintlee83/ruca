//! Ruca's own skill, which tells an agent about the `ruca` command: what a skills folder has under
//! its name, and writing it there or taking it away, only as the user was shown it. The file ends
//! with a checksum of itself, so one that Ruca wrote is known from one that somebody changed, also
//! after an update of Ruca and without a record elsewhere.
use crate::{
    invalid,
    skill_copy::{self, Contents, Place},
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

/// The name of its folder.
pub const NAME: &str = "ruca-cli";
const DOC: &str = "SKILL.md";
const MARK: &str = "\n<!-- Written by Ruca, which renews this file only while it is unchanged. ";
const MAX: u64 = 1024 * 1024;

/// What it says, with the line ends of Unix also from a checkout on Windows.
pub fn text() -> String {
    include_str!("own_skill/SKILL.md").replace("\r\n", "\n")
}

fn marked(text: &str) -> String {
    format!("{text}{MARK}{:x} -->\n", Sha256::digest(text))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Missing,
    Current,
    /// As another version of Ruca wrote it.
    Older,
    /// Ruca wrote it, and somebody changed it since.
    Changed,
    /// Not from Ruca.
    Foreign,
    /// The folder or the file in it is a link, which is not followed.
    Link,
}

/// What a skills folder has under the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The skill's folder, with links on the way to it resolved.
    pub folder: PathBuf,
    pub held: Held,
    /// The bytes of its SKILL.md.
    doc: Option<Vec<u8>>,
}

impl Found {
    /// Whether there is a SKILL.md that would be lost.
    pub fn has_doc(&self) -> bool {
        self.doc.is_some()
    }
}

fn held(doc: &[u8]) -> Held {
    // Git can have given it the line ends of Windows.
    let Ok(doc) = std::str::from_utf8(doc).map(|doc| doc.replace("\r\n", "\n")) else {
        return Held::Foreign;
    };
    match doc.rsplit_once(MARK) {
        None => Held::Foreign,
        Some(_) if doc == marked(&text()) => Held::Current,
        Some((text, _)) if doc == marked(text) => Held::Older,
        Some(_) => Held::Changed,
    }
}

/// What `place` has now.
pub fn look(place: &Place) -> io::Result<Found> {
    let folder = place.destination(NAME.as_ref())?;
    let found = |held, doc| Found {
        folder: folder.clone(),
        held,
        doc,
    };
    match folder.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(found(Held::Missing, None)),
        // Also a junction of Windows.
        Ok(meta) if meta.is_symlink() => return Ok(found(Held::Link, None)),
        Ok(meta) if !meta.is_dir() => {
            let file = folder.display();
            return Err(invalid(format!("{file} is a file, not a folder.")));
        }
        other => other?,
    };
    match folder.join(DOC).symlink_metadata() {
        Ok(meta) if meta.is_symlink() => return Ok(found(Held::Link, None)),
        Ok(meta) if !meta.is_file() => {
            let doc = folder.join(DOC);
            return Err(invalid(format!("{} is not a file.", doc.display())));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Finder leaves its settings in a folder that is empty otherwise.
            let empty = folder.read_dir()?.all(|entry| {
                entry.is_ok_and(|entry| entry.file_name().as_encoded_bytes() == b".DS_Store")
            });
            let held = if empty { Held::Missing } else { Held::Foreign };
            return Ok(found(held, None));
        }
        Err(e) => return Err(e),
    }
    let mut data = vec![];
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let file = open(&folder)?.open_with(DOC, &options)?;
    file.take(MAX + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX {
        let doc = folder.join(DOC);
        return Err(invalid(format!(
            "{} is over {} MB, too large for a skill.",
            doc.display(),
            MAX >> 20
        )));
    }
    Ok(found(held(&data), Some(data)))
}

/// The skill's folder itself, and not where a link of that name leads.
fn open(folder: &Path) -> io::Result<Dir> {
    root(folder)?.open_dir_nofollow(NAME)
}

/// The skills folder that `folder` is in.
fn root(folder: &Path) -> io::Result<Dir> {
    let root = folder.parent().unwrap_or(folder);
    Dir::open_ambient_dir(root, ambient_authority())
}

fn changed() -> io::Error {
    invalid("It has changed in the meantime. Look at it and try again.")
}

/// Refuses when `place` is no longer as the user saw it.
fn unchanged(place: &Place, seen: &Found) -> io::Result<()> {
    if look(place)? != *seen {
        return Err(changed());
    }
    if seen.held == Held::Link {
        return Err(invalid("It is a link, and Ruca follows none."));
    }
    Ok(())
}

/// Writes the skill of this version, in place of the SKILL.md that the user was shown as `seen`.
/// Other files in its folder stay.
pub fn write(place: &Place, seen: &Found) -> io::Result<()> {
    unchanged(place, seen)?;
    let text = marked(&text());
    if !seen.folder.try_exists()? {
        let saved = skill_copy::save(&Contents::of_doc(text.into()), &seen.folder);
        return saved.map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => changed(),
            _ => e,
        });
    }
    let (root, dir) = (root(&seen.folder)?, open(&seen.folder)?);
    let scratch = format!(".{NAME}-{}", uuid::Uuid::new_v4());
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let written = root
        .open_with(&scratch, &options)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        // Once more, as late as can be: somebody can write there too.
        .and_then(|()| unchanged(place, seen))
        .and_then(|()| root.rename(&scratch, &dir, DOC));
    if written.is_err() {
        let _ = root.remove_file(&scratch);
    }
    written
}

/// Deletes the SKILL.md that Ruca wrote and the user was shown as `seen`, and its folder if that is
/// empty then and can be deleted. Tells whether the folder is gone.
pub fn remove(place: &Place, seen: &Found) -> io::Result<bool> {
    unchanged(place, seen)?;
    if !matches!(seen.held, Held::Current | Held::Older | Held::Changed) {
        return Err(invalid("Ruca did not write it."));
    }
    let root = root(&seen.folder)?;
    let dir = root.open_dir_nofollow(NAME)?;
    dir.remove_file(DOC)?;
    // Windows removes no folder that is open.
    drop(dir);
    Ok(root.remove_dir(NAME).is_ok())
}

#[cfg(test)]
mod tests;
