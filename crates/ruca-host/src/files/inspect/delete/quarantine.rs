//! POSIX has no unlink-by-open-handle. Move into a private, same-volume journal first, then
//! decide whether that object is disposable. Never unlink an unchecked worktree name.
use super::{CHANGED, Fault, Handle, Path, io};
use cap_std::fs::{Dir, DirBuilder, DirBuilderExt};
use std::io::Write;
use uuid::Uuid;
const RECOVER: Fault = (
    "delete_recovery_required",
    "The entry is preserved in the owner's file-delete-recovery journal; inspect it before retrying.",
);
const STAGE: Fault = (
    "delete_stage_unavailable",
    "A private recovery directory on the file's own volume is required.",
);
fn sync(dir: &Dir) -> io::Result<()> {
    // A capability directory may be an O_PATH descriptor on Linux. Open its own "." for fsync.
    dir.open(".")?.sync_all()
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn move_absent(from: &Dir, leaf: &str, to: &Dir, name: &str) -> io::Result<()> {
    Ok(rustix::fs::renameat_with(
        from,
        leaf,
        to,
        name,
        rustix::fs::RenameFlags::NOREPLACE,
    )?)
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn move_absent(_: &Dir, _: &str, _: &Dir, _: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Exclusive rename unavailable",
    ))
}
pub(super) fn remove<'a>(
    profile: &Path,
    worktree: &Path,
    relative: &str,
    parent: &Dir,
    leaf: &str,
    verify: impl FnOnce() -> Result<&'a Handle, Fault>,
    can_restore: impl FnOnce() -> Result<(), Fault>,
) -> Result<(), Fault> {
    let root =
        ruca_sessions::owner_directory(&profile.join("file-delete-recovery")).map_err(|_| STAGE)?;
    let root = Dir::open_ambient_dir(root, cap_std::ambient_authority()).map_err(|_| STAGE)?;
    let name = Uuid::new_v4().to_string();
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    root.create_dir_with(&name, &builder).map_err(|_| STAGE)?;
    let journal = cap_fs_ext::DirExt::open_dir_nofollow(&root, &name).map_err(|_| STAGE)?;
    // This directory deliberately has no recursive drop cleanup. A crash or failed restoration
    // must leave both the moved object and its origin available to the owner.
    let record = serde_json::json!({"worktree":worktree,"relativePath":relative});
    let prepare = || -> io::Result<()> {
        let mut opts = cap_std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        let mut file = journal.open_with("origin.json", &opts)?;
        file.write_all(&serde_json::to_vec(&record)?)?;
        file.sync_all()?;
        sync(&journal)?;
        sync(&root)
    };
    let clear = || {
        let _ = journal.remove_file("origin.json");
        let _ = root.remove_dir(&name);
        let _ = sync(&root);
    };
    if prepare().is_err() {
        clear();
        return Err(STAGE);
    }
    if let Err(error) = move_absent(parent, leaf, &journal, "entry") {
        clear();
        return Err(if error.kind() == io::ErrorKind::NotFound {
            CHANGED
        } else {
            STAGE
        });
    }
    // Before deleting or moving back, retain a durable pointer to the only potentially displaced object.
    let result = (|| {
        sync(&journal)
            .and_then(|()| sync(parent))
            .map_err(|_| CHANGED)?;
        let source = verify()?;
        super::transfer::source_matches(source, &journal, "entry")?;
        journal.remove_file("entry").map_err(|_| CHANGED)
    })();
    if let Err(reason) = result {
        if can_restore().is_err() || move_absent(&journal, "entry", parent, leaf).is_err() {
            eprintln!("File delete preserved an entry in file-delete-recovery/{name}.");
            return Err(RECOVER);
        }
        // Keep the origin marker if the restoration could not be synchronized.
        if sync(parent).and_then(|()| sync(&journal)).is_err() {
            return Err(RECOVER);
        }
        clear();
        return Err(reason);
    }
    if sync(&journal).is_ok() {
        clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn swapped_symlink_is_returned_untouched_and_conflicting_names_preserve_the_displaced_entry()
    -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
        let root = tmp.path().canonicalize()?;
        let profile = root.join("profile");
        let work = root.join("work");
        for path in [&profile, &work] {
            fs::create_dir(path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        let dir = Dir::open_ambient_dir(&work, cap_std::ambient_authority())?;
        fs::write(work.join("selected"), b"owner baseline")?;
        let pin = Handle::from_path(work.join("selected"))?;
        fs::rename(work.join("selected"), work.join("original"))?;
        let outside = root.join("outside");
        fs::write(&outside, b"outside bytes")?;
        symlink(&outside, work.join("selected"))?;
        assert!(
            remove(
                &profile,
                &work,
                "selected",
                &dir,
                "selected",
                || Ok(&pin),
                || Ok(())
            )
            .is_err()
        );
        assert_eq!(fs::read_link(work.join("selected"))?, outside);
        assert_eq!(fs::read(&outside)?, b"outside bytes");
        fs::remove_file(work.join("selected"))?;
        fs::write(work.join("selected"), b"displaced bytes")?;
        let result = remove(
            &profile,
            &work,
            "selected",
            &dir,
            "selected",
            || {
                fs::write(work.join("selected"), b"third entry").unwrap();
                Ok(&pin)
            },
            || Ok(()),
        );
        assert_eq!(result, Err(RECOVER));
        assert_eq!(fs::read(work.join("selected"))?, b"third entry");
        assert_eq!(fs::read(work.join("original"))?, b"owner baseline");
        let journals =
            fs::read_dir(profile.join("file-delete-recovery"))?.collect::<io::Result<Vec<_>>>()?;
        assert_eq!(journals.len(), 1);
        let j = journals[0].path();
        assert_eq!(fs::read(j.join("entry"))?, b"displaced bytes");
        let origin: serde_json::Value = serde_json::from_slice(&fs::read(j.join("origin.json"))?)?;
        assert_eq!(origin["relativePath"], "selected");
        Ok(())
    }
}
