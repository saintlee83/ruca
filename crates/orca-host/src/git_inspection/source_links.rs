//! Produce web links from the selected checkout's direct fetch origin.
use super::{Answer, BAD, DENIED, Fault, Grants, INVALID, oid};
use cap_std::fs::Dir;
use git2::{ConfigLevel, Repository};
use orca_workspace::{Store, repo_hooks::read_single_config};
use serde_json::{Value, json};

// Include files and global config belong to the Git user's other contexts.
pub(crate) fn direct_origin(repo: &Repository, common: &Dir) -> Result<Option<String>, Fault> {
    let snapshot = || {
        read_single_config(common, "config", 1024 * 1024)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)
    };
    let before = snapshot()?;
    let cfg = repo
        .config()
        .and_then(|c| c.open_level(ConfigLevel::Local))
        .map_err(|_| DENIED)?;
    let mut entries = cfg
        .entries(Some("^remote\\.origin\\.url$"))
        .map_err(|_| DENIED)?;
    let mut origin = None;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|_| DENIED)?;
        if entry.include_depth() == 0 {
            let value = std::str::from_utf8(entry.value_bytes()).map_err(|_| DENIED)?;
            if origin.replace(value.to_owned()).is_some() {
                return Err(DENIED);
            }
        }
    }
    if before != snapshot()? {
        return Err(DENIED);
    }
    Ok(origin)
}

impl Grants {
    pub fn commit_link(&self, store: &Store, params: &Value) -> Answer {
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let sha = params["sha"].as_str().ok_or(INVALID)?;
        let pin = self
            .0
            .iter()
            .find(|pin| pin.share.matches(selector))
            .ok_or(DENIED)?;
        pin.share.active(store)?;
        let repo = pin.repository()?;
        oid(&repo, sha)?;
        let common = Dir::from_std_file(pin.common.as_file().try_clone().map_err(|_| BAD)?);
        let origin = direct_origin(&repo, &common)?;
        let result = orca_workspace::index::hosted::format_commit_url(origin.as_deref(), sha)
            .map_err(|_| INVALID)?;
        pin.share.active(store)?;
        pin.repository()?;
        Ok(json!(result))
    }
}
