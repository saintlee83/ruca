//! Read-only, account- and checkout-scoped TCP listener observations.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) mod page;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod stop;
use crate::{
    catalog::{repo_id, worktree_name},
    files,
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::{Result, ensure};
use ruca_workspace::{Project, ProjectKind, Store, Workspace};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) use stop::Stops;

struct Grant {
    share: Share,
    project: Project,
    registration: String,
    git_admin: Option<Handle>,
}

fn git_admin(path: &Path) -> Result<Handle, Fault> {
    let repo = git2::Repository::open_ext(
        path,
        git2::RepositoryOpenFlags::NO_SEARCH,
        std::iter::empty::<&Path>(),
    )
    .map_err(|_| DENIED)?;
    Handle::from_path(repo.path()).map_err(|_| DENIED)
}
impl Grant {
    fn current(&self, store: &Store) -> Result<(Workspace, BTreeSet<PathBuf>), Fault> {
        files::check_root(&self.share)?;
        if !store
            .repo_settings_grant_active(&self.project, &self.registration)
            .map_err(|_| DENIED)?
            || self
                .git_admin
                .as_ref()
                .is_some_and(|before| git_admin(&self.share.path).as_ref() != Ok(before))
        {
            return Err(DENIED);
        }
        let (workspace, nested) = self.share.active(store)?;
        Ok((workspace, nested.into_iter().collect()))
    }
}

pub(super) struct Grants {
    grants: Vec<Grant>,
    protected: Vec<Handle>,
    scan_lock: Mutex<()>,
}

impl Grants {
    pub(super) fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            paths.len() <= 16,
            "Choose at most 16 worktrees for port scans"
        );
        let shares = Shares::open(store, paths)?;
        let protected = files::validate_edits(&shares.0, store, credentials)?;
        let mut grants = Vec::new();
        let mut seen = BTreeSet::new();
        for share in shares.0 {
            if !seen.insert(share.path.clone()) {
                continue;
            }
            let project = store.get(&share.project)?;
            let git_admin =
                if project.kind == ProjectKind::Git {
                    Some(git_admin(&share.path).map_err(|_| {
                        anyhow::anyhow!("Cannot identify the selected Git worktree")
                    })?)
                } else {
                    None
                };
            let registration = store.grant_repo_settings(&project)?;
            grants.push(Grant {
                share,
                project,
                registration,
                git_admin,
            });
        }
        Ok(Self {
            grants,
            protected,
            scan_lock: Mutex::new(()),
        })
    }
    pub(super) fn scan(&self, store: &Store, method: &str, p: &Value) -> Result<Value, Fault> {
        if self.grants.is_empty() {
            return Err(DENIED);
        }
        let host = method == "workspacePorts.scanHost";
        let key = if host { "worktree" } else { "repoId" };
        let obj = p
            .as_object()
            .filter(|o| o.keys().all(|k| k == key))
            .ok_or(INVALID)?;
        let selector = obj
            .get(key)
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 4096)
                    .ok_or(INVALID)
            })
            .transpose()?;
        if host && selector.is_none() {
            return Err(INVALID);
        }
        let selected: Vec<_> = self
            .grants
            .iter()
            .filter(|g| {
                selector.is_none_or(|s| {
                    if host {
                        g.share.matches(s)
                    } else {
                        repo_id(&g.project) == s
                    }
                })
            })
            .collect();
        if selected.is_empty() {
            return Err(DENIED);
        }
        let _lock = self
            .scan_lock
            .try_lock()
            .map_err(|_| ("busy", "A workspace port scan is already in progress"))?;
        let mut ports = BTreeMap::new();
        let mut unavailable = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(18);
        // Capture all registered boundaries first and check them again before publishing any rows.
        let states = selected
            .iter()
            .map(|grant| grant.current(store))
            .collect::<Result<Vec<_>, _>>()?;
        for (grant, (workspace, _)) in selected.iter().zip(&states) {
            let root = &grant.share.path;
            let observed = || ruca_workspace::ports::list(store, root, Some(deadline));
            let first = observed();
            // Recheck the PID, socket and cwd together before exposing a row from independent OS snapshots.
            let rows = first.and_then(|first| {
                if first.is_empty() {
                    Ok(first)
                } else {
                    Ok(first.intersection(&observed()?).cloned().collect())
                }
            });
            let rows = rows.ok().filter(|_| std::time::Instant::now() <= deadline);
            let Some(rows) = rows else {
                ports.clear();
                unavailable =
                    Some("Could not obtain a current listener snapshot from the operating system.");
                break;
            };
            let scope = files::observed_cwd_filter(store, &grant.share, &self.protected)?;
            let name = store
                .project_metadata(&grant.project)
                .map_err(|_| DENIED)?
                .get(root)
                .and_then(|m| m.name.clone())
                .unwrap_or_else(|| worktree_name(&grant.project, workspace).to_owned());
            let owner = json!({"worktreeId":grant.share.id,"repoId":repo_id(&grant.project),"displayName":name,"path":root,"confidence":"cwd"});
            for row in rows {
                if !scope(&row.cwd) || row.port == 0 || row.pid == 0 {
                    continue;
                }
                insert_observation(&mut ports, &owner, row);
                if ports.len() > 512 {
                    return Err(("result_too_large", "Too many listeners for one response"));
                }
            }
        }
        for (grant, (_, nested)) in selected.into_iter().zip(states) {
            if grant.current(store)?.1 != nested {
                return Err(DENIED);
            }
        }
        let platform = match std::env::consts::OS {
            "windows" => "win32",
            "macos" => "darwin",
            os => os,
        };
        let scanned_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| DENIED)?
            .as_millis() as u64;
        let mut result = json!({"platform":platform,"scannedAt":scanned_at,"ports":ports.into_values().collect::<Vec<_>>()});
        if host {
            result["executionHostId"] = json!("local");
        }
        if let Some(reason) = unavailable {
            result["unavailableReason"] = json!(reason);
        }
        Ok(result)
    }
}

fn insert_observation(
    ports: &mut BTreeMap<(u16, String, u32), Value>,
    owner: &Value,
    row: ruca_workspace::ports::Listener,
) {
    let bind = row.address.as_str();
    let connect = match bind {
        "*" | "0.0.0.0" | "::" => "localhost",
        host => host,
    };
    let protocol = match row.port {
        443 | 8443 => "https",
        80 | 3000 | 3001 | 4200 | 5000 | 5173 | 5174 | 8000 | 8080 | 8888 => "http",
        _ => "unknown",
    };
    let key = (row.port, connect.to_owned(), row.pid);
    ports.entry(key).or_insert_with(||json!({"kind":"workspace","id":format!("{bind}:{}:{}",row.port,row.pid),"port":row.port,"pid":row.pid,
                    "bindHost":bind,"connectHost":connect,"protocol":protocol,"owner":owner}));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_ports_merges_wildcard_aliases_per_pid_and_port() {
        let mut result = BTreeMap::new();
        for (pid, address, port) in [
            (10, "0.0.0.0", 5173),
            (10, "::", 5173),
            (10, "*", 5173),
            (11, "::", 5173),
            (10, "::1", 8443),
        ] {
            insert_observation(
                &mut result,
                &json!({}),
                ruca_workspace::ports::Listener {
                    pid,
                    port,
                    address: address.into(),
                    cwd: PathBuf::new(),
                },
            );
        }
        assert_eq!(result.len(), 3);
        let wildcard = &result[&(5173, "localhost".into(), 10)];
        assert_eq!(wildcard["id"], "0.0.0.0:5173:10");
        assert_eq!(wildcard["protocol"], "http");
        assert_eq!(result[&(8443, "::1".into(), 10)]["protocol"], "https");
    }
}
