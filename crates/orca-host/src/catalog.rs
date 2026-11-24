use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use libsodium_rs::crypto_hash::sha256;
use orca_workspace::{Project, ProjectKind, Store, Workspace};
use serde_json::{Value, json};
use std::path::Path;

type Fault = (&'static str, &'static str);
const INVALID: Fault = ("invalid_params", "Invalid parameters for this method");
const IO: Fault = ("internal_error", "Could not read the local project catalog");

fn digest(input: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(&sha256::hash(input)[..24])
}

pub(super) fn repo_id(project: &Project) -> String {
    digest(project.path.as_os_str().as_encoded_bytes())
}

fn repository(project: &Project) -> Value {
    json!({"id":repo_id(project),"path":project.path,"displayName":project.name,
           "kind":project.kind,"addedAt":0,"badgeColor":"#4285f4"})
}

fn repo_matches(project: &Project, selector: &str) -> bool {
    match selector.split_once(':') {
        Some(("id", id)) => id == repo_id(project),
        Some(("path", path)) => Path::new(path) == project.path,
        Some(("name", name)) => name == project.name,
        _ => {
            selector == project.name
                || selector == repo_id(project)
                || Path::new(selector) == project.path
        }
    }
}

fn worktree_name<'a>(project: &'a Project, worktree: &'a Workspace) -> &'a str {
    if worktree.is_main {
        &project.name
    } else {
        worktree
            .branch
            .as_deref()
            .or_else(|| worktree.path.file_name()?.to_str())
            .unwrap_or(&project.name)
    }
}

fn worktree_row(repo: &str, project: &Project, w: &Workspace) -> Value {
    json!({"id":format!("{repo}::{}",w.path.display()),"repoId":repo,"hostId":"local",
           "path":w.path,"displayName":worktree_name(project,w),"branch":w.branch,"comment":"",
           "linkedIssue":null,"linkedPR":null,"linkedLinearIssue":null,"isArchived":false,"isUnread":false,
           "isPinned":false,"sortOrder":0,"lastActivityAt":0,"parentWorktreeId":null,"childWorktreeIds":[],
           "lineage":null,"git":{"path":w.path,"branch":w.branch.as_deref().unwrap_or(""),
           "head":w.head.as_deref().unwrap_or(""),"isBare":false,"isMainWorktree":w.is_main}})
}

fn worktree_matches(
    project: &Project,
    repo: &str,
    w: &Workspace,
    selector: &str,
    folders: bool,
) -> bool {
    let id = format!("{repo}::{}", w.path.display());
    let branch = |name: &str| {
        w.branch.as_deref().is_some_and(|b| {
            b.strip_prefix("refs/heads/").unwrap_or(b)
                == name.strip_prefix("refs/heads/").unwrap_or(name)
        })
    };
    let path_or_name = folders || project.kind == ProjectKind::Git;
    match selector.split_once(':') {
        Some(("id" | "worktree", value)) => id == value,
        Some(("path", path)) => path_or_name && Path::new(path) == w.path,
        Some(("name", name)) => path_or_name && name == worktree_name(project, w),
        Some(("branch", name)) => branch(name),
        _ => selector == id || path_or_name && Path::new(selector) == w.path || branch(selector),
    }
}

pub(super) fn query(
    store: &Store,
    runtime: &str,
    method: &str,
    params: Value,
) -> Result<Value, Fault> {
    let p = params.as_object().ok_or(INVALID)?;
    match method {
        "status.get" => {
            if p.get("probe").is_some_and(|v| !v.is_boolean()) {
                return Err(INVALID);
            }
            if p.get("probe") == Some(&Value::Bool(true)) {
                return Ok(json!({"runtimeId":runtime}));
            }
            let platform = match std::env::consts::OS {
                "windows" => "win32",
                "macos" => "darwin",
                other => other,
            };
            Ok(
                json!({"runtimeId":runtime,"rendererGraphEpoch":0,"graphStatus":"unavailable","authoritativeWindowId":null,
                "liveTabCount":0,"liveLeafCount":0,"capabilities":[],"appVersion":env!("CARGO_PKG_VERSION"),"hostPlatform":platform}),
            )
        }
        "repo.list" => {
            let projects = store.list().map_err(|_| IO)?;
            let repos: Vec<_> = projects.iter().map(repository).collect();
            let mut result = json!({"repos":repos,"repoIconIds":{}});
            if let Some(after) = p.get("afterSnapshotId") {
                if !after.is_null() && !after.as_str().is_some_and(|s| (1..=128).contains(&s.len()))
                {
                    return Err(INVALID);
                }
                let id = digest(result.to_string().as_bytes());
                if after == &id {
                    result = json!({"unchanged":true});
                }
                result["snapshotId"] = json!(id);
            }
            Ok(result)
        }
        "repo.gitAvailable" => {
            let available = std::process::Command::new("git")
                .arg("--version")
                .output()
                .is_ok_and(|output| output.status.success());
            Ok(json!({"available":available}))
        }
        "project.list" | "projectHostSetup.list" => {
            let projects = store.list().map_err(|_| IO)?;
            let rows: Vec<_> = projects.iter().map(|p| {
                let id = repo_id(p);
                let project_id = format!("repo:{id}");
                if method == "project.list" {
                    json!({"id":project_id,"displayName":p.name,"badgeColor":"#4285f4",
                        "kind":p.kind,"sourceRepoIds":[id],"createdAt":0,"updatedAt":0})
                } else {
                    json!({"id":id,"projectId":project_id,"repoId":id,"hostId":"local","path":p.path,
                        "displayName":p.name,"kind":p.kind,"setupState":"ready","setupMethod":"legacy-repo",
                        "createdAt":0,"updatedAt":0})
                }
            }).collect();
            let key = if method == "project.list" {
                "projects"
            } else {
                "setups"
            };
            Ok(json!({(key):rows}))
        }
        "repo.show" => {
            let selector = p
                .get("repo")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(INVALID)?;
            if p.get("repoHostId").is_some_and(|h| h != "local") {
                return Err((
                    "selector_not_found",
                    "No repository matches this host and selector",
                ));
            }
            let projects = store.list().map_err(|_| IO)?;
            let mut matches = projects.iter().filter(|p| repo_matches(p, selector));
            let project = matches
                .next()
                .ok_or(("selector_not_found", "No repository matches this selector"))?;
            if matches.next().is_some() {
                return Err((
                    "selector_ambiguous",
                    "Multiple repositories match this selector",
                ));
            }
            Ok(json!({"repo":repository(project)}))
        }
        "worktree.show" => {
            let selector = p
                .get("worktree")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(INVALID)?;
            if p.get("matchFolderWorkspaces").is_some_and(|v| v != true) {
                return Err(INVALID);
            }
            let folders = p.get("matchFolderWorkspaces").is_some();
            let mut found = None;
            for project in store.list().map_err(|_| IO)? {
                let repo = repo_id(&project);
                for w in store.workspaces(&project, false).map_err(|_| IO)? {
                    if worktree_matches(&project, &repo, &w, selector, folders)
                        && found.replace(worktree_row(&repo, &project, &w)).is_some()
                    {
                        return Err((
                            "selector_ambiguous",
                            "Multiple worktrees match this selector",
                        ));
                    }
                }
            }
            let row = found.ok_or((
                "selector_not_found",
                "No active worktree matches this selector",
            ))?;
            Ok(json!({"worktree":row}))
        }
        "worktree.list" => {
            let limit = match p.get("limit") {
                Some(v) => usize::try_from(v.as_u64().ok_or(INVALID)?)
                    .map_err(|_| INVALID)?
                    .min(10_000),
                None => 100,
            };
            let selector = p
                .get("repo")
                .map(|v| v.as_str().ok_or(INVALID))
                .transpose()?;
            let mut projects = store.list().map_err(|_| IO)?;
            if let Some(selector) = selector {
                projects.retain(|p| repo_matches(p, selector));
                if projects.len() != 1 {
                    return Err((
                        "invalid_params",
                        "Project selector must identify one registered project",
                    ));
                }
            }
            let mut rows = Vec::new();
            let mut count = 0usize;
            for project in projects {
                let repo = repo_id(&project);
                let worktrees = store.workspaces(&project, false).map_err(|_| IO)?;
                count += worktrees.len();
                for w in worktrees.into_iter().take(limit - rows.len()) {
                    rows.push(worktree_row(&repo, &project, &w));
                }
            }
            Ok(json!({"truncated":rows.len()<count,"totalCount":count,"worktrees":rows}))
        }
        _ => Err(("method_not_found", "This host does not provide this method")),
    }
}
