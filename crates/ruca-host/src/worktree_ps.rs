//! The paired worktree.ps catalog is restricted to explicitly granted launch directories.
pub(crate) mod marks;
use crate::shares::{DENIED, Fault, INVALID, Share, Shares};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::digest;
use ruca_sessions::activity::{self, Activity};
use ruca_workspace::{Project, ProjectKind, Store, Workspace};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
};

const UNAVAILABLE: Fault = (
    "activity_unavailable",
    "Could not inspect workspace activity",
);
pub(super) struct Grant {
    pub share: Share,
    pub project: Project,
    generation: Option<String>,
}
impl Grant {
    pub fn capture(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
        for_peer: bool,
    ) -> Result<Vec<Self>> {
        Ok(Self::capture_protected(store, paths, credentials, for_peer)?.0)
    }

    pub fn capture_protected(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
        for_peer: bool,
    ) -> Result<(Vec<Self>, Vec<same_file::Handle>)> {
        ensure!(
            paths.len() <= 256,
            "Choose up to 256 worktrees for activity summaries"
        );
        let shares = Shares::open(store, paths)?;
        let protected = crate::files::validate_edits(&shares.0, store, credentials)?;
        let mut grants = Vec::new();
        for share in shares.0 {
            if grants.iter().any(|g: &Grant| g.share.id == share.id) {
                continue;
            }
            let project = store.get(&share.project)?;
            let generation = if for_peer {
                Some(store.grant_repo_settings(&project)?)
            } else {
                store.repo_settings_registration(&project)?
            };
            grants.push(Grant {
                share,
                project,
                generation,
            });
        }
        Ok((grants, protected))
    }

    pub fn hold_registration(&self, store: &Store) -> std::io::Result<std::fs::File> {
        let denied = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        store
            .hold_repo_settings_grant(
                &self.project,
                self.generation.as_deref().ok_or_else(denied)?,
            )?
            .ok_or_else(denied)
    }

    pub fn active(&self, store: &Store) -> Result<Workspace, Fault> {
        crate::files::check_root(&self.share)?;
        let (w, _) = self.share.active(store)?;
        (store
            .repo_settings_registration(&self.project)
            .map_err(|_| DENIED)?
            == self.generation)
            .then_some(w)
            .ok_or(DENIED)
    }
}
pub(super) struct Grants {
    grants: Vec<Grant>,
    recent: Mutex<VecDeque<(String, Vec<String>)>>,
}
impl Grants {
    pub fn enabled(&self) -> bool {
        !self.grants.is_empty()
    }
    pub fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        let grants = Grant::capture(store, paths, credentials, true)?;
        Ok(Self {
            grants,
            recent: Mutex::default(),
        })
    }
    pub fn query(
        &self,
        store: &Store,
        params: &Value,
        marks: Option<&marks::Grants>,
    ) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p = params.as_object().ok_or(INVALID)?;
        if p.iter().any(|(k, v)| match k.as_str() {
            "limit" => v.as_u64().is_none_or(|n| n == 0),
            "afterSnapshotId" => {
                !v.is_null() && v.as_str().is_none_or(|s| s.is_empty() || s.len() > 128)
            }
            "acceptRowDelta" | "supportsWorktreeVisibilitySourceDefaults" | "includeAgentWait" => {
                v != true
            }
            _ => true,
        }) {
            return Err(INVALID);
        }
        let limit = params["limit"].as_u64().unwrap_or(200);
        let active: Vec<_> = self
            .grants
            .iter()
            .filter_map(|g| g.active(store).ok().map(|w| (g, w)))
            .collect();
        let directories: Vec<_> = active
            .iter()
            .map(|(g, _)| (g.share.session_cwd.as_path(), g.share.directory()))
            .collect();
        let activities =
            activity::workspaces(store.profile_dir(), &directories).map_err(|_| UNAVAILABLE)?;
        let selected = store
            .selected_workspace()
            .ok()
            .map(|(p, w)| (p.path, w.path));
        let mut rows = Vec::with_capacity(active.len());
        let mut parents = BTreeMap::new();
        for ((grant, workspace), activity) in active.iter().zip(activities) {
            let m = store
                .workspace_metadata(&grant.project, workspace, Default::default())
                .map_err(|_| UNAVAILABLE)?;
            let parent = m
                .parent
                .as_deref()
                .and_then(|path| {
                    active
                        .iter()
                        .find(|(g, w)| g.share.project == grant.share.project && w.path == path)
                })
                .map(|(g, _)| &g.share.id);
            if let Some(parent) = parent {
                parents
                    .entry(parent)
                    .or_insert_with(Vec::new)
                    .push(&grant.share.id);
            }
            let name = m
                .name
                .as_deref()
                .unwrap_or_else(|| crate::catalog::worktree_name(&grant.project, workspace));
            let branch = workspace.branch.as_deref().unwrap_or("");
            let is_active = selected
                .as_ref()
                .is_some_and(|(p, w)| p == &grant.project.path && w == &workspace.path);
            let mut row = json!({"worktreeId":grant.share.id,"hostId":"local","repoId":crate::catalog::repo_id(&grant.project),"repo":grant.project.name,
                "workspaceKind":if grant.project.kind==ProjectKind::Git {"git"} else {"folder-workspace"},"path":workspace.path,"branch":branch,
                "isArchived":false,"isMainWorktree":workspace.is_main,"parentWorktreeId":parent,"childWorktreeIds":[],"displayName":name,
                "workspaceStatus":m.status.as_deref().unwrap_or("in-progress"),"sortOrder":m.runtime_sort_order.or(m.order).unwrap_or(0),"linkedIssue":null,"linkedPR":null,
                "linkedLinearIssue":null,"linkedGitLabMR":null,"linkedGitLabIssue":null,"comment":m.comment,"isPinned":m.pinned,"unread":m.unread,"isActive":is_active});
            let state = marks
                .map(|m| m.for_row(store, grant, &activity.agents))
                .transpose()?
                .flatten();
            let has_activity = activity.live_terminals > 0
                || activity.unverifiable_terminals > 0
                || activity
                    .agents
                    .iter()
                    .any(|a| state.as_ref().is_none_or(|s| !s.flags(a).1));
            let priority = Reverse((
                m.pinned,
                m.unread,
                has_activity,
                activity.last_output_at,
                activity.live_terminals,
            ));
            // The upstream scalar fields can represent one chosen item of each kind.
            let refs = store
                .references(&grant.project.path, &workspace.path)
                .map_err(|_| UNAVAILABLE)?;
            for (provider, kind, field) in [
                ("github", "pr", "linkedPR"),
                ("github", "issue", "linkedIssue"),
                ("gitlab", "mr", "linkedGitLabMR"),
                ("gitlab", "issue", "linkedGitLabIssue"),
                ("linear", "issue", "linkedLinearIssue"),
            ] {
                let mut choices = refs
                    .iter()
                    .filter(|r| r.selected && r.provider == provider && r.kind == kind);
                if let Some(item) = choices.next()
                    && choices.next().is_none()
                {
                    row[field] = match field {
                        "linkedPR" => json!({"number":item.number,"state":"unknown"}),
                        "linkedLinearIssue" => json!(item.identifier),
                        _ => json!(item.number),
                    };
                }
            }
            add_activity(&mut row, activity, has_activity, state.as_ref());
            rows.push((priority, &workspace.path, &grant.share.id, row));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        let total = rows.len();
        let mut page = Vec::new();
        let mut page_bytes = 0;
        for (_, _, id, mut row) in rows
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
        {
            if let Some(children) = parents.get_mut(&id) {
                children.sort();
                row["childWorktreeIds"] = json!(children);
            }
            // Encrypted transport frames have an 8 MiB ceiling including base64 and metadata.
            let bytes = row.to_string().len();
            if bytes > 4 * 1024 * 1024 {
                return Err(UNAVAILABLE);
            }
            if page_bytes + bytes > 4 * 1024 * 1024 {
                break;
            }
            page_bytes += bytes;
            page.push(row);
        }
        // Revocation during a session scan must also invalidate an unchanged/delta reply.
        for (g, _) in active {
            g.active(store)?;
        }
        let mut result = json!({"totalCount":total,"truncated":page.len()<total});
        if !p.contains_key("afterSnapshotId") && params["acceptRowDelta"] != true {
            result["worktrees"] = page.into();
            return Ok(result);
        }
        let hashes: Vec<_> = page.iter().map(content_hash).collect();
        result["worktrees"] = json!(hashes);
        let id = content_hash(&result);
        let after = params["afterSnapshotId"].as_str();
        let mut recent = self.recent.lock().map_err(|_| UNAVAILABLE)?;
        let previous = after.and_then(|old| recent.iter().find(|(k, _)| k == old));
        result["snapshotId"] = json!(&id);
        if after == Some(&id) {
            result = json!({"unchanged":true,"snapshotId":id});
        } else if params["acceptRowDelta"] == true
            && let Some((base, prior)) = previous
        {
            result.as_object_mut().unwrap().remove("worktrees");
            result["baseSnapshotId"] = json!(base);
            result["rowsFromBase"] = Value::Array(
                page.into_iter()
                    .zip(&hashes)
                    .map(|(row, h)| {
                        prior
                            .iter()
                            .position(|p| p == h)
                            .map_or(row, |idx| json!(idx))
                    })
                    .collect(),
            );
        } else {
            result["worktrees"] = page.into();
        }
        recent.retain(|(k, _)| k != &id);
        recent.push_back((id, hashes));
        if recent.len() > 16 {
            recent.pop_front();
        }
        Ok(result)
    }
}

fn content_hash(value: &Value) -> String {
    let hash = digest::digest(&digest::SHA256, value.to_string().as_bytes());
    URL_SAFE_NO_PAD.encode(&hash.as_ref()[..24])
}
fn add_activity(
    row: &mut Value,
    a: Activity,
    has_activity: bool,
    marks: Option<&ruca_sessions::chat::marks::Patch>,
) {
    let status = if a.agents.iter().any(|x| x.working) {
        "working"
    } else if a.agents.iter().any(|x| !x.interrupted) {
        "done"
    } else if a.live_terminals > 0 {
        "active"
    } else {
        "inactive"
    };
    row["status"] = json!(status);
    row["hasHostSidebarActivity"] = json!(has_activity);
    row["liveTerminalCount"] = json!(a.live_terminals);
    row["hasAttachedPty"] = json!(a.live_terminals > 0);
    row["unverifiableTerminalCount"] = json!(a.unverifiable_terminals);
    row["lastOutputAt"] = json!(a.last_output_at);
    row["preview"] = json!("");
    row["agents"]=Value::Array(a.agents.into_iter().map(|a|{
        let mut agent=json!({"paneKey":format!("chat:{}",a.chat),"orcaSessionId":a.chat,"parentPaneKey":null,
            "agentType":a.provider,"state":if a.working {"working"} else {"done"},"prompt":"","taskTitle":null,"displayName":null,
            "lastAssistantMessage":null,"toolName":null,"toolInput":null,"interrupted":a.interrupted,
            "stateStartedAt":a.created,"updatedAt":a.updated});
        if a.working {agent["structuredHostOwned"]=true.into();}
        if let Some(marks) = marks {
            let (unread, cleared) = marks.flags(&a);
            agent["unread"]=unread.into();
            agent["activityCleared"]=cleared.into();
        }
        agent
    }).collect());
}
