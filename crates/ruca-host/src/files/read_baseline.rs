//! A legacy files.write can consume only a complete editable read on this socket.
use super::{DENIED, Fault, UNREADABLE};
use cap_std::fs::{Dir, File};
use ring::digest::{SHA256, digest};
use same_file::Handle;
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

#[cfg(windows)]
mod held;
#[cfg(windows)]
pub(super) use held::{Pin, hold, retire};
#[cfg(not(windows))]
pub(super) type Pin = Handle;
#[cfg(not(windows))]
pub(super) use pin as hold;

const TTL: Duration = Duration::from_secs(120);
const MAX_READS: usize = 16;

pub(super) struct Version {
    workspace: String,
    path: String,
    file: Pin,
    bytes: [u8; 32],
    at: Instant,
}
impl Version {
    pub(super) fn matches(&self, file: &Handle, content: &[u8]) -> bool {
        self.file == *file && self.bytes.as_slice() == digest(&SHA256, content).as_ref()
    }
}
#[derive(Default)]
pub(crate) struct Reads(Mutex<VecDeque<Version>>);
impl Reads {
    pub(crate) fn expire(&self) {
        self.0.lock().unwrap().retain(|r| r.at.elapsed() < TTL)
    }
    pub(super) fn take(&self, workspace: &str, path: &str) -> Option<Version> {
        let mut entries = self.0.lock().unwrap();
        let index = entries
            .iter()
            .position(|r| r.workspace == workspace && r.path == path)?;
        entries.remove(index).filter(|r| r.at.elapsed() < TTL)
    }
    pub(super) fn record(
        &self,
        workspace: &str,
        path: &str,
        directory: &Dir,
        leaf: &str,
        file: &File,
        content: &[u8],
    ) -> Result<(), Fault> {
        let identity = hold(directory, leaf, file)?;
        let mut entries = self.0.lock().unwrap();
        if entries.len() == MAX_READS {
            entries.pop_front();
        }
        entries.push_back(Version {
            workspace: workspace.to_owned(),
            path: path.to_owned(),
            file: identity,
            bytes: digest(&SHA256, content).as_ref().try_into().unwrap(),
            at: Instant::now(),
        });
        Ok(())
    }
}

pub(super) fn pin(directory: &Dir, leaf: &str, file: &File) -> Result<Handle, Fault> {
    let identity = Handle::from_file(file.try_clone().map_err(|_| UNREADABLE)?.into_std())
        .map_err(|_| UNREADABLE)?;
    let now = super::single_regular(directory, leaf, false)?;
    if Handle::from_file(now.into_std()).map_err(|_| UNREADABLE)? != identity {
        return Err(DENIED);
    }
    #[cfg(windows)]
    let identity = {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::fs::{OpenOptions, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        let mut opts = OpenOptions::new();
        opts.access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .follow(FollowSymlinks::No);
        let pin = directory.open_with(leaf, &opts).map_err(|_| UNREADABLE)?;
        let pin = Handle::from_file(pin.into_std()).map_err(|_| UNREADABLE)?;
        if pin != identity {
            return Err(DENIED);
        }
        pin
    };
    Ok(identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prior_reads_are_bounded_and_expire() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())?;
        dir.write("doc", "text")?;
        let file = super::super::single_regular(&dir, "doc", false).unwrap();
        let reads = Reads::default();
        for i in 0..=MAX_READS {
            reads
                .record("project", &i.to_string(), &dir, "doc", &file, b"text")
                .unwrap();
        }
        assert!(reads.take("project", "0").is_none());
        assert!(reads.take("other", "1").is_none());
        reads.0.lock().unwrap().front_mut().unwrap().at = Instant::now() - TTL;
        reads.expire();
        assert!(reads.take("project", "1").is_none());
        assert!(reads.take("project", "2").is_some());
        Ok(())
    }
}
