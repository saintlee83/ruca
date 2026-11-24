use crate::{
    catalog::repo_matches,
    files,
    git_inspection::Pinned,
    shares::{DENIED, Fault, INVALID, Share},
};
use anyhow::{Result, ensure};
use git2::Repository;
use icu_collator::{Collator, CollatorPreferences};
use orca_workspace::{Project, ProjectKind, Store};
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
    Stopped(String),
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
        if let Some(distro) = orca_remote::wsl::blocked_distro_for_path(&self.project.path) {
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
    pub fn open(store: &Store, paths: &[PathBuf], credentials: [Option<&Path>; 4]) -> Result<Self> {
        let shares = paths
            .iter()
            .map(|path| {
                ensure!(
                    orca_remote::wsl::blocked_distro_for_path(path).is_none(),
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
    pub fn query(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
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
            if !projects
                .iter()
                .any(|p| p.path == grant.project.path && repo_matches(p, selector))
            {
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
        let grant = matched.ok_or(DENIED)?;
        let repo = match grant.active(store)? {
            State::Ready(repo) => repo,
            State::Stopped(distro) => {
                return match method {
                    "repo.setupScriptImports" => Ok(json!([])),
                    "repo.baseRefDefault" if grant.project.kind == ProjectKind::Git => {
                        Ok(json!({"defaultBaseRef":null,"remoteCount":0,"refusedWslDistro":distro}))
                    }
                    "repo.baseRefDefault" => Ok(default_ref(None)),
                    _ => Err(DENIED),
                };
            }
        };
        let response = match method {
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
            "repo.baseRefDefault" => default_ref(repo.as_ref()),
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
fn default_ref(repo: Option<&Repository>) -> Value {
    let Some(repo) = repo else {
        return json!({"defaultBaseRef":null,"remoteCount":0});
    };
    let origin = repo
        .find_reference("refs/remotes/origin/HEAD")
        .ok()
        .and_then(|r| {
            r.resolve().ok()?;
            let target = r.symbolic_target().ok()??;
            Some(
                target
                    .strip_prefix("refs/remotes/")
                    .unwrap_or(target)
                    .to_owned(),
            )
        });
    let base = origin.or_else(|| {
        [
            ("refs/remotes/origin/main", "origin/main"),
            ("refs/remotes/origin/master", "origin/master"),
            ("refs/heads/main", "main"),
            ("refs/heads/master", "master"),
        ]
        .into_iter()
        .find(|(name, _)| repo.find_reference(name).is_ok_and(|r| r.resolve().is_ok()))
        .map(|(_, short)| short.to_owned())
    });
    json!({"defaultBaseRef":base,"remoteCount":repo.remotes().map_or(0,|r|r.len())})
}
