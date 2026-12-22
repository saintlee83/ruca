mod base;
pub(super) mod forge;
pub(super) mod github;
pub(super) mod github_accounts;
pub(super) mod github_discovery;
pub(super) mod github_login;
pub(super) mod github_views;
pub(super) mod gitlab_items;
mod hooks;
mod search;
use crate::{
    catalog::repo_matches,
    files,
    git_inspection::Pinned,
    shares::{DENIED, Fault, INVALID, Share},
};
use anyhow::{Result, ensure};
use git2::Repository;
use icu_collator::{Collator, CollatorPreferences};
use ruca_workspace::{Project, ProjectKind, Store};
pub(super) use search::SelectorForm;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const IO: Fault = (
    "repo_settings_unavailable",
    "Could not read the shared project settings",
);
enum Root {
    Git(Pinned),
    Folder(Share),
}
enum State {
    Ready(Option<Repository>),
    Stopped(ruca_remote::wsl::BlockedDistro),
}
struct Grant {
    project: Project,
    registration: String,
    root: Root,
}
pub(super) struct Grants(Vec<Grant>);
impl Grant {
    fn share(&self) -> &Share {
        match &self.root {
            Root::Git(pin) => &pin.share,
            Root::Folder(s) => s,
        }
    }
    fn active(&self, store: &Store) -> Result<State, Fault> {
        if !store
            .repo_settings_grant_active(&self.project, &self.registration)
            .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        if let Some(distro) = ruca_remote::wsl::distro_block(&self.project.path) {
            return Ok(State::Stopped(distro));
        }
        files::check_root(self.share())?;
        match &self.root {
            Root::Git(pin) => Ok(State::Ready(Some(pin.repository()?))),
            Root::Folder(_) => Ok(State::Ready(None)),
        }
    }
}
impl Grants {
    pub fn is_enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        let shares = paths
            .iter()
            .map(|path| {
                ensure!(
                    ruca_remote::wsl::blocked_distro_for_path(path).is_none(),
                    "Start the selected WSL distribution before sharing its project"
                );
                Share::primary(store, path)
            })
            .collect::<Result<Vec<_>>>()?;
        files::validate_edits(&shares, store, credentials)?;
        let mut rows = Vec::new();
        for share in shares {
            if rows.iter().any(|g: &Grant| g.project.path == share.path) {
                continue;
            }
            let project = store.get(&share.project)?;
            let root = match project.kind {
                ProjectKind::Git => Root::Git(Pinned::open(share)?),
                ProjectKind::Folder => Root::Folder(share),
            };
            let registration = store.grant_repo_settings(&project)?;
            rows.push(Grant {
                project,
                registration,
                root,
            });
        }
        Ok(Self(rows))
    }
    pub fn only_git(&self) -> bool {
        self.0.iter().all(|g| matches!(g.root, Root::Git(_)))
    }
    pub fn detected(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        self.read_catalog(store, params, crate::catalog::detected)
    }
    pub fn retired_names(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        self.read_catalog(store, params, |store, project| {
            let fail = (
                "names_unavailable",
                "Could not read this project's managed worktree names",
            );
            let seen = ruca_sessions::activity::remembered_worktree_names(store, project)
                .map_err(|_| fail)?;
            let result = store.retired_names(project, &seen).map_err(|_| fail)?;
            if result.to_string().len() > 4 * 1024 * 1024 {
                return Err((
                    "names_too_large",
                    "Read this large registry from the owner CLI",
                ));
            }
            Ok(result)
        })
    }
    fn read_catalog(
        &self,
        store: &Store,
        params: &Value,
        read: impl FnOnce(&Store, &ruca_workspace::Project) -> Result<Value, Fault>,
    ) -> Result<Value, Fault> {
        if params
            .as_object()
            .is_none_or(|map| map.len() != 1 || !map.contains_key("repo"))
        {
            return Err(INVALID);
        }
        let grant = self.select(store, params)?;
        let check = || match grant.active(store)? {
            State::Ready(_) => Ok(()),
            State::Stopped(_) => Err((
                "workspace_unavailable",
                "Start the selected WSL distribution to scan this project",
            )),
        };
        check()?;
        let result = read(store, &grant.project)?;
        check()?;
        Ok(result)
    }
    pub fn source(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        hooks::query(
            self.select(store, params)?,
            store,
            method == "repo.hooksCheck",
            params,
            true,
        )
    }
    fn select(&self, store: &Store, params: &Value) -> Result<&Grant, Fault> {
        if self.0.is_empty() {
            return Err(DENIED);
        }
        let selector = params["repo"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or(INVALID)?;
        let projects = store.list().map_err(|_| DENIED)?;
        let mut matched = None;
        for grant in &self.0 {
            let path = selector.strip_prefix("path:").unwrap_or(selector);
            if !projects.iter().any(|p| {
                p.path == grant.project.path
                    && (repo_matches(p, selector) || grant.share().supplied_path == Path::new(path))
            }) {
                continue;
            }
            if !store
                .repo_settings_grant_active(&grant.project, &grant.registration)
                .map_err(|_| DENIED)?
            {
                continue;
            }
            if matched.replace(grant).is_some() {
                return Err((
                    "selector_ambiguous",
                    "Multiple shared projects match this selector",
                ));
            }
        }
        matched.ok_or(DENIED)
    }
    pub fn query(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if method == "repo.issueCommandWrite"
            && params.as_object().is_none_or(|o| {
                o.iter().any(|(k, v)| {
                    !(matches!(k.as_str(), "repo" | "content")
                        || k == "wakeWslDistro" && v == false)
                })
            })
        {
            return Err(INVALID);
        }
        let grant = self.select(store, params)?;
        if matches!(method, "repo.hooks" | "repo.hooksCheck") {
            return hooks::query(grant, store, method == "repo.hooksCheck", params, false);
        }
        if method == "repo.issueCommandRead"
            && params.as_object().is_none_or(|obj| {
                obj.iter()
                    .any(|(k, v)| k != "repo" && !(k == "wakeWslDistro" && v == false))
            })
        {
            return Err(INVALID);
        }
        let repo = match grant.active(store)? {
            State::Ready(repo) => repo,
            State::Stopped(distro) => {
                return match method {
                    "repo.issueCommandRead" => {
                        let mut row = empty_issue_command();
                        if grant.project.kind == ProjectKind::Git {
                            row["localFilePath"] =
                                json!(grant.project.path.join(".orca").join("issue-command"));
                            row["status"] = "error".into();
                            row["refusedWslDistro"] = distro.name.into();
                        }
                        Ok(row)
                    }
                    "repo.setupScriptImports" => Ok(json!([])),
                    "repo.baseRefDefault" if grant.project.kind == ProjectKind::Git => Ok(
                        json!({"defaultBaseRef":null,"remoteCount":0,"refusedWslDistro":distro.name}),
                    ),
                    "repo.baseRefDefault" => Ok(base::empty()),
                    _ => Err(DENIED),
                };
            }
        };
        let response = match method {
            "repo.issueCommandWrite" => {
                let content = params["content"].as_str().ok_or(INVALID)?;
                if repo.is_some() {
                    store
                        .write_shared_issue_command(
                            &grant.project,
                            &grant.registration,
                            content.into(),
                        )
                        .map_err(settings_error)?;
                }
                json!({"ok":true})
            }
            "repo.issueCommandRead" => match repo {
                Some(_) => store
                    .shared_issue_command(
                        &grant.project,
                        grant.share().root.try_clone().map_err(|_| DENIED)?,
                    )
                    .map_err(|_| IO)?,
                None => empty_issue_command(),
            },
            "repo.setupScriptImports" => match repo {
                Some(_) => json!(
                    store
                        .setup_imports_at(
                            grant.share().root.try_clone().map_err(|_| DENIED)?,
                            &grant.project.path
                        )
                        .map_err(|_| IO)?
                ),
                None => json!([]),
            },
            "repo.baseRefDefault" => match repo.as_ref() {
                Some(repo) => match &grant.root {
                    Root::Git(pin) => base::read(repo, pin.admin_dir()?)?,
                    Root::Folder(_) => return Err(DENIED),
                },
                None => base::empty(),
            },
            "repo.saveSparsePreset" | "repo.removeSparsePreset" if repo.is_none() => {
                return Err(DENIED);
            }
            "repo.saveSparsePreset" => {
                let obj = params.as_object().ok_or(INVALID)?;
                if obj
                    .keys()
                    .any(|k| !matches!(k.as_str(), "repo" | "id" | "name" | "directories"))
                {
                    return Err(INVALID);
                }
                let id = obj.get("id").map(preset_id).transpose()?;
                let name = params["name"].as_str().ok_or(INVALID)?;
                let raw = params["directories"]
                    .as_array()
                    .filter(|a| a.len() <= 512)
                    .ok_or(INVALID)?;
                let dirs = raw
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned).ok_or(INVALID))
                    .collect::<Result<Vec<_>, _>>()?;
                let preset = store
                    .save_shared_sparse_preset(&grant.project, &grant.registration, id, name, &dirs)
                    .map_err(settings_error)?;
                json!({"preset":preset})
            }
            "repo.removeSparsePreset" => {
                if params
                    .as_object()
                    .is_none_or(|o| o.keys().any(|k| !matches!(k.as_str(), "repo" | "presetId")))
                {
                    return Err(INVALID);
                }
                let id = preset_id(&params["presetId"])?;
                store
                    .remove_shared_sparse_preset(&grant.project, &grant.registration, id)
                    .map_err(settings_error)?;
                json!({"removed":true})
            }
            "repo.setBaseRef" => {
                if params
                    .as_object()
                    .is_none_or(|p| p.keys().any(|k| !matches!(k.as_str(), "repo" | "ref")))
                {
                    return Err(INVALID);
                }
                let name = params["ref"].as_str().ok_or(INVALID)?;
                let Root::Git(pin) = &grant.root else {
                    return Err(DENIED);
                };
                let name =
                    base::check_selected(repo.as_ref().ok_or(DENIED)?, pin.admin_dir()?, name)?;
                store
                    .set_shared_base(&grant.project, &grant.registration, &name)
                    .map_err(settings_error)?;
                let mut row = crate::catalog::repository(&grant.project);
                row["worktreeBaseRef"] = name.into();
                json!({"repo":row})
            }
            "repo.sparsePresets" => {
                let mut presets = store
                    .sparse_preset_records(&grant.project)
                    .map_err(|_| IO)?;
                let col = Collator::try_new(
                    CollatorPreferences::from(icu_locale_core::locale!("en")),
                    Default::default(),
                )
                .map_err(|_| IO)?;
                presets.sort_by(|a, b| col.compare(&a.name, &b.name));
                json!({"presets":presets})
            }
            _ => return Err(INVALID),
        };
        if matches!(grant.active(store)?, State::Stopped(_)) {
            return Err(DENIED);
        }
        if serde_json::to_vec(&response).map_err(|_| IO)?.len() > 4 * 1024 * 1024 {
            return Err((
                "result_too_large",
                "Shared project settings exceed the remote response limit",
            ));
        }
        Ok(response)
    }
}

fn empty_issue_command() -> Value {
    json!({"localContent":null,"sharedContent":null,"effectiveContent":null,"localFilePath":"","source":"none"})
}

fn preset_id(value: &Value) -> Result<&str, Fault> {
    value
        .as_str()
        .filter(|s| s.len() == 36 && uuid::Uuid::parse_str(s).is_ok())
        .ok_or(INVALID)
}
fn settings_error(error: std::io::Error) -> Fault {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => DENIED,
        std::io::ErrorKind::AlreadyExists => (
            "preset_name_conflict",
            "A saved preset already uses this name",
        ),
        std::io::ErrorKind::InvalidInput => INVALID,
        _ => (
            "repo_settings_unavailable",
            "Could not save the shared project settings",
        ),
    }
}
