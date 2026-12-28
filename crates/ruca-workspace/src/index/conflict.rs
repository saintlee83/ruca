//! Resolve a single unmerged Git index entry from the current worktree or as a deletion.
use super::{activity, checkout, git, local_files, reader};
use crate::{
    Store, invalid,
    spelling::{self, AS_NAMED},
};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::Dir;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsStr,
    fs::File,
    io,
    path::Path,
};
use tempfile::TempPath;

pub mod markers;
use markers::Left;

#[derive(Clone, Copy, PartialEq)]
pub enum Resolution {
    MarkResolved,
    KeepFile,
    KeepDeletion,
}

impl Resolution {
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "mark_resolved" => Some(Self::MarkResolved),
            "keep_file" => Some(Self::KeepFile),
            "keep_deletion" => Some(Self::KeepDeletion),
            _ => None,
        }
    }
    pub fn allowed_for(self, xy: &str, present: bool) -> bool {
        match xy {
            "DD" => self == Resolution::KeepDeletion,
            "DU" | "UD" => {
                self == Resolution::KeepDeletion || present && self == Resolution::KeepFile
            }
            "AU" | "UA" if !present => self == Resolution::KeepDeletion,
            "UU" | "AA" | "AU" | "UA" => present && self == Resolution::MarkResolved,
            _ => false,
        }
    }
}

/// What Git has of a path it could not merge.
#[derive(Clone, Debug, PartialEq)]
pub struct Unmerged {
    /// The two letters `git status` gives it, such as `UU` or `UD`.
    pub code: &'static str,
    /// A side of it is a submodule's commit.
    pub submodule: bool,
    /// The objects of the base and the two sides, as far as there are any.
    objects: Vec<String>,
}

impl Unmerged {
    /// Those of `lines`, given without their ends, that the base or a side has in its own text,
    /// and how often at most. Git did not write them there to mark a conflict.
    pub fn own<'a>(
        &self,
        worktree: &Path,
        lines: &HashSet<&'a [u8]>,
    ) -> io::Result<HashMap<&'a [u8], usize>> {
        let mut own = HashMap::new();
        for object in self.objects.iter().filter(|_| !lines.is_empty()) {
            let text = git::checked(
                checkout(worktree)?
                    .args(["cat-file", "blob", object])
                    .output()?,
            )?;
            let has = text.split(|byte| *byte == b'\n').map(markers::bare);
            for (line, times) in times(has.filter_map(|line| lines.get(line).copied())) {
                let most = own.entry(line).or_default();
                *most = times.max(*most);
            }
        }
        Ok(own)
    }
}

/// How often each of these lines is among them.
pub fn times<'a>(lines: impl Iterator<Item = &'a [u8]>) -> HashMap<&'a [u8], usize> {
    let mut times = HashMap::new();
    lines.for_each(|line| *times.entry(line).or_default() += 1);
    times
}

/// How long Git makes the markers of a conflict in this file. Those of a renamed one can be
/// longer.
pub fn marker_size(worktree: &Path, path: &str) -> io::Result<usize> {
    let listed = git::checked(
        reader(worktree)?
            .args(["check-attr", "-z", "conflict-marker-size", "--", path])
            .output()?,
    )?;
    let value = listed.split(|byte| *byte == 0).nth(2);
    let size = value.and_then(|value| std::str::from_utf8(value).ok()?.parse().ok());
    Ok(size.filter(|size| *size > 0).unwrap_or(7))
}

/// The paths of a worktree that are still unmerged. They come from the index alone, so this
/// is quick in a large checkout and complete however much else changed.
pub fn unmerged(worktree: &Path) -> io::Result<BTreeMap<String, Unmerged>> {
    // By which of the base (1), our side (2) and their side (4) the index holds.
    const CODES: [&str; 8] = ["", "DD", "AU", "UD", "UA", "DU", "AA", "UU"];
    let listed = git::checked(
        reader(worktree)?
            .args(["ls-files", "--unmerged", "-z"])
            .output()?,
    )?;
    let mut sides: BTreeMap<String, (usize, bool, Vec<String>)> = BTreeMap::new();
    // Each record is `<mode> <object> <stage>\t<path>`.
    for record in listed.split(|byte| *byte == 0) {
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let (entry, path) = (&record[..tab], &record[tab + 1..]);
        let side = match entry.last() {
            Some(b'1') => 1,
            Some(b'2') => 2,
            Some(b'3') => 4,
            _ => continue,
        };
        let path = String::from_utf8_lossy(path).into_owned();
        let found = sides.entry(path).or_default();
        found.0 |= side;
        found.1 |= entry.starts_with(b"160000 ");
        let object = entry.split(|byte| *byte == b' ').nth(1).unwrap_or_default();
        found.2.push(String::from_utf8_lossy(object).into_owned());
    }
    let unmerged = |(sides, submodule, objects)| Unmerged {
        code: CODES[sides],
        submodule,
        objects,
    };
    Ok(sides.into_iter().map(|(p, s)| (p, unmerged(s))).collect())
}

fn stale() -> io::Error {
    invalid("The selected path or conflict changed. Refresh its status before resolving it.")
}

#[derive(PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    length: u64,
    modified: cap_std::time::SystemTime,
    permissions: cap_std::fs::Permissions,
    symlink: bool,
}

fn snapshot(parent: Option<&Dir>, leaf: &OsStr) -> io::Result<Option<Identity>> {
    let Some(parent) = parent else {
        return Ok(None);
    };
    let meta = match parent.symlink_metadata(leaf) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    let meta = {
        if local_files::link(&meta) || !meta.is_file() {
            return Err(invalid("Expected a regular worktree file"));
        }
        // Windows file identities are only available from handle-derived metadata.
        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        parent.open_with(leaf, &options)?.metadata()?
    };
    if !meta.is_file() && !meta.is_symlink() || cfg!(windows) && local_files::link(&meta) {
        return Err(invalid(
            "Choose one conflicted file, outside redirected directories and submodules",
        ));
    }
    Ok(Some(Identity {
        device: meta.dev(),
        inode: meta.ino(),
        length: meta.len(),
        modified: meta.modified()?,
        permissions: meta.permissions(),
        symlink: meta.is_symlink(),
    }))
}

fn permitted(record: &[u8], path: &Path, resolution: Resolution, present: bool) -> io::Result<()> {
    let text = std::str::from_utf8(record)
        .map_err(|_| stale())?
        .strip_suffix('\0')
        .ok_or_else(stale)?;
    let fields: Vec<_> = text.splitn(11, ' ').collect();
    let literal = local_files::local_components(path)?.join("/");
    if fields.len() != 11
        || fields[0] != "u"
        || fields[10] != literal
        || fields[2] != "N..."
        || fields[3..6].contains(&"160000")
        || present == (fields[6] == "000000")
    {
        return Err(stale());
    }
    let allowed = resolution.allowed_for(fields[1], present);
    if allowed { Ok(()) } else { Err(stale()) }
}

/// Settles the conflict of a file. One that may still have conflict markers in it is refused with
/// what is [`Left`] of them, unless it is to be deleted.
pub fn resolve(
    store: &Store,
    worktree: &Path,
    path: &Path,
    resolution: Resolution,
) -> io::Result<()> {
    settle(store, worktree, path, resolution, None)
}

/// [`resolve`] for a file whose user has `seen` what is left in it, and wants it like that.
pub fn resolve_with(
    store: &Store,
    worktree: &Path,
    resolution: Resolution,
    seen: &Left,
) -> io::Result<()> {
    settle(
        store,
        worktree,
        Path::new(&seen.path),
        resolution,
        Some(seen),
    )
}

fn settle(
    store: &Store,
    worktree: &Path,
    path: &Path,
    resolution: Resolution,
    seen: Option<&Left>,
) -> io::Result<()> {
    let mut location = checkout(worktree)?;
    let named = spelling::in_index(worktree, &[path])?.pop().flatten();
    let path = named.as_deref().unwrap_or(path);
    let leaf = path.file_name().ok_or_else(stale)?;
    let parent = local_files::conflict_parent(store, worktree, path)?;
    let original = snapshot(parent.as_ref(), leaf)?;
    let address = git::checked(
        location
            .args(["rev-parse", "--git-path", "index"])
            .output()?,
    )?;
    let index = worktree.join(git::git_line(&address)?);
    let _activity = activity::begin_in(store.profile_dir(), worktree)?;
    // Hold Git's actual index lock while checking the live conflict. Git prepares its new index
    // using index.lock as an alternate index in the same directory (including split indexes).
    let lock_name = index.with_file_name("index.lock");
    let mut writer = File::create_new(&lock_name).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => invalid(format!(
            "Another Git command is changing this worktree's index. Try again when it ends. If no Git command is running, delete {}.",
            lock_name.display()
        )),
        _ => e,
    })?;
    let lock = TempPath::try_from_path(lock_name)?;
    let admin = Dir::open_ambient_dir(
        index.parent().ok_or_else(stale)?,
        cap_std::ambient_authority(),
    )?;
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut previous = admin
        .open_with(index.file_name().ok_or_else(stale)?, &options)?
        .into_std();
    if !previous.metadata()?.is_file() {
        return Err(invalid("Expected a regular Git worktree index"));
    }
    writer.set_permissions(previous.metadata()?.permissions())?;
    io::copy(&mut previous, &mut writer)?;
    drop(previous);
    drop(writer);
    let status = git::checked(
        git::git(worktree)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args([
                "--literal-pathspecs",
                "-c",
                AS_NAMED,
                "status",
                "--porcelain=v2",
                "-z",
                "--untracked-files=no",
                "--",
            ])
            .arg(path)
            .output()?,
    )?;
    permitted(&status, path, resolution, original.is_some())?;
    let remove = resolution == Resolution::KeepDeletion;
    if !remove {
        let literal = local_files::local_components(path)?.join("/");
        let conflict = unmerged(worktree)?.remove(&literal).ok_or_else(stale)?;
        let left = markers::left(worktree, &literal, &conflict)?;
        if let Some(left) = left.filter(|left| Some(left) != seen) {
            return Err(io::Error::other(left));
        }
    }
    // `update-index --add` would lose an executable bit or a link where the filesystem has none.
    // A conflicted file is there to be settled also when it is outside a sparse checkout.
    let change: &[&str] = if remove {
        &["update-index", "--force-remove", "--"]
    } else {
        &["-c", "core.sparseCheckout=false", "add", "--"]
    };
    git::checked(
        git::git(worktree)
            .env("GIT_INDEX_FILE", &*lock)
            .args(["--literal-pathspecs", "-c", AS_NAMED])
            .args(change)
            .arg(path)
            .output()?,
    )?;
    // What took the file's place meanwhile, as a folder whose files are staged now, is refused.
    let current_parent = local_files::conflict_parent(store, worktree, path)?;
    if snapshot(current_parent.as_ref(), leaf)? != original
        || snapshot(parent.as_ref(), leaf)? != original
    {
        return Err(stale());
    }
    if remove && let (Some(parent), Some(original)) = (parent.as_ref(), original) {
        return remove_and_publish(parent, path, leaf, original, lock, &index);
    }
    lock.persist(&index).map_err(|e| e.error)
}

// Retain the actual selected entry until the new index is published. Never replace a concurrently
// created path when recovering from an error.
fn remove_and_publish(
    parent: &Dir,
    path: &Path,
    leaf: &OsStr,
    original: Identity,
    lock: TempPath,
    index: &Path,
) -> io::Result<()> {
    let name = format!(".ruca-resolution-{}", uuid::Uuid::new_v4());
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        parent.create_dir_with(&name, cap_std::fs::DirBuilder::new().mode(0o700))?;
    }
    #[cfg(not(unix))]
    parent.create_dir(&name)?;
    let saved = cap_fs_ext::DirExt::open_dir_nofollow(parent, &name)?;
    if let Err(e) = parent.rename(leaf, &saved, "saved") {
        let _ = parent.remove_dir(&name);
        return Err(e);
    }
    let publish = (|| {
        if snapshot(Some(&saved), OsStr::new("saved"))? != Some(original) {
            return Err(stale());
        }
        lock.persist(index).map_err(|e| e.error)
    })();
    if let Err(error) = &publish
        && let Err(restore) = saved.hard_link("saved", parent, leaf)
    {
        return Err(io::Error::other(format!(
            "{error}. File retained at {}: {restore}",
            path.with_file_name(&name).join("saved").display()
        )));
    }
    saved.remove_file("saved")?;
    drop(saved);
    parent.remove_dir(&name)?;
    publish
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligible_choices_follow_unmerged_status_and_worktree_presence() {
        use Resolution::*;
        let mark = &[MarkResolved][..];
        let delete = &[KeepDeletion][..];
        let choose = &[KeepFile, KeepDeletion][..];
        let none = &[][..];
        for (xy, when_present, when_absent) in [
            ("UU", mark, none),
            ("AA", mark, none),
            ("DD", delete, delete),
            ("DU", choose, delete),
            ("UD", choose, delete),
            ("AU", mark, delete),
            ("UA", mark, delete),
        ] {
            for (present, mode, eligible) in [
                (true, "100644", when_present),
                (false, "000000", when_absent),
            ] {
                let record = format!("u {xy} N... 100644 100644 100644 {mode} a b c file\0");
                for choice in [MarkResolved, KeepFile, KeepDeletion] {
                    assert_eq!(
                        permitted(record.as_bytes(), Path::new("file"), choice, present).is_ok(),
                        eligible.contains(&choice),
                        "{xy} {mode}"
                    );
                }
            }
        }
        let gitlink = b"u UU N... 100644 160000 100644 100644 a b c file\0";
        assert!(permitted(gitlink, Path::new("file"), MarkResolved, true).is_err());
    }

    #[test]
    fn publication_failure_restores_the_selected_entry() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("selected");
        std::fs::write(&path, b"unmodified")?;
        let parent = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let leaf = path.file_name().unwrap();
        let invalid_destination = tmp.path().join("directory");
        std::fs::create_dir(&invalid_destination)?;
        let attempt = || {
            let lock = tempfile::NamedTempFile::new_in(tmp.path())?.into_temp_path();
            remove_and_publish(
                &parent,
                &path,
                leaf,
                snapshot(Some(&parent), leaf)?.unwrap(),
                lock,
                &invalid_destination,
            )
        };
        assert!(attempt().is_err());
        assert_eq!(std::fs::read(&path)?, b"unmodified");
        #[cfg(unix)]
        {
            std::fs::remove_file(&path)?;
            let outside = tmp.path().join("outside");
            std::fs::write(&outside, b"outside")?;
            std::os::unix::fs::symlink(&outside, &path)?;
            assert!(attempt().is_err());
            assert_eq!(std::fs::read_link(&path)?, outside);
            assert_eq!(std::fs::read(outside)?, b"outside");
        }
        Ok(())
    }
}
