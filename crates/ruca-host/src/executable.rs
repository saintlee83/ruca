//! Keep an operator-selected executable bound to its original file and contents.
use crate::shares::{DENIED, Fault};
use anyhow::{Result, ensure};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) struct Executable {
    path: PathBuf,
    file: same_file::Handle,
    digest: ring::digest::Digest,
}

impl Executable {
    pub(super) fn open<'a>(
        path: &Path,
        roots: impl Iterator<Item = &'a Path>,
        writes: [&'a crate::shares::Shares; 4],
    ) -> Result<Self> {
        ensure!(
            path.is_absolute(),
            "Select an absolute path to an installed executable"
        );
        let path = path.canonicalize()?;
        ruca_sessions::approved_installation(&path)?;
        for dir in roots.chain(
            writes
                .iter()
                .flat_map(|s| s.0.iter().map(|d| d.path.as_path())),
        ) {
            ensure!(
                !path.starts_with(dir),
                "Install the executable outside shared writable and execution directories"
            );
        }
        let file = same_file::Handle::from_path(&path)?;
        let digest = Self::hash(&path)?;
        Ok(Self { path, file, digest })
    }

    fn hash(path: &Path) -> io::Result<ring::digest::Digest> {
        use std::io::Read as _;
        let mut f = std::fs::File::open(path)?;
        let mut buf = vec![0; 65536];
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        loop {
            let count = f.read(&mut buf)?;
            if count == 0 {
                break;
            }
            digest.update(&buf[..count]);
        }
        Ok(digest.finish())
    }

    pub(super) fn check(&self) -> Result<&Path, Fault> {
        ruca_sessions::approved_installation(&self.path).map_err(|_| DENIED)?;
        if same_file::Handle::from_path(&self.path).map_err(|_| DENIED)? != self.file
            || Self::hash(&self.path).map_err(|_| DENIED)?.as_ref() != self.digest.as_ref()
        {
            return Err(DENIED);
        }
        Ok(&self.path)
    }
}
