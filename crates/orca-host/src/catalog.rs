use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use libsodium_rs::crypto_hash::sha256;
use orca_workspace::{Project, Store};
use serde_json::{Value, json};

type Fault = (&'static str, &'static str);
const INVALID: Fault = ("invalid_params", "Invalid parameters for this method");
const IO: Fault = ("internal_error", "Could not read the local project catalog");

fn digest(input: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(&sha256::hash(input)[..24])
}

fn repo_id(project: &Project) -> String {
    digest(project.path.as_os_str().as_encoded_bytes())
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
            let repos: Vec<_> = projects
                .iter()
                .map(|project| {
                    json!({"id":repo_id(project),"path":project.path,
                "displayName":project.name,"kind":project.kind,"addedAt":0,"badgeColor":"#4285f4"})
                })
                .collect();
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
                projects.retain(|p| match selector.split_once(':') {
                    Some(("path", path)) => p.path == std::path::Path::new(path),
                    Some(("id", id)) => repo_id(p) == id,
                    _ => {
                        p.path == std::path::Path::new(selector)
                            || p.name == selector
                            || repo_id(p) == selector
                    }
                });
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
                    let name = if w.is_main {
                        &project.name
                    } else {
                        w.branch
                            .as_deref()
                            .or_else(|| w.path.file_name()?.to_str())
                            .unwrap_or(&project.name)
                    };
                    rows.push(json!({"id":format!("{repo}::{}",w.path.display()),"repoId":repo,"hostId":"local",
                        "path":w.path,"displayName":name,"branch":w.branch,"comment":"","linkedIssue":null,"linkedPR":null,
                        "linkedLinearIssue":null,"isArchived":false,"isUnread":false,"isPinned":false,"sortOrder":0,
                        "lastActivityAt":0,"parentWorktreeId":null,"childWorktreeIds":[],"lineage":null,
                        "git":{"path":w.path,"branch":w.branch.as_deref().unwrap_or(""),"head":w.head.as_deref().unwrap_or(""),
                        "isBare":false,"isMainWorktree":w.is_main}}));
                }
            }
            Ok(json!({"truncated":rows.len()<count,"totalCount":count,"worktrees":rows}))
        }
        _ => Err(("method_not_found", "This host does not provide this method")),
    }
}
