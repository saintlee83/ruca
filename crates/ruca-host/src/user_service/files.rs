use anyhow::{Context, Result, bail, ensure};
use ring::digest::{SHA256, digest};
use rustix::fs::{CWD, OFlags, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use tempfile::Builder;

pub(super) fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

pub(super) fn directory(path: &Path, create: bool, private: bool) -> Result<()> {
    if create {
        match DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    let m = fs::symlink_metadata(path)
        .with_context(|| format!("Missing directory {}", path.display()))?;
    ensure!(
        m.is_dir()
            && path.canonicalize()? == path
            && m.uid() == uid()
            && m.mode() & 0o022 == 0
            && (!private || m.mode() & 0o7777 == 0o700),
        "Unsafe owner directory {}",
        path.display()
    );
    Ok(())
}

pub(super) fn private_file(path: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let m = f.metadata()?;
    ensure!(
        m.is_file() && m.uid() == uid() && m.nlink() == 1 && m.mode() & 0o7777 == 0o600,
        "Expected an owner-only regular file at {}",
        path.display()
    );
    Ok(f)
}

pub(super) fn bytes(file: File) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    file.take(65537).read_to_end(&mut v)?;
    ensure!(v.len() <= 65536, "Oversize service file");
    Ok(v)
}
pub(super) fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn absent_rename(from: &Path, to: &Path) -> io::Result<()> {
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}
pub(super) fn sync_dir(path: &Path) -> Result<()> {
    Ok(File::open(path)?.sync_all()?)
}

/// A staged inode is recorded before publication. Restarted installs never adopt a replacement.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Artifact {
    stage: String,
    device: u64,
    inode: u64,
    hash: Vec<u8>,
}
impl Artifact {
    pub fn existing(file: &File, data: &[u8]) -> Result<Self> {
        let m = file.metadata()?;
        Ok(Self {
            stage: format!(".ruca-service-{}", uuid::Uuid::new_v4()),
            device: m.dev(),
            inode: m.ino(),
            hash: digest(&SHA256, data).as_ref().into(),
        })
    }
    pub fn prepare(dir: &Path, data: &[u8]) -> Result<(Self, tempfile::NamedTempFile)> {
        let mut tmp = Builder::new().prefix(".ruca-service-").tempfile_in(dir)?;
        tmp.write_all(data)?;
        tmp.as_file().sync_all()?;
        let m = tmp.as_file().metadata()?;
        let a = Self {
            stage: tmp.path().file_name().unwrap().to_str().unwrap().into(),
            device: m.dev(),
            inode: m.ino(),
            hash: digest(&SHA256, data).as_ref().into(),
        };
        Ok((a, tmp))
    }
    fn staged(&self, path: &Path) -> Result<PathBuf> {
        ensure!(
            self.stage.starts_with(".ruca-service-")
                && Path::new(&self.stage).file_name().and_then(|s| s.to_str()) == Some(&self.stage),
            "Invalid service journal path"
        );
        Ok(path.with_file_name(&self.stage))
    }
    pub fn verify(&self, path: &Path) -> Result<Vec<u8>> {
        let f = private_file(path)?;
        let m = f.metadata()?;
        ensure!(
            (m.dev(), m.ino()) == (self.device, self.inode),
            "Service file was replaced: {}",
            path.display()
        );
        let b = bytes(f)?;
        ensure!(
            digest(&SHA256, &b).as_ref() == self.hash,
            "Service file changed: {}",
            path.display()
        );
        Ok(b)
    }
    pub fn publish(&self, path: &Path) -> Result<()> {
        let stage = self.staged(path)?;
        if !exists(path)? {
            self.verify(&stage)?;
            absent_rename(&stage, path)?;
            sync_dir(path.parent().unwrap())?;
        }
        self.verify(path)?;
        Ok(())
    }
    pub fn withdraw(&self, path: &Path) -> Result<()> {
        let stage = self.staged(path)?;
        if !exists(path)? {
            return Ok(());
        }
        self.verify(path)?;
        absent_rename(path, &stage)?;
        if let Err(e) = self.verify(&stage) {
            if absent_rename(&stage, path).is_err() {
                bail!(
                    "Replacement preserved at {} after a concurrent change",
                    stage.display()
                );
            }
            return Err(e);
        }
        sync_dir(path.parent().unwrap())
    }
    pub fn discard_stage(&self, path: &Path) -> Result<()> {
        let stage = self.staged(path)?;
        if exists(&stage)? {
            self.verify(&stage)?;
            fs::remove_file(&stage)?;
            sync_dir(path.parent().unwrap())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[test]
    fn interrupted_publication_retries_and_replacements_are_preserved() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join("runtime.link");
        let (artifact, stage) = Artifact::prepare(dir, b"original pairing").unwrap();
        stage.keep().unwrap();
        let artifact: Artifact =
            serde_json::from_slice(&serde_json::to_vec(&artifact).unwrap()).unwrap();
        fs::write(&target, b"foreign").unwrap();
        assert!(artifact.publish(&target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"foreign");
        fs::remove_file(&target).unwrap();
        artifact.publish(&target).unwrap();
        artifact.publish(&target).unwrap();
        fs::rename(&target, dir.join("original")).unwrap();
        fs::copy(dir.join("original"), &target).unwrap();
        assert!(artifact.withdraw(&target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original pairing");
        fs::remove_file(&target).unwrap();
        fs::rename(dir.join("original"), &target).unwrap();
        artifact.withdraw(&target).unwrap();
        artifact.withdraw(&target).unwrap();
        artifact.discard_stage(&target).unwrap();
        assert!(!exists(&target).unwrap());
    }
    #[test]
    fn rejects_loose_files_links_and_modified_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("runtime.link");
        let (artifact, stage) = Artifact::prepare(dir.path(), b"secret").unwrap();
        stage.keep().unwrap();
        artifact.publish(&target).unwrap();
        fs::hard_link(&target, dir.path().join("duplicate")).unwrap();
        assert!(artifact.verify(&target).is_err());
        fs::remove_file(dir.path().join("duplicate")).unwrap();
        symlink(&target, dir.path().join("symbolic")).unwrap();
        assert!(private_file(&dir.path().join("symbolic")).is_err());
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(private_file(&target).is_err());
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&target, b"edited").unwrap();
        assert!(artifact.withdraw(&target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"edited");
    }
}
