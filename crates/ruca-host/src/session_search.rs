//! Project and workspace search scopes resolve on the host that owns the session catalog.
use crate::{
    Host,
    shares::{DENIED, Fault, INVALID, guard_wsl},
};
use ruca_sessions::chat::vault::runtime_search::Request;
use serde_json::Value;
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const UNAVAILABLE: Fault = (
    "session_search_unavailable",
    "Could not access the session search index",
);

fn paths(host: &Host, within: &Value) -> Result<Vec<String>, Fault> {
    let obj = within.as_object().filter(|v| v.len() == 2).ok_or(INVALID)?;
    let (project, field, limit) = match obj.get("kind").and_then(Value::as_str) {
        Some("project") => (true, "projectKey", 1024),
        Some("workspace") => (false, "worktreeId", 8192),
        _ => return Err(INVALID),
    };
    let id = obj
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= limit)
        .ok_or(INVALID)?;
    if let Some(folder) = (!project).then(|| id.strip_prefix("folder:")).flatten() {
        let rows = host.store.folders().map_err(|_| UNAVAILABLE)?.rows;
        return Ok(rows
            .into_iter()
            .filter(|f| f.id == folder)
            .filter_map(|f| f.folder_path.to_str().map(str::to_owned))
            .collect());
    }
    let (repo, tree) = if project {
        (
            id.strip_prefix("project:repo:")
                .or_else(|| id.strip_prefix("repo:")),
            None,
        )
    } else {
        let id = id.strip_prefix("worktree:").unwrap_or(id);
        match id.split_once("::") {
            Some((repo, path)) => (Some(repo), Some(path)),
            None => (None, None),
        }
    };
    let Some(repo) = repo else {
        return Ok(Vec::new());
    };
    let Some(project) = host
        .store
        .list()
        .map_err(|_| UNAVAILABLE)?
        .into_iter()
        .find(|p| p.runtime_id() == repo)
    else {
        return Ok(Vec::new());
    };
    if guard_wsl(&project.path).is_err() {
        return Ok(Vec::new());
    }
    let mut registered = vec![project.path.clone()];
    if tree.is_none() || tree.is_some_and(|p| std::path::Path::new(p) != project.path) {
        let rows = host
            .store
            .listed_workspace_metadata(&project, true)
            .map_err(|_| UNAVAILABLE)?;
        registered.extend(rows.into_iter().map(|(w, _, _)| w.path));
    }
    registered.sort();
    registered.dedup();
    Ok(registered
        .into_iter()
        .filter(|p| tree.is_none_or(|t| p.as_path() == Path::new(t)))
        .filter_map(|p| p.to_str().map(str::to_owned))
        .collect())
}

/// Indexes the rest on a thread of its own, one at a time, so that no caller waits for it. An
/// interrupted one goes on with the next request.
fn index_messages(host: &Host) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let folder = host.store.profile_dir().to_owned();
    std::thread::spawn(move || {
        let done = ruca_sessions::Store::at(&folder)
            .and_then(|store| store.chats()?.index_messages(|_, _| true));
        if let Err(error) = done {
            eprintln!("Could not index the sessions: {error}");
        }
        RUNNING.store(false, Ordering::Release);
    });
}

pub(super) fn query(host: &Host, method: &str, params: Value) -> Result<Value, Fault> {
    let allowed = match method {
        "aiVault.searchSessions" => host.share_session_search,
        "aiVault.searchStatus" => host.share_session_search || host.manage_session_search,
        "aiVault.setSearchEnabled" => host.manage_session_search,
        _ => false,
    };
    if !allowed {
        return Err(DENIED);
    }
    let chats = ruca_sessions::Store::at(host.store.profile_dir())
        .and_then(|s| s.chats())
        .map_err(|_| UNAVAILABLE)?;
    let answer = match method {
        "aiVault.searchSessions" => {
            let req: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
            let scope = req.within.as_ref().map(|v| paths(host, v)).transpose()?;
            chats.runtime_search(req, scope.as_deref())
        }
        "aiVault.searchStatus" if params.as_object().is_some_and(|obj| obj.is_empty()) => {
            chats.vault_search_status()
        }
        "aiVault.setSearchEnabled" if params.as_object().is_some_and(|obj| obj.len() == 1) => {
            chats.configure_vault_search(params["enabled"].as_bool().ok_or(INVALID)?)
        }
        _ => return Err(INVALID),
    }
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::InvalidInput {
            INVALID
        } else {
            UNAVAILABLE
        }
    })?;
    if answer["phase"] == "indexing" || answer["truncated"]["freshness"] == true {
        index_messages(host);
    }
    Ok(answer)
}
