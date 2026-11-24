//! An exclusive Git lock file whose original handle must still own the lock name.
use super::{BAD, Fault};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use same_file::Handle;
use std::io;

pub(super) struct GitLock<'a> {
    admin: &'a Dir,
    name: String,
    busy: Fault,
    pub(super) file: File,
    installed: bool,
}

impl<'a> GitLock<'a> {
    pub(super) fn acquire(admin: &'a Dir, name: String, busy: Fault) -> Result<Self, Fault> {
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = admin.open_with(&name, &opts).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                busy
            } else {
                BAD
            }
        })?;
        Ok(Self {
            admin,
            name,
            busy,
            file,
            installed: false,
        })
    }

    // A local owner can remove a stale Git lock and another writer can acquire the same name.
    pub(super) fn owns_name(&self) -> io::Result<bool> {
        let current = self.admin.open_with(&self.name, &read_options())?;
        let meta = current.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Ok(false);
        }
        let original = Handle::from_file(self.file.try_clone()?.into_std())?;
        Ok(original == Handle::from_file(current.into_std())?)
    }

    pub(super) fn publish(&mut self, destination: &str) -> Result<(), Fault> {
        if !self.owns_name().unwrap_or(false) {
            return Err(self.busy);
        }
        self.admin
            .rename(&self.name, self.admin, destination)
            .map_err(|_| BAD)?;
        self.installed = true;
        Ok(())
    }
}

impl Drop for GitLock<'_> {
    fn drop(&mut self) {
        if !self.installed && self.owns_name().unwrap_or(false) {
            let _ = self.admin.remove_file(&self.name);
        }
    }
}

pub(super) fn read_options() -> OpenOptions {
    let mut read = OpenOptions::new();
    read.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsSyncExt;
        read.nonblock(true);
    }
    read
}

// Index::write locks only the write itself. Take the standard Git lock before reading the old
// index so an unrelated add by a local Git process cannot be lost to a stale read-modify-write.
