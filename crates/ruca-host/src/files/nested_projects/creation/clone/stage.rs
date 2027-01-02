//! A cancelled transfer may remove only its own private staging directory.
//! Never walk the public destination or clean up by a remembered pathname.
use super::{Dir, Handle, PreparedProject, Store, VerifiedClone, child, denied, identity, io};

pub(super) struct Stage {
    profile: Dir,
    path: std::path::PathBuf,
    name: String,
    scratch: Handle,
    project: Handle,
    verified: Option<VerifiedClone>,
}

impl Stage {
    pub(super) fn check_profile(store: &Store, private: &[Handle]) -> io::Result<Dir> {
        let profile = Dir::open_ambient_dir(store.profile_dir(), cap_std::ambient_authority())?;
        if private.first() != Some(&identity(&profile)?) {
            return Err(denied());
        }
        Ok(profile)
    }

    pub(super) fn pin(
        prepared: &mut PreparedProject,
        store: &Store,
        private: &[Handle],
    ) -> io::Result<Self> {
        // On a panic, an unconfirmed stop, or a changed identity the owner
        // must inspect the original. Never let TempDir recursively delete a
        // replacement or an active transfer at its original path.
        prepared.retain_on_drop();
        let profile = Self::check_profile(store, private)?;
        let name = prepared
            .staging_path()
            .parent()
            .and_then(|dir| dir.file_name())
            .and_then(|s| s.to_str())
            .ok_or_else(denied)?
            .to_owned();
        let scratch = child(&profile, &name)?.ok_or_else(denied)?;
        let project = child(&scratch, "project")?.ok_or_else(denied)?;
        Ok(Self {
            profile,
            path: store.profile_dir().to_owned(),
            name,
            scratch: identity(&scratch)?,
            project: identity(&project)?,
            verified: None,
        })
    }

    fn open(&self) -> io::Result<(Dir, Option<Dir>)> {
        let current = Dir::open_ambient_dir(&self.path, cap_std::ambient_authority())?;
        if identity(&current)? != identity(&self.profile)? {
            return Err(denied());
        }
        let scratch = child(&self.profile, &self.name)?.ok_or_else(denied)?;
        if identity(&scratch)? != self.scratch {
            return Err(denied());
        }
        let project = child(&scratch, "project")?;
        if let Some(dir) = &project
            && identity(dir)? != self.project
        {
            return Err(denied());
        }
        if let Some(pin) = &self.verified {
            let dir = project.as_ref().ok_or_else(denied)?;
            pin.check(dir)?;
        }
        Ok((scratch, project))
    }

    pub(super) fn capture(&mut self, dir: &Dir, private: &[Handle]) -> io::Result<()> {
        let current = VerifiedClone::capture(dir, private)?;
        if current.pin.dir != self.project {
            return Err(denied());
        }
        self.verified = Some(current);
        self.check()
    }

    pub(super) fn take_verified(&mut self) -> Option<VerifiedClone> {
        self.verified.take()
    }

    pub(super) fn check(&self) -> io::Result<()> {
        self.open()?.1.ok_or_else(denied).map(drop)
    }

    pub(super) fn cleanup(self, published: bool) -> io::Result<()> {
        let (scratch, project) = self.open()?;
        drop((self.project, self.scratch, self.verified));
        // A published project is already gone from staging. Siblings added
        // independently are never part of the clone and prevent removal.
        if !published {
            project.ok_or_else(denied)?.remove_open_dir_all()?;
        }
        scratch.remove_open_dir()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruca_workspace::ProjectKind;
    use std::fs;

    fn marker(root: &std::path::Path) -> io::Result<()> {
        fs::create_dir_all(root.join(".git/objects"))?;
        fs::create_dir(root.join(".git/refs"))?;
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n")?;
        fs::write(
            root.join(".git/config"),
            "[remote \"origin\"]\nurl = /same-source\n",
        )
    }

    #[test]
    fn an_in_place_origin_change_is_preserved_and_never_verified() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().to_owned());
        let private = [Handle::from_path(temp.path())?];
        let mut prepared = PreparedProject::new(&store, ProjectKind::Folder)?;
        let mut stage = Stage::pin(&mut prepared, &store, &private)?;
        let root = prepared.staging_path();
        marker(&root)?;
        stage.capture(&prepared.directory()?, &private)?;
        let config = root.join(".git/config");
        fs::write(&config, "[remote \"origin\"]\nurl = /other\n")?;
        assert!(stage.check().is_err());
        assert!(stage.cleanup(false).is_err());
        drop(prepared);
        assert!(fs::read_to_string(config)?.contains("/other"));
        Ok(())
    }

    // Windows itself prevents renaming a directory with a pinned config.
    #[cfg(unix)]
    #[test]
    fn replacing_only_the_verified_git_directory_prevents_publication_and_cleanup() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().to_owned());
        let private = [Handle::from_path(temp.path())?];
        let mut prepared = PreparedProject::new(&store, ProjectKind::Folder)?;
        let mut stage = Stage::pin(&mut prepared, &store, &private)?;
        let root = prepared.staging_path();
        marker(&root)?;
        stage.capture(&prepared.directory()?, &private)?;
        fs::rename(root.join(".git"), root.join("old"))?;
        marker(&root)?;
        fs::write(root.join(".git/keep"), "independent")?;
        assert!(stage.check().is_err());
        assert!(stage.cleanup(false).is_err());
        drop(prepared);
        assert_eq!(fs::read_to_string(root.join(".git/keep"))?, "independent");
        assert!(root.join("old/config").is_file());
        Ok(())
    }

    #[test]
    fn cleanup_refuses_a_replacement_and_protects_unrelated_files() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().to_owned());
        let private = [Handle::from_path(temp.path())?];
        for replace in [true, false] {
            let mut prepared = PreparedProject::new(&store, ruca_workspace::ProjectKind::Folder)?;
            let stage = Stage::pin(&mut prepared, &store, &private)?;
            let path = prepared.staging_path();
            fs::write(path.join("partial"), "clone")?;
            let independent = if replace {
                fs::rename(&path, path.with_file_name("old"))?;
                fs::create_dir(&path)?;
                path.join("keep")
            } else {
                path.with_file_name("keep")
            };
            fs::write(&independent, "added")?;
            drop(prepared);
            assert!(stage.cleanup(false).is_err());
            assert_eq!(fs::read_to_string(independent)?, "added");
            if replace {
                assert_eq!(
                    fs::read_to_string(path.with_file_name("old/partial"))?,
                    "clone"
                );
            } else {
                assert!(!path.exists());
            }
        }
        Ok(())
    }
}
