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

pub(super) fn subdir(dir: &Dir, name: &str) -> Result<Option<Dir>, Fault> {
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

pub(super) fn ref_file(dir: &Dir, name: &str, limit: usize) -> Result<Option<String>, Fault> {
    match read_single_config(dir, name, limit).map_err(|_| DENIED)? {
        Some(text) => Ok(Some(text)),
        None if matches!(dir.symlink_metadata(name), Err(e) if e.kind()==ErrorKind::NotFound) => {
            Ok(None)
        }
        None => Err(DENIED),
    }
}

struct Refs {
    admin: Dir,
    packed: String,
    format: git2::ObjectFormat,
}
impl Refs {
    fn open(repo: &Repository, admin: Dir) -> Result<Self, Fault> {
        Ok(Self {
            packed: ref_file(&admin, "packed-refs", 4 * 1024 * 1024)?.unwrap_or_default(),
            admin,
            format: repo.object_format(),
        })
    }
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
                if let Some(value) = ref_file(&dir, part, 2048)? {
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

    fn oid(&self, value: &str) -> Option<git2::Oid> {
        git2::Oid::from_str_ext(value, self.format)
            .ok()
            .filter(|id| id.to_string().eq_ignore_ascii_case(value))
    }

    fn target(&self, name: &str) -> Result<Option<git2::Oid>, Fault> {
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
}

pub(super) fn remote_names(repo: &Repository, admin: &Dir) -> Result<BTreeSet<Vec<u8>>, Fault> {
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
        Err(e) if e.code() == ErrorCode::NotFound => return Ok(BTreeSet::new()),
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
    Ok(names)
}

pub(super) fn read(repo: &Repository, admin: Dir) -> Result<Value, Fault> {
    let count = remote_names(repo, &admin)?.len();
    let refs = Refs::open(repo, admin)?;
    let mut base = None;
    if let Some(raw) = refs.read("refs/remotes/origin/HEAD")?
        && let Some(target) = raw.strip_prefix("ref: ")
        && refs.target(target)?.is_some()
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
            if refs.target(name)?.is_some() {
                base = Some(short.to_owned());
                break;
            }
        }
    }
    Ok(json!({"defaultBaseRef":base,"remoteCount":count}))
}

/// Resolve only names in the primary's pinned ref storage. Never pass a remote revision expression
/// to Git; worktree creation will resolve the stored branch or tag again when the owner uses it.
pub(super) fn check_selected(repo: &Repository, admin: Dir, name: &str) -> Result<String, Fault> {
    use crate::shares::INVALID;
    if name.is_empty() || name.starts_with('-') || name.len() > 1024 {
        return Err(INVALID);
    }
    let refs = Refs::open(repo, admin)?;
    let mut canonical = name.to_owned();
    let id = if name == "HEAD" {
        let head = read_single_config(&refs.admin, "HEAD", 2048)
            .map_err(|_| DENIED)?
            .ok_or(INVALID)?;
        let head = head.trim_end();
        match head.strip_prefix("ref: ") {
            Some(target) => refs.target(target)?,
            None => refs.oid(head),
        }
    } else if let Some(id) = refs.oid(name) {
        Some(id)
    } else if name.starts_with("refs/") {
        if !["refs/heads/", "refs/tags/", "refs/remotes/"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            return Err(INVALID);
        }
        refs.target(name)?
    } else {
        let mut id = None;
        for prefix in ["refs/heads/", "refs/remotes/", "refs/tags/"] {
            let qualified = format!("{prefix}{name}");
            if let Some(found) = refs.target(&qualified)? {
                if id.replace(found).is_some() {
                    return Err(("ref_ambiguous", "Choose a fully qualified branch or tag"));
                }
                canonical = qualified;
            }
        }
        id
    }
    .ok_or(INVALID)?;
    repo.find_object(id, None)
        .and_then(|o| o.peel_to_commit())
        .map_err(|_| INVALID)?;
    Ok(canonical)
}
