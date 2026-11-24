//! Read only the selected project's local Git ref storage. External configuration stays private.
use super::{DENIED, Fault, IO};
use cap_std::fs::Dir;
use git2::{ConfigLevel, ErrorCode, Repository};
use orca_workspace::hook_inspection::source::refs::{self, Refs};
use orca_workspace::repo_hooks::read_single_config;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn empty() -> Value {
    json!({"defaultBaseRef":null,"remoteCount":0})
}

pub(super) fn subdir(dir: &Dir, name: &str) -> Result<Option<Dir>, Fault> {
    refs::subdir(dir, name).map_err(|_| DENIED)
}
pub(super) fn ref_file(dir: &Dir, name: &str, limit: usize) -> Result<Option<String>, Fault> {
    refs::ref_file(dir, name, limit).map_err(|_| DENIED)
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
    let refs = Refs::open(repo.object_format(), admin).map_err(|_| DENIED)?;
    let mut base = None;
    if let Some(raw) = refs.read("refs/remotes/origin/HEAD").map_err(|_| DENIED)?
        && let Some(target) = raw.strip_prefix("ref: ")
        && refs.target(target).map_err(|_| DENIED)?.is_some()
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
            if refs.target(name).map_err(|_| DENIED)?.is_some() {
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
    let refs = Refs::open(repo.object_format(), admin).map_err(|_| DENIED)?;
    let mut canonical = name.to_owned();
    let id = if name == "HEAD" {
        refs.head().map_err(|_| DENIED)?
    } else if let Some(id) = refs.oid(name) {
        Some(id)
    } else if name.starts_with("refs/") {
        if !["refs/heads/", "refs/tags/", "refs/remotes/"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            return Err(INVALID);
        }
        refs.target(name).map_err(|_| DENIED)?
    } else {
        let mut id = None;
        for prefix in ["refs/heads/", "refs/remotes/", "refs/tags/"] {
            let qualified = format!("{prefix}{name}");
            if let Some(found) = refs.target(&qualified).map_err(|_| DENIED)? {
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
