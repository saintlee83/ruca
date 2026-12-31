//! Observe Ruca mutations across processes without taking Git's own index lock.
use super::{checkout, git};
use crate::{canonical_path, default_profile_dir, git::adding::Watch, invalid};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

fn records(profile: &Path, create: bool) -> io::Result<Dir> {
    if create {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .recursive(true)
            .create(profile.join("git-activity"))?;
    }
    Dir::open_ambient_dir(profile, cap_std::ambient_authority())?.open_dir_nofollow("git-activity")
}

fn marker(dir: &Dir, name: &str, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(create)
        .create(create)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NONBLOCK);
    }
    let file = match dir.open_with(name, &options) {
        // On macOS concurrent first opens with O_CREAT can return ENOENT
        // to a writer even though its peer created the marker. Join that
        // inode without creating a replacement or following a link.
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
            dir.open_with(name, options.create(false))?
        }
        other => other?,
    }
    .into_std();
    if !file.metadata()?.is_file() {
        return Err(invalid("Expected a regular Git activity record"));
    }
    Ok(file)
}

fn name(worktree: &Path) -> io::Result<String> {
    Ok(hashed(&canonical_path(worktree)?))
}

pub(crate) fn hashed(path: &Path) -> String {
    format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()))
}

pub(crate) fn begin(worktree: &Path) -> io::Result<File> {
    begin_in(&default_profile_dir()?, worktree)
}

/// Mark a mutation in this host profile for the lifetime of the returned file.
pub fn begin_in(profile: &Path, worktree: &Path) -> io::Result<File> {
    let name = name(worktree)?;
    let dir = records(profile, true)?;
    // Publish the reader gate before a writer can take its shared activity lock.
    marker(&dir, &format!("{name}.probe"), true)?;
    let file = marker(&dir, &name, true)?;
    file.lock_shared()?;
    Ok(file)
}

/// Names, to `add`'s Git hooks, the lock their `git worktree add` holds.
const ADD_HELD: &str = "RUCA_WORKTREE_ADD_HELD";

/// Run this profile's `git worktree add`s in one repository one at a time, for the lifetime of the
/// returned file: an add reads the other linked checkouts' metadata while another add writes its own.
/// `add` is that Git command. A worktree created from its hooks goes ahead without the lock: the
/// add holding it waits for its hook, so it writes nothing meanwhile. `watch` can end the wait.
// shortcut: other profiles and plain `git worktree add` runs still overlap; take Git's own lock if they matter.
pub(crate) fn serialize_worktree_add(
    profile: &Path,
    repo: &Path,
    add: &mut Command,
    watch: Option<&Watch>,
) -> io::Result<Option<File>> {
    let key = format!("{}.worktree-add", name(repo)?);
    let held = profile.join("git-activity").join(&key);
    if std::env::var_os(ADD_HELD).is_some_and(|value| value == held.as_os_str()) {
        return Ok(None);
    }
    let dir = records(profile, true)?;
    let file = marker(&dir, &key, true)?;
    match watch {
        None => file.lock()?,
        Some(watch) => loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => watch.stopped()?,
                Err(TryLockError::Error(e)) => return Err(e),
            }
            std::thread::sleep(Duration::from_millis(20));
        },
    }
    add.env(ADD_HELD, held);
    Ok(Some(file))
}

/// Refuse an overlapping Ruca mutation, and exclude new ones until this handle is dropped.
pub fn try_exclusive(profile: &Path, worktree: &Path) -> io::Result<File> {
    try_exclusive_recorded(profile, &canonical_path(worktree)?)
}

/// A directory moved since a mutation started can only be locked by its
/// original canonical name. Never canonicalize a replacement in its place.
pub(crate) fn try_exclusive_recorded(profile: &Path, worktree: &Path) -> io::Result<File> {
    let name = hashed(worktree);
    let dir = records(profile, true)?;
    let gate = marker(&dir, &format!("{name}.probe"), true)?;
    gate.lock()?;
    let file = marker(&dir, &name, true)?;
    crate::try_lock_settled(&file)?;
    Ok(file)
}

/// A folder closed by `close`, until this is dropped.
#[derive(Debug)]
pub struct Closed(File);

impl Drop for Closed {
    fn drop(&mut self) {
        // Closing the file is not enough: a child being spawned may share the lock for a moment.
        let _ = self.0.unlock();
    }
}

/// Keeps sessions from starting in `folder`, which goes for good, while the result lives.
pub fn close(profile: &Path, folder: &Path) -> io::Result<Closed> {
    let file = marker(
        &records(profile, true)?,
        &format!("{}.closed", name(folder)?),
        true,
    )?;
    crate::try_lock_settled(&file)?;
    Ok(Closed(file))
}

/// Whether `folder`, or one that it is in, is closed.
pub fn closed(profile: &Path, folder: &Path) -> io::Result<bool> {
    let dir = match records(profile, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    for folder in canonical_path(folder)?.ancestors() {
        let file = match marker(&dir, &format!("{}.closed", hashed(folder)), false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            other => other?,
        };
        match file.try_lock_shared() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => return Ok(true),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(false)
}

/// Probe only existing records. Concurrent mutators hold shared locks until they return or exit.
pub fn mutation_in_flight(profile: &Path, worktree: &Path) -> io::Result<bool> {
    let name = name(worktree)?;
    let probe = || {
        let dir = records(profile, false)?;
        // Readers serialize only this probe so their exclusive tests never see each other as writers.
        let gate = marker(&dir, &format!("{name}.probe"), false)?;
        gate.lock()?;
        let file = marker(&dir, &name, false)?;
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(e)) => Err(e),
        }
    };
    match probe() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        other => other,
    }
}

/// Git's own folder of a checkout.
pub(super) fn admin(worktree: &Path) -> io::Result<PathBuf> {
    let out = git::checked(
        checkout(worktree)?
            .args(["rev-parse", "--absolute-git-dir"])
            .output()?,
    )?;
    Ok(git::git_line(&out)?.into())
}

/// Inspect the selected checkout's per-worktree state without creating any Git locks.
pub fn conflict_operation(worktree: &Path) -> io::Result<&'static str> {
    let admin = admin(worktree)?;
    let exists = |name: &str, directory| -> io::Result<bool> {
        match fs::symlink_metadata(admin.join(name)) {
            Ok(m) => Ok(if directory { m.is_dir() } else { m.is_file() }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    };
    if exists("rebase-merge", true)? || exists("rebase-apply/rebasing", false)? {
        Ok("rebase")
    } else if exists("rebase-apply/applying", false)? {
        Ok("git am")
    } else if exists("rebase-apply", true)? {
        Ok("unknown")
    } else if exists("MERGE_HEAD", false)? {
        Ok("merge")
    } else if exists("REVERT_HEAD", false)? {
        Ok("revert")
    } else if exists("CHERRY_PICK_HEAD", false)? {
        Ok("cherry-pick")
    } else {
        // Between two commits, as after one that the user committed by hand.
        let todo = fs::read(admin.join("sequencer/todo")).unwrap_or_default();
        Ok(match todo.split(|byte| *byte == b' ').next() {
            Some(b"revert") => "revert",
            Some(b"pick") => "cherry-pick",
            _ => "unknown",
        })
    }
}

/// Refuses while a `git am` is stopped in the checkout. Its branch then holds a part of the
/// patches only, and Git itself would let it be committed on, pushed and pulled.
pub(super) fn no_am(worktree: &Path, before: &str) -> io::Result<()> {
    match conflict_operation(worktree)? {
        "git am" => Err(crate::invalid(format!(
            "Finish or abort the git am in progress before {before}."
        ))),
        _ => Ok(()),
    }
}

/// Refuses while any operation is stopped in the checkout.
pub(super) fn nothing_stopped(worktree: &Path) -> io::Result<()> {
    match conflict_operation(worktree)? {
        "unknown" => Ok(()),
        name => Err(crate::invalid(format!(
            "Finish or abort the {name} in progress first."
        ))),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use std::sync::Barrier;

    #[test]
    fn a_folder_opens_at_once_even_while_a_child_holds_the_lock_file() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let profile = folder.path().join("profile");
        let closed_folder = close(&profile, folder.path())?;
        // As a child has it between its fork and its exec.
        let _shared = closed_folder.0.try_clone()?;
        assert!(closed(&profile, folder.path())?);
        drop(closed_folder);
        assert!(!closed(&profile, folder.path())?);
        Ok(())
    }

    #[test]
    fn first_writers_share_one_activity_record() -> io::Result<()> {
        const WRITERS: usize = 4;
        let temp = tempfile::tempdir()?;
        let dir = records(temp.path(), true)?;
        let ready = Barrier::new(WRITERS);
        let run = || {
            (0..32)
                .map(|i| {
                    let key = format!("writer-{i}");
                    ready.wait();
                    let file = marker(&dir, &key, true)?;
                    let metadata = file.metadata()?;
                    Ok::<_, io::Error>((metadata.dev(), metadata.ino()))
                })
                // Finish every barrier even when a writer reports an error.
                .collect::<Vec<_>>()
        };
        let writers = std::thread::scope(|scope| {
            let handles: [_; WRITERS] = std::array::from_fn(|_| scope.spawn(run));
            handles.map(|handle| handle.join().unwrap())
        });
        for results in writers {
            for (i, result) in results.into_iter().enumerate() {
                let file = marker(&dir, &format!("writer-{i}"), false)?;
                let metadata = file.metadata()?;
                assert_eq!(result?, (metadata.dev(), metadata.ino()));
            }
        }
        Ok(())
    }
}
