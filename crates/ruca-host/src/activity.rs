use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

/// Session cwd values are already canonical. Match the workspace's Windows
/// spelling without resolving a path that may have since been replaced.
fn registered<'a>(paths: &'a HashSet<PathBuf>, cwd: &Path) -> Option<&'a PathBuf> {
    #[cfg(windows)]
    if let Some(path) = paths.get(dunce::simplified(cwd)) {
        return Some(path);
    }
    paths.get(cwd)
}

pub(super) fn list(store: &Store) -> io::Result<Value> {
    let mut paths = HashSet::new();
    for p in store.list()? {
        if ruca_workspace::reach::there(&p.path)? {
            paths.extend(store.workspaces(&p, false)?.into_iter().map(|w| w.path));
        }
    }
    let sessions = ruca_sessions::Store::open_default()?;
    let mut items = Vec::new();
    for s in sessions.list()? {
        if let Some(path) = registered(&paths, &s.cwd) {
            items.push(json!({"id":s.id,"displayName":"Terminal","kind":"terminal","path":path,"state":s.state,"createdAt":s.created_ms}));
        }
    }
    for c in sessions.chats()?.list()? {
        if let Some(path) = registered(&paths, &c.cwd) {
            items.push(json!({"id":c.id,"displayName":c.provider,"kind":"chat","path":path,"state":"conversation","createdAt":c.created_ms}));
        }
    }
    items.sort_by_key(|v| std::cmp::Reverse(v["createdAt"].as_u64()));
    let count = items.len();
    items.truncate(512);
    Ok(json!({"items":items,"totalCount":count,"truncated":count>512}))
}
