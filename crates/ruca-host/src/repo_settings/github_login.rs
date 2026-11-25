use super::{DENIED, Fault, Grant, Grants, INVALID, Root, State};
use anyhow::{Result, ensure};
use ruca_workspace::{Store, accounts::GhLoginChoices, canonical_path};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
struct Entry {
    raw: String,
    choices: GhLoginChoices,
    slot: tokio::sync::Semaphore,
}
pub(crate) struct Projects {
    projects: Grants,
    entries: BTreeMap<PathBuf, Entry>,
}
fn origin(g: &Grant, s: &Store) -> Result<String, Fault> {
    let (State::Ready(Some(repo)), Root::Git(pin)) = (g.active(s)?, &g.root) else {
        return Err(DENIED);
    };
    crate::git_inspection::source_links::direct_origin(&repo, &pin.admin_dir()?)?.ok_or(DENIED)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    host: String,
    user: String,
}
impl Projects {
    pub fn open(store: &Store, args: &[String], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(2) && args.len() <= 128,
            "Choose up to 64 project and GitHub login pairs"
        );
        let mut names = BTreeMap::<PathBuf, Vec<String>>::new();
        for pair in args.chunks_exact(2) {
            names
                .entry(canonical_path(Path::new(&pair[0]))?)
                .or_default()
                .push(pair[1].clone());
        }
        let roots = names.keys().cloned().collect::<Vec<_>>();
        let projects = Grants::open(store, &roots, credentials)?;
        let mut entries = BTreeMap::new();
        for g in &projects.0 {
            let raw = origin(g, store).map_err(|_| {
                anyhow::anyhow!("Choose a registered project with a direct GitHub origin")
            })?;
            let choices = GhLoginChoices::pin(store, &g.project, &raw, &names[&g.project.path])?;
            entries.insert(
                g.project.path.clone(),
                Entry {
                    raw,
                    choices,
                    slot: tokio::sync::Semaphore::new(1),
                },
            );
        }
        Ok(Self { projects, entries })
    }
    pub fn enabled(&self) -> bool {
        self.projects.is_enabled()
    }
    pub fn update(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let requested = patch(params)?;
        let g = self.projects.select(store, params)?;
        let entry = self.entries.get(&g.project.path).ok_or(DENIED)?;
        let _slot = entry
            .slot
            .try_acquire()
            .map_err(|_| ("github_busy", "A GitHub account update is in progress"))?;
        let active = || {
            if origin(g, store)? == entry.raw {
                Ok(())
            } else {
                Err(DENIED)
            }
        };
        active()?;
        let chosen = entry
            .choices
            .update(
                store,
                &g.project,
                &g.registration,
                requested
                    .as_ref()
                    .map(|v| (v.host.as_str(), v.user.as_str())),
                || active().map_err(|_| std::io::Error::other("GitHub grant changed")),
            )
            .map_err(|_| DENIED)?;
        let mut row = crate::catalog::repository(&g.project);
        if let Some((host, user)) = chosen {
            row["ghAccount"] = json!({"host":host,"user":user});
        }
        Ok(json!({"repo":row}))
    }
}

fn patch(params: &Value) -> Result<Option<Login>, Fault> {
    if params
        .as_object()
        .is_none_or(|o| o.len() != 2 || !o.get("repo").is_some_and(Value::is_string))
    {
        return Err(INVALID);
    }
    let updates = params["updates"]
        .as_object()
        .filter(|o| o.len() == 1)
        .ok_or(INVALID)?;
    let value = updates.get("ghAccount").ok_or(INVALID)?;
    let requested: Option<Login> = serde_json::from_value(value.clone()).map_err(|_| INVALID)?;
    if requested.as_ref().is_some_and(|l| {
        l.host.is_empty() || l.host.len() > 260 || l.user.is_empty() || l.user.len() > 255
    }) {
        return Err(INVALID);
    }
    Ok(requested)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_explicit_gh_account_field_may_change_the_registered_project() {
        let update = |updates: Value| patch(&json!({"repo":"project","updates":updates}));
        assert!(update(json!({"ghAccount":null})).unwrap().is_none());
        assert_eq!(
            update(json!({"ghAccount":{"host":"gh.example","user":"Alice"}}))
                .unwrap()
                .unwrap()
                .user,
            "Alice"
        );
        for v in [
            json!({}),
            json!({"displayName":"other"}),
            json!({"ghAccount":null,"badgeColor":"red"}),
            json!({"ghAccount":{"host":"example","user":"Alice","gh":"/other/gh"}}),
            json!({"ghAccount":{}}),
        ] {
            assert!(update(v).is_err());
        }
        assert!(
            patch(&json!({"repo":"project","host":"other","updates":{"ghAccount":null}})).is_err()
        );
    }
}
