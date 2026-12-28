use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use libsodium_rs::crypto_hash::sha256;
use ruca_workspace::{Project, ProjectKind, Store, Workspace, workspace_meta::Metadata};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

type Fault = (&'static str, &'static str);
const INVALID: Fault = ("invalid_params", "Invalid parameters for this method");
const IO: Fault = ("internal_error", "Could not read the local project catalog");
const UNSCANNED: Fault = (
    "workspace_unavailable",
    "Could not scan the local worktrees",
);

fn digest(input: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(&sha256::hash(input)[..24])
}

pub(super) fn repo_id(project: &Project) -> String {
    project.runtime_id()
}

pub(super) fn repository(project: &Project) -> Value {
    json!({"id":repo_id(project),"path":project.path,"displayName":project.name,
           "kind":project.kind,"addedAt":0,"badgeColor":"#4285f4"})
}

pub(super) fn repo_matches(project: &Project, selector: &str) -> bool {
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

pub(super) fn worktree_name<'a>(project: &'a Project, worktree: &'a Workspace) -> &'a str {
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

pub(super) fn worktree_row(repo: &str, project: &Project, w: &Workspace) -> Value {
    json!({"id":format!("{repo}::{}",w.path.display()),"repoId":repo,"hostId":"local",
           "path":w.path,"displayName":worktree_name(project,w),"branch":w.branch,"comment":"",
           "linkedIssue":null,"linkedPR":null,"linkedLinearIssue":null,"isArchived":false,"isUnread":false,
           "isPinned":false,"sortOrder":0,"lastActivityAt":0,"parentWorktreeId":null,"childWorktreeIds":[],
           "lineage":null,"git":{"path":w.path,"branch":w.branch.as_deref().unwrap_or(""),
           "head":w.head.as_deref().unwrap_or(""),"isBare":false,"isMainWorktree":w.is_main}})
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn selected_restored_worktree(
    store: &Store,
    p: &Project,
    w: &Workspace,
) -> Result<Value, Fault> {
    let entry = store
        .active_workspace_metadata(p)
        .map_err(|_| IO)?
        .into_iter()
        .find(|(row, _)| row == w)
        .ok_or(crate::shares::DENIED)?;
    // This grant does not share the rest of the project. Project only this row's annotation.
    Ok(selected_worktree_row(p, entry))
}
pub(super) fn selected_worktree_row(p: &Project, entry: (Workspace, Metadata)) -> Value {
    let repo = p.runtime_id();
    let selected = ActiveWorktrees::with_rows(vec![entry], &repo);
    let (row, meta) = &selected.rows[0];
    selected.row(&repo, p, row, meta)
}

struct ActiveWorktrees {
    rows: Vec<(Workspace, Metadata)>,
    children: BTreeMap<PathBuf, Vec<String>>,
}

impl ActiveWorktrees {
    fn load(store: &Store, project: &Project, repo: &str) -> Result<Self, Fault> {
        Ok(Self::with_rows(
            store.active_workspace_metadata(project).map_err(|_| IO)?,
            repo,
        ))
    }

    fn with_rows(mut rows: Vec<(Workspace, Metadata)>, repo: &str) -> Self {
        let visible: BTreeSet<_> = rows.iter().map(|(w, _)| w.path.clone()).collect();
        let mut children = BTreeMap::<PathBuf, Vec<String>>::new();
        for (w, m) in &mut rows {
            if let Some(parent) = m.parent.as_deref().filter(|p| visible.contains(*p)) {
                children
                    .entry(parent.to_owned())
                    .or_default()
                    .push(format!("{repo}::{}", w.path.display()));
            } else {
                m.parent = None;
            }
        }
        Self { rows, children }
    }

    fn row(&self, repo: &str, project: &Project, w: &Workspace, m: &Metadata) -> Value {
        let mut row = worktree_row(repo, project, w);
        if let Some(id) = &m.instance_id {
            row["instanceId"] = json!(id);
        }
        if let Some(name) = &m.name {
            row["displayName"] = json!(name);
        }
        if let Some(status) = &m.status {
            row["workspaceStatus"] = json!(status);
        }
        row["comment"] = json!(m.comment);
        row["isPinned"] = json!(m.pinned);
        row["isUnread"] = json!(m.unread);
        row["sortOrder"] = json!(m.runtime_sort_order.or(m.order).unwrap_or_default());
        if let Some(parent) = &m.parent {
            row["parentWorktreeId"] = json!(format!("{repo}::{}", parent.display()));
        }
        if let Some(children) = self.children.get(&w.path) {
            row["childWorktreeIds"] = json!(children);
        }
        row
    }
}

pub(super) fn detected(store: &Store, project: &Project) -> Result<Value, Fault> {
    let repo = repo_id(project);
    let busy = || {
        ruca_workspace::index::activity::mutation_in_flight(store.profile_dir(), &project.path)
            .map_err(|_| IO)
    };
    let in_flight = busy()?;
    let observed = store
        .listed_workspace_metadata(project, true)
        .map_err(|_| UNSCANNED)?;
    let archived: BTreeSet<_> = observed
        .iter()
        .filter(|(_, _, hidden)| *hidden)
        .map(|(w, _, _)| w.path.clone())
        .collect();
    let catalog = ActiveWorktrees::with_rows(
        observed.into_iter().map(|(w, m, _)| (w, m)).collect(),
        &repo,
    );
    let mut rows = Vec::new();
    let mut bytes = 0;
    for (w, m) in &catalog.rows {
        let mut row = catalog.row(&repo, project, w, m);
        row.as_object_mut().unwrap().remove("git");
        row["branch"] = json!(
            w.branch
                .as_ref()
                .map(|b| format!("refs/heads/{b}"))
                .unwrap_or_default()
        );
        row["head"] = json!(w.head.as_deref().unwrap_or(""));
        row["isBare"] = false.into();
        row["isMainWorktree"] = w.is_main.into();
        row["selectedCheckout"] = (project.path == w.path).into();
        row["visible"] = (!archived.contains(&w.path)).into();
        row["isArchived"] = archived.contains(&w.path).into();
        // Legacy profiles do not record which tool originally created a linked checkout.
        row["ownership"] = "unknown-legacy".into();
        bytes += serde_json::to_vec(&row).map_err(|_| IO)?.len() + 1;
        if bytes > 4 * 1024 * 1024 - 4096 {
            return Err((
                "result_too_large",
                "This worktree listing exceeds the response limit",
            ));
        }
        rows.push(row);
    }
    let authoritative = !in_flight && !busy()?;
    Ok(json!({"repoId":repo, "source":"git", "authoritative":authoritative, "worktrees":rows}))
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

fn reference_workspace(
    store: &Store,
    selector: &str,
    cwd: Option<&str>,
) -> Result<(Project, Workspace, bool), Fault> {
    let mut matches = Vec::new();
    let mut unscanned = false;
    for p in store.list().map_err(|_| IO)? {
        let rows = match ruca_workspace::reach::there(&p.path) {
            Ok(false) => continue,
            Ok(true) => store.partition_workspaces(&p),
            Err(e) => Err(e),
        };
        let Ok((active, archived)) = rows else {
            unscanned = true;
            continue;
        };
        for (w, hidden) in active
            .into_iter()
            .map(|w| (w, false))
            .chain(archived.into_iter().map(|w| (w, true)))
        {
            let current = matches!(selector, "active" | "current");
            if (current && cwd.is_some_and(|c| Path::new(c).starts_with(&w.path)))
                || (!current && worktree_matches(&p, &repo_id(&p), &w, selector, true))
            {
                matches.push((p.clone(), w, hidden));
            }
        }
    }
    if matches!(selector, "active" | "current") {
        matches.sort_by_key(|(_, w, _)| std::cmp::Reverse(w.path.components().count()));
        if let Some((_, first, _)) = matches.first() {
            let depth = first.path.components().count();
            matches.retain(|(_, w, _)| w.path.components().count() == depth);
        }
    }
    match matches.len() {
        0 if unscanned => Err(UNSCANNED),
        0 => Err(("selector_not_found", "No matching workspace")),
        1 => Ok(matches.pop().unwrap()),
        _ => Err(("selector_ambiguous", "Multiple matching workspaces")),
    }
}

pub(super) fn platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

pub(super) fn query(
    store: &Store,
    runtime: &str,
    method: &str,
    params: Value,
    include_origins: bool,
    group_grants: Option<&crate::project_groups::Groups>,
) -> Result<Value, Fault> {
    let p = params.as_object().ok_or(INVALID)?;
    let placements = || {
        group_grants
            .map(|g| g.placements(store))
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let with_location =
        |p: &Project, locations: &BTreeMap<String, ruca_workspace::groups::Placement>| {
            let mut row = repository(p);
            if let Some(value) = locations.get(&p.runtime_id()) {
                crate::project_groups::movement::annotate(&mut row, value);
            }
            row
        };
    match method {
        "host.platform" if p.is_empty() => Ok(json!({"platform":platform()})),
        "ruca.host.terminalCapabilities" if p.is_empty() => {
            let unavailable = (
                "inventory_unavailable",
                "Could not read terminal capabilities",
            );
            Ok(json!({
                "hostPlatform":platform(),
                "pwshAvailable":crate::shells::Shell::Pwsh.available(),
                "gitBashAvailable":crate::shells::Shell::GitBash.available(),
                "wslAvailable":ruca_remote::wsl::is_available().map_err(|_| unavailable)?,
                "wslDistros":ruca_remote::wsl::registered_names().map_err(|_| unavailable)?,
            }))
        }
        "host.pwsh.isAvailable" if p.is_empty() => {
            Ok(Value::Bool(crate::shells::Shell::Pwsh.available()))
        }
        "host.gitBash.isAvailable" if p.is_empty() => {
            Ok(Value::Bool(crate::shells::Shell::GitBash.available()))
        }
        "host.wsl.isAvailable" if p.is_empty() => ruca_remote::wsl::is_available()
            .map(Value::Bool)
            .map_err(|_| ("internal_error", "Could not query system WSL status")),
        "host.wsl.listDistros" if p.is_empty() => ruca_remote::wsl::registered_names()
            .map(|names| json!(names))
            .map_err(|_| ("internal_error", "Could not read WSL registrations")),
        "ssh.listRemovedTargetLabels" if p.is_empty() => store
            .removed_ssh_labels()
            .map(|labels| json!({"labels":labels}))
            .map_err(|_| ("internal_error", "Could not read removed SSH labels")),
        "ssh.listTargets" | "ssh.listTargetSummaries" | "ssh.listEditableTargets"
            if p.is_empty() =>
        {
            let mut targets = Vec::new();
            for (name, (label, address)) in store
                .ssh_targets()
                .map_err(|_| ("internal_error", "Could not read registered environments"))?
            {
                let mut target = if method == "ssh.listEditableTargets" {
                    ruca_remote::ssh::editable_fields(&address, &label)
                        .ok_or(("internal_error", "Invalid registered SSH destination"))?
                } else {
                    json!({"label":label})
                };
                target["id"] = name.into();
                target["connected"] = false.into();
                targets.push(target);
            }
            Ok(json!({"targets":targets}))
        }
        "host.platform"
        | "host.pwsh.isAvailable"
        | "host.gitBash.isAvailable"
        | "host.wsl.isAvailable"
        | "host.wsl.listDistros"
        | "ssh.listEditableTargets"
        | "ssh.listRemovedTargetLabels"
        | "ssh.listTargets"
        | "ssh.listTargetSummaries" => Err(INVALID),
        "status.get" => {
            if p.get("probe").is_some_and(|v| !v.is_boolean()) {
                return Err(INVALID);
            }
            if p.get("probe") == Some(&Value::Bool(true)) {
                return Ok(json!({"runtimeId":runtime}));
            }
            Ok(
                json!({"runtimeId":runtime,"rendererGraphEpoch":0,"graphStatus":"unavailable","authoritativeWindowId":null,
                "liveTabCount":0,"liveLeafCount":0,"capabilities":[],"appVersion":env!("CARGO_PKG_VERSION"),"hostPlatform":platform()}),
            )
        }
        "repo.list" => {
            let (projects, hidden) = store.project_visibility().map_err(|_| IO)?;
            let locations = placements()?;
            let repos: Vec<_> = projects
                .iter()
                .map(|p| {
                    let mut row = with_location(p, &locations);
                    if let Some(time) = hidden.get(&p.path) {
                        row["hiddenAt"] = json!(time);
                    }
                    row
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
        "repo.defaultCreateParent" => {
            if !p.is_empty() {
                return Err(INVALID);
            }
            let path = store.default_create_parent().map_err(|_| IO)?;
            Ok(json!({"parentPath":path}))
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
        "reference.list" => {
            let selector = p.get("worktree").and_then(Value::as_str).ok_or(INVALID)?;
            let (project, w, archived) =
                reference_workspace(store, selector, p.get("cwd").and_then(Value::as_str))?;
            let repo = repo_id(&project);
            let mut row = worktree_row(&repo, &project, &w);
            row["repo"] = json!(repo);
            row["name"] = json!(worktree_name(&project, &w));
            row["kind"] = json!(if project.kind == ProjectKind::Git {
                "worktree"
            } else {
                "folder"
            });
            row["isArchived"] = json!(archived);
            let items = store.references(&project.path, &w.path).map_err(|_| IO)?;
            let rows: Vec<_> = items
                .into_iter()
                .map(|mut i| {
                    if !include_origins {
                        i.origins.clear();
                    }
                    let mut v = json!(i);
                    v["selected"] = json!(i.selected);
                    v
                })
                .collect();
            Ok(json!({"worktree":row,"references":rows}))
        }
        "reference.find" => {
            let query = p.get("query").and_then(Value::as_str).ok_or(INVALID)?;
            let string = |key| p.get(key).map(|v| v.as_str().ok_or(INVALID)).transpose();
            let (worktree, repo) = (string("worktree")?, string("repo")?);
            if repo.is_some() && worktree.is_some() {
                return Err(INVALID);
            }
            let mut project = if let Some(selector) = repo {
                let rows = store.list().map_err(|_| IO)?;
                let mut m = rows.into_iter().filter(|p| repo_matches(p, selector));
                let project = m
                    .next()
                    .ok_or(("selector_not_found", "No matching project"))?;
                if m.next().is_some() {
                    return Err(("selector_ambiguous", "Multiple matching projects"));
                }
                Some(project.path)
            } else {
                None
            };
            let ws = worktree
                .map(|s| {
                    reference_workspace(store, s, p.get("cwd").and_then(Value::as_str)).map(
                        |(owner, w, _)| {
                            project = Some(owner.path);
                            w.path
                        },
                    )
                })
                .transpose()?;
            let archived = p
                .get("includeArchived")
                .map(|v| v.as_bool().ok_or(INVALID))
                .transpose()?
                .unwrap_or(false);
            let limit = p
                .get("limit")
                .map(|v| {
                    v.as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or(INVALID)
                })
                .transpose()?
                .unwrap_or(50);
            let mut left_out = Vec::new();
            let (hits, truncated) = store
                .find_references(
                    query,
                    project.as_deref(),
                    ws.as_deref(),
                    archived,
                    limit,
                    |broken, _| {
                        left_out.push(json!({"repo":repo_id(broken),"name":broken.name}));
                        Ok(())
                    },
                )
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::InvalidInput => INVALID,
                    std::io::ErrorKind::FileTooLarge => (
                        "result_too_large",
                        "Reduce the workspace limit or narrow the search",
                    ),
                    _ => IO,
                })?;
            if project.is_some() && !left_out.is_empty() {
                return Err(UNSCANNED);
            }
            let mut matches = Vec::with_capacity(hits.len());
            let mut bytes = 0;
            let workers = (include_origins && hits.iter().any(|h| !h.reference.origins.is_empty()))
                .then(|| ruca_sessions::chat::ReferenceWorkers::open(store.profile_dir()).ok())
                .flatten();
            let mut observations = BTreeMap::new();
            for mut hit in hits {
                if !include_origins {
                    hit.reference.origins.clear();
                }
                let mut agents = Vec::with_capacity(hit.reference.origins.len());
                for o in &hit.reference.origins {
                    let key = (hit.workspace.path.clone(), o.session_id, o.agent.clone());
                    let liveness = if let Some(&status) = observations.get(&key) {
                        status
                    } else if let Some(owner) = &workers
                        && observations.len() < 128
                    {
                        let status = owner.liveness(&hit.workspace.path, o.session_id, &o.agent);
                        observations.insert(key, status);
                        status
                    } else {
                        "unverifiable"
                    };
                    agents.push(
                        json!({"linked":true, "agent":o.agent, "sessionId":o.session_id,
                        "liveness":liveness}),
                    );
                }
                let repo = repo_id(&hit.repo);
                let entry = json!({
                    "reference": hit.reference,
                    "workspace": {
                        "id": format!("{repo}::{}",hit.workspace.path.display()),
                        "name":worktree_name(&hit.repo,&hit.workspace),"repo":repo,
                        "kind":if hit.repo.kind==ProjectKind::Git{"worktree"}else{"folder"},
                        "archived":hit.archived,"hostId":"local"
                    },
                    "agents":agents
                });
                bytes += serde_json::to_vec(&entry).map_err(|_| IO)?.len();
                if bytes > 1024 * 1024 {
                    return Err((
                        "result_too_large",
                        "Reduce the workspace limit or narrow the search",
                    ));
                }
                matches.push(entry);
            }
            let mut scope = json!({"source":"stored-metadata","includeArchived":archived});
            if let Some(s) = worktree {
                scope["worktree"] = json!(s);
            }
            if let Some(s) = repo {
                scope["repo"] = json!(s);
            }
            let mut result = json!({"kind":"reference_matches","query":query,"scope":scope,"truncated":truncated,"matches":matches});
            if !left_out.is_empty() {
                result["leftOut"] = json!(left_out);
            }
            Ok(result)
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
            let (projects, hidden) = store.project_visibility().map_err(|_| IO)?;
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
            let mut row = with_location(project, &placements()?);
            if let Some(time) = hidden.get(&project.path) {
                row["hiddenAt"] = json!(time);
            }
            Ok(json!({"repo":row}))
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
                let active = ActiveWorktrees::load(store, &project, &repo)?;
                for (w, m) in &active.rows {
                    let custom_name = selector.strip_prefix("name:").is_some_and(|s| {
                        (folders || project.kind == ProjectKind::Git)
                            && m.name.as_deref() == Some(s)
                    });
                    if (custom_name || worktree_matches(&project, &repo, w, selector, folders))
                        && found.replace(active.row(&repo, &project, w, m)).is_some()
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
            let mut bytes = 0usize;
            for project in projects {
                let repo = repo_id(&project);
                let active = ActiveWorktrees::load(store, &project, &repo)?;
                count += active.rows.len();
                for (w, m) in active.rows.iter().take(limit - rows.len()) {
                    let row = active.row(&repo, &project, w, m);
                    // Comments can be 64 KiB each. Leave space for the RPC envelope in the 4 MiB text frame.
                    bytes += serde_json::to_vec(&row).map_err(|_| IO)?.len() + 1;
                    if bytes > 4 * 1024 * 1024 - 4096 {
                        return Err((
                            "result_too_large",
                            "Reduce the worktree limit or select a repository",
                        ));
                    }
                    rows.push(row);
                }
            }
            Ok(json!({"truncated":rows.len()<count,"totalCount":count,"worktrees":rows}))
        }
        _ => Err(("method_not_found", "This host does not provide this method")),
    }
}
