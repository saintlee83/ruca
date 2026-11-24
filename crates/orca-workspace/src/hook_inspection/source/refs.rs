use super::unsafe_storage;
use crate::repo_hooks::read_single_config;
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use git2::Reference;
use std::io::{self, ErrorKind};
pub fn subdir(dir: &Dir, name: &str) -> io::Result<Option<Dir>> {
    match dir.open_dir_nofollow(name) {
        Ok(child) => {
            #[cfg(windows)]
            if cap_std::fs::MetadataExt::file_attributes(&child.dir_metadata()?) & 0x400 != 0 {
                return Err(unsafe_storage());
            }
            Ok(Some(child))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn ref_file(dir: &Dir, name: &str, limit: usize) -> io::Result<Option<String>> {
    match read_single_config(dir, name, limit)? {
        Some(text) => Ok(Some(text)),
        None if matches!(dir.symlink_metadata(name), Err(e) if e.kind()==ErrorKind::NotFound) => {
            Ok(None)
        }
        None => Err(unsafe_storage()),
    }
}

pub struct Refs {
    admin: Dir,
    packed: String,
    format: git2::ObjectFormat,
}
impl Refs {
    pub fn open(format: git2::ObjectFormat, admin: Dir) -> io::Result<Self> {
        Ok(Self {
            packed: ref_file(&admin, "packed-refs", 4 * 1024 * 1024)?.unwrap_or_default(),
            admin,
            format,
        })
    }
    pub fn read(&self, name: &str) -> io::Result<Option<String>> {
        if !name.starts_with("refs/")
            || !Reference::is_valid_name(name)
            || name.len() > 1024
            || name.split('/').count() > 32
        {
            return Ok(None);
        }
        let mut dir = self.admin.try_clone()?;
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                // A directory containing nested branches is not itself a loose ref.
                if !dir.symlink_metadata(part).is_ok_and(|m| m.is_dir())
                    && let Some(value) = ref_file(&dir, part, 2048)?
                {
                    return Ok(Some(value.trim_end().to_owned()));
                }
            } else if dir.symlink_metadata(part).is_ok_and(|m| m.is_file()) {
                // A branch at this prefix prevents a loose child branch.
                break;
            } else if let Some(child) = subdir(&dir, part)? {
                dir = child;
            } else {
                break;
            }
        }
        Ok(self
            .packed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(_, key)| *key == name)
            .map(|(oid, _)| oid.to_owned()))
    }

    pub fn oid(&self, value: &str) -> Option<git2::Oid> {
        git2::Oid::from_str_ext(value, self.format)
            .ok()
            .filter(|id| id.to_string().eq_ignore_ascii_case(value))
    }

    pub fn target(&self, name: &str) -> io::Result<Option<git2::Oid>> {
        let mut next = name.to_owned();
        for _ in 0..10 {
            let Some(value) = self.read(&next)? else {
                break;
            };
            match value.strip_prefix("ref: ") {
                Some(target) => next = target.to_owned(),
                None => return Ok(self.oid(&value)),
            }
        }
        Ok(None)
    }

    pub fn head(&self) -> io::Result<Option<git2::Oid>> {
        let Some(value) = ref_file(&self.admin, "HEAD", 2048)? else {
            return Ok(None);
        };
        let value = value.trim_end();
        if let Some(target) = value.strip_prefix("ref: ") {
            self.target(target)
        } else {
            Ok(self.oid(value))
        }
    }
}
