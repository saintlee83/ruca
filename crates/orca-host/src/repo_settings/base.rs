//! Read only the selected project's local Git ref storage. External configuration stays private.
use super::{DENIED, Fault, IO};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use git2::{ConfigLevel, ErrorCode, Reference, Repository};
use orca_workspace::repo_hooks::read_single_config;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io::ErrorKind};

pub(super) fn empty() -> Value {
    json!({"defaultBaseRef":null,"remoteCount":0})
}

fn subdir(dir: &Dir, name: &str) -> Result<Option<Dir>, Fault> {
    match dir.open_dir_nofollow(name) {
        Ok(child) => {
            #[cfg(windows)]
            if cap_std::fs::MetadataExt::file_attributes(&child.dir_metadata().map_err(|_| DENIED)?)
                & 0x400
                != 0
            {
                return Err(DENIED);
            }
            Ok(Some(child))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(DENIED),
    }
}

struct Refs {
    admin: Dir,
    packed: String,
    format: git2::ObjectFormat,
}
impl Refs {
    fn read(&self, name: &str) -> Result<Option<String>, Fault> {
        if !name.starts_with("refs/")
            || !Reference::is_valid_name(name)
            || name.len() > 1024
            || name.split('/').count() > 32
        {
            return Ok(None);
        }
        let mut dir = self.admin.try_clone().map_err(|_| DENIED)?;
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                if let Some(value) = read_single_config(&dir, part, 2048).map_err(|_| DENIED)? {
                    return Ok(Some(value.trim_end().to_owned()));
                }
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

    fn exists(&self, name: &str) -> Result<bool, Fault> {
        let mut next = name.to_owned();
        for _ in 0..10 {
            let Some(value) = self.read(&next)? else {
                return Ok(false);
            };
            match value.strip_prefix("ref: ") {
                Some(target) => next = target.to_owned(),
                None => {
                    return Ok(git2::Oid::from_str_ext(&value, self.format)
                        .is_ok_and(|oid| oid.to_string() == value.to_ascii_lowercase()));
                }
            }
        }
        Ok(false)
    }
}

fn remote_count(repo: &Repository, admin: &Dir) -> Result<usize, Fault> {
    // Count named local sections including fetch-only remotes. Never expose names/URLs, global
    // entries or values reached by an include in another directory.
    let initial = read_single_config(admin, "config", 1024 * 1024)
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    let config = repo
        .config()
        .and_then(|c| c.open_level(ConfigLevel::Local))
        .map_err(|_| IO)?;
    let mut names = BTreeSet::new();
    let mut vars = match config.entries(Some("^remote\\..*\\..*$")) {
        Ok(vars) => vars,
        Err(e) if e.code() == ErrorCode::NotFound => return Ok(0),
        Err(_) => return Err(IO),
    };
    while let Some(entry) = vars.next() {
        let entry = entry.map_err(|_| IO)?;
        if entry.include_depth() == 0
            && let Some(remote_key) = entry.name_bytes().strip_prefix(b"remote.")
            && let Some(end) = remote_key.iter().rposition(|&b| b == b'.')
            && end != 0
        {
            names.insert(remote_key[..end].to_owned());
        }
    }
    if read_single_config(admin, "config", 1024 * 1024)
        .map_err(|_| DENIED)?
        .as_ref()
        != Some(&initial)
    {
        return Err(DENIED);
    }
    Ok(names.len())
}

pub(super) fn read(repo: &Repository, admin: Dir) -> Result<Value, Fault> {
    let count = remote_count(repo, &admin)?;
    let refs = Refs {
        packed: read_single_config(&admin, "packed-refs", 4 * 1024 * 1024)
            .map_err(|_| DENIED)?
            .unwrap_or_default(),
        admin,
        format: repo.object_format(),
    };
    let mut base = None;
    if let Some(raw) = refs.read("refs/remotes/origin/HEAD")?
        && let Some(target) = raw.strip_prefix("ref: ")
        && refs.exists(target)?
    {
        base = Some(
            target
                .strip_prefix("refs/remotes/")
                .unwrap_or(target)
                .to_owned(),
        );
    }
    if base.is_none() {
        for (name, short) in [
            ("refs/remotes/origin/main", "origin/main"),
            ("refs/remotes/origin/master", "origin/master"),
            ("refs/heads/main", "main"),
            ("refs/heads/master", "master"),
        ] {
            if refs.exists(name)? {
                base = Some(short.to_owned());
                break;
            }
        }
    }
    Ok(json!({"defaultBaseRef":base,"remoteCount":count}))
}
