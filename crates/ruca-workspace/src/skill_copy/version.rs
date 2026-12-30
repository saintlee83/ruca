//! A bounded review of a bot's managed plugin directory. This reads every entry that
//! deletion would take, including files that are normally left out when copying a skill.
use super::{
    Dir, MAX_BYTES, MAX_DEPTH, MAX_ENTRIES, Path, ambient_authority, executable, invalid, io,
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::OpenOptions;
use sha2::{Digest, Sha256};
use std::io::Read;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderVersion {
    digest: [u8; 32],
    /// The names of the copies, including manual skills of a bot whose provider changed.
    pub names: Vec<String>,
}

fn unknown() -> io::Error {
    invalid(
        "This bot's skills folder contains a link or an unexpected file. Review it in your file manager before deleting the bot.",
    )
}

struct Scan {
    hash: Sha256,
    names: Vec<String>,
    entries: usize,
    bytes: u64,
}

impl Scan {
    fn add(&mut self, dir: &Dir, under: &Path, depth: usize) -> io::Result<()> {
        if depth > MAX_DEPTH + 3 {
            return Err(unknown());
        }
        let mut names = vec![];
        for child in dir.entries()? {
            self.entries += 1;
            if self.entries > 16 * MAX_ENTRIES {
                return Err(unknown());
            }
            names.push(child?.file_name());
        }
        names.sort();
        for name in names {
            if crate::spelling::is_git(&name) {
                return Err(unknown());
            }
            let meta = dir.symlink_metadata(&name)?;
            let path = under.join(&name);
            let raw = path.as_os_str().as_encoded_bytes();
            self.hash.update((raw.len() as u64).to_le_bytes());
            self.hash.update(raw);
            self.hash
                .update([u8::from(meta.is_dir()), u8::from(executable(&meta))]);
            let relative = path.strip_prefix("gemini-manual").unwrap_or(&path);
            if meta.is_dir() {
                if relative.parent() == Some(Path::new("skills")) {
                    self.names.push(path.display().to_string());
                } else if !(relative.as_os_str().is_empty()
                    || relative == Path::new("skills")
                    || relative == Path::new(".claude-plugin")
                    || relative.starts_with("skills"))
                {
                    return Err(unknown());
                }
                self.add(&dir.open_dir_nofollow(&name)?, &path, depth + 1)?;
                continue;
            }
            if !meta.is_file()
                || (!relative.starts_with("skills")
                    && relative != Path::new(".claude-plugin/plugin.json")
                    && name != ".DS_Store")
            {
                return Err(unknown());
            }
            let mut options = OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            #[cfg(unix)]
            cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
            let mut file = dir.open_with(&name, &options)?;
            let stamp = file.metadata()?;
            if !stamp.is_file()
                || stamp.len() > MAX_BYTES
                || stamp.len() > 16 * MAX_BYTES - self.bytes
            {
                return Err(unknown());
            }
            self.hash.update(stamp.len().to_le_bytes());
            let mut left = stamp.len();
            let mut buffer = [0u8; 16384];
            while left > 0 {
                let size = left.min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..size])?;
                self.hash.update(&buffer[..size]);
                left -= size as u64;
            }
            if file.read(&mut buffer[..1])? != 0
                || stamp.modified()? != file.metadata()?.modified()?
            {
                return Err(unknown());
            }
            self.bytes += stamp.len();
        }
        Ok(())
    }
}

pub fn folder_version(folder: &Path) -> io::Result<Option<FolderVersion>> {
    match folder.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_dir() => return Err(unknown()),
        _ => {}
    }
    let parent = Dir::open_ambient_dir(folder.parent().ok_or_else(unknown)?, ambient_authority())?;
    let dir = parent.open_dir_nofollow(folder.file_name().ok_or_else(unknown)?)?;
    let mut state = Scan {
        hash: Sha256::new(),
        names: vec![],
        entries: 0,
        bytes: 0,
    };
    state.add(&dir, Path::new(""), 0)?;
    Ok(Some(FolderVersion {
        digest: state.hash.finalize().into(),
        names: state.names,
    }))
}
