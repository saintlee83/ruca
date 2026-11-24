//! Publish a fully synced notebook with an exclusive hard link on its destination filesystem.
use super::{DENIED, Fault, UNREADABLE, creation_fault, dir_id, regular};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, OpenOptions};
use same_file::Handle;
use std::io;

pub(crate) const PREFIX: &str = ".orca-create-stage-";
pub(crate) const CONTENT: &str = ".orca-create-stage-payload";

struct Stage<'a> {
    parent: &'a Dir,
    name: String,
    dir: Option<Dir>,
    file: Option<Handle>,
}

impl<'a> Stage<'a> {
    fn new(parent: &'a Dir) -> Result<Self, Fault> {
        let name = format!("{PREFIX}{}", uuid::Uuid::new_v4());
        let builder = private_builder();
        parent
            .create_dir_with(&name, &builder)
            .map_err(|_| UNREADABLE)?;
        let dir = parent.open_dir_nofollow(&name).map_err(|_| UNREADABLE)?;
        #[cfg(windows)]
        super::reject_reparse(&dir)?;
        let mut stage = Self {
            parent,
            name,
            dir: Some(dir),
            file: None,
        };
        let directory = stage.dir.as_ref().unwrap();
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt;
            if directory.dir_metadata().map_err(|_| UNREADABLE)?.mode() & 0o077 != 0 {
                return Err(DENIED);
            }
        }
        let mut opts = OpenOptions::new();
        opts.read(true)
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);

        #[cfg(windows)]
        {
            // Allow read-only opens for identity comparisons, while denying write or delete
            // handles on this source for the lifetime of the exclusive publication.
            const FILE_SHARE_READ: u32 = 1;
            cap_std::fs::OpenOptionsExt::share_mode(&mut opts, FILE_SHARE_READ);
        }
        let file = directory
            .open_with(CONTENT, &opts)
            .map_err(|_| UNREADABLE)?;
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt;
            if directory.dir_metadata().map_err(|_| UNREADABLE)?.uid()
                != file.metadata().map_err(|_| UNREADABLE)?.uid()
            {
                return Err(DENIED);
            }
        }
        stage.file = Some(Handle::from_file(file.into_std()).map_err(|_| UNREADABLE)?);
        Ok(stage)
    }

    fn dir(&self) -> &Dir {
        self.dir.as_ref().unwrap()
    }
    fn file(&self) -> &Handle {
        self.file.as_ref().unwrap()
    }
    fn source_matches(&self) -> bool {
        regular(self.dir(), CONTENT, false)
            .and_then(|f| Handle::from_file(f.into_std()).map_err(|_| UNREADABLE))
            .is_ok_and(|id| &id == self.file())
    }
    fn dir_matches(&self) -> bool {
        self.parent
            .open_dir_nofollow(&self.name)
            .ok()
            .and_then(|d| dir_id(&d).ok())
            .zip(dir_id(self.dir()).ok())
            .is_some_and(|(a, b)| a == b)
    }
}

#[cfg(unix)]
fn private_builder() -> DirBuilder {
    use cap_std::fs::DirBuilderExt;
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    builder
}
#[cfg(not(unix))]
fn private_builder() -> DirBuilder {
    DirBuilder::new()
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        let owned = self.file.is_some() && self.source_matches();
        self.file.take(); // Windows needs the source lock released for removal.
        if owned {
            let _ = self.dir().remove_file(CONTENT);
        }
        if self.dir_matches() {
            // Only remove this empty staging directory. Never traverse or remove foreign entries.
            let _ = self.dir.take().unwrap().remove_open_dir();
        }
    }
}

pub(in crate::files) fn publish(
    parent: &Dir,
    name: &str,
    prepare: impl FnOnce(&std::fs::File) -> io::Result<()>,
    recheck: impl FnOnce() -> Result<(), Fault>,
) -> Result<(), Fault> {
    let stage = Stage::new(parent)?;
    prepare(stage.file().as_file()).map_err(|_| UNREADABLE)?;
    stage.file().as_file().sync_all().map_err(|_| UNREADABLE)?;
    recheck()?;
    if !stage.dir_matches() || !stage.source_matches() {
        return Err(DENIED);
    }
    // The kernel creates the destination only if absent. Its contents are the already
    // complete, synced inode. A destination created after the checks wins unchanged.
    stage
        .dir()
        .hard_link(CONTENT, parent, name)
        .map_err(creation_fault)?;
    let published =
        Handle::from_file(regular(parent, name, false)?.into_std()).map_err(|_| UNREADABLE)?;
    if &published != stage.file() {
        return Err(DENIED);
    }
    // Windows can defer unlinking the staging name until every handle to the published
    // inode has closed. Release this one before Stage drops its own handle and removes it.
    drop(published);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn incomplete_stage_never_appears_at_destination_and_is_cleaned() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let destination = tmp.path().join("analysis.ipynb");
        let result = publish(
            &dir,
            "analysis.ipynb",
            |mut file| {
                file.write_all(b"partial notebook")?;
                assert!(!destination.exists());
                let entries = dir.entries()?.collect::<io::Result<Vec<_>>>()?;
                assert_eq!(entries.len(), 1);
                let staging = entries[0].file_name();
                assert!(!super::super::super::safe_component(
                    staging.to_str().unwrap()
                ));
                let stage_dir = dir.open_dir_nofollow(staging)?;
                assert!(super::super::super::private_stage(&stage_dir).unwrap());
                #[cfg(unix)]
                {
                    use cap_std::fs::MetadataExt;
                    assert_eq!(stage_dir.dir_metadata()?.mode() & 0o077, 0);
                }
                Err(io::Error::other("injected failure before publication"))
            },
            || unreachable!(),
        );
        assert!(result.is_err());
        assert!(!destination.exists());
        assert_eq!(dir.entries()?.count(), 0);
        Ok(())
    }

    #[test]
    fn complete_synced_inode_is_published_without_staging_entries() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let complete = super::super::NOTEBOOK.as_bytes();
        let result = publish(
            &dir,
            "analysis.ipynb",
            |mut f| f.write_all(complete),
            || Ok(()),
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fs::read(tmp.path().join("analysis.ipynb"))?, complete);
        assert_eq!(dir.entries()?.count(), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn replaced_private_source_is_not_published_or_removed() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let result = publish(
            &dir,
            "analysis.ipynb",
            |mut f| f.write_all(b"ready"),
            || {
                let entry = fs::read_dir(tmp.path())
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                fs::rename(entry.join(CONTENT), entry.join("original")).unwrap();
                fs::write(entry.join(CONTENT), "replacement").unwrap();
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err(), DENIED);
        assert!(!tmp.path().join("analysis.ipynb").exists());
        let stage = fs::read_dir(tmp.path())?.next().unwrap()?.path();
        assert_eq!(fs::read(stage.join(CONTENT))?, b"replacement");
        assert_eq!(fs::read(stage.join("original"))?, b"ready");
        Ok(())
    }

    #[test]
    fn synced_stage_cannot_replace_a_winning_creator() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let winner = tmp.path().join("winner");
        fs::write(&winner, b"keep this inode")?;
        let path = tmp.path().join("analysis.ipynb");
        let result = publish(
            &dir,
            "analysis.ipynb",
            |mut f| f.write_all(b"notebook"),
            || fs::hard_link(&winner, &path).map_err(|_| UNREADABLE),
        );
        assert_eq!(result.unwrap_err(), super::super::EXISTS);
        assert_eq!(fs::read(&path)?, b"keep this inode");
        assert_eq!(Handle::from_path(&winner)?, Handle::from_path(&path)?);
        assert_eq!(dir.entries()?.count(), 2);
        Ok(())
    }
}
