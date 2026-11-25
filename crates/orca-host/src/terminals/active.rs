//! Resolve a headless handle only in the registered terminal shares captured by this host.
use super::{DENIED, Fault, INVALID, Sessions, Shares, State, Store, UNAVAILABLE};
use orca_workspace::Project;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

const NO_ACTIVE: Fault = (
    "no_active_terminal",
    "Could not identify an active terminal",
);

pub(crate) struct Grants(BTreeMap<PathBuf, (Project, String)>);

impl Grants {
    pub(crate) fn open(store: &Store, scopes: [&Shares; 2]) -> anyhow::Result<Self> {
        let mut projects = BTreeMap::new();
        for share in scopes.into_iter().flat_map(|s| &s.0) {
            if !projects.contains_key(&share.project) {
                let p = store.get(&share.project)?;
                let epoch = match store.repo_settings_registration(&p)? {
                    Some(epoch) => epoch,
                    None => store.grant_repo_settings(&p)?,
                };
                projects.insert(p.path.clone(), (p, epoch));
            }
        }
        Ok(Self(projects))
    }

    pub(crate) fn resolve(
        &self,
        store: &Store,
        scopes: [&Shares; 2],
        params: &Value,
    ) -> Result<Value, Fault> {
        if self.0.is_empty() {
            return Err(DENIED);
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            worktree: Option<String>,
            #[serde(default)]
            require_unambiguous: bool,
        }
        let p: Params = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        let mut shares = BTreeMap::new();
        for share in scopes.into_iter().flat_map(|s| &s.0) {
            if p.worktree.as_ref().is_some_and(|w| !share.matches(w)) {
                continue;
            }
            let Some((project, epoch)) = self.0.get(&share.project) else {
                continue;
            };
            if share.active(store).is_ok()
                && store
                    .repo_settings_grant_active(project, epoch)
                    .map_err(|_| DENIED)?
            {
                shares.insert(&share.session_cwd, (share, project, epoch));
            }
        }
        if p.worktree.is_some() && shares.is_empty() {
            return Err(DENIED);
        }
        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        let mut selected = None;
        for info in sessions.list().map_err(|_| UNAVAILABLE)? {
            if info.state != State::Running {
                continue;
            }
            let Some(&(share, project, epoch)) = shares.get(&info.cwd) else {
                continue;
            };
            let session = sessions.open(info.id).map_err(|_| UNAVAILABLE)?;
            match session
                .active_terminal_matches(store, &share.path, share.directory(), epoch)
                .map_err(|_| UNAVAILABLE)?
            {
                Some(true) => {}
                None if p.require_unambiguous => return Err(NO_ACTIVE),
                _ => continue,
            }
            if selected.is_some() {
                return Err(NO_ACTIVE);
            }
            selected = Some((session, share, project, epoch));
            if !p.require_unambiguous {
                break;
            }
        }
        let (session, share, project, epoch) = selected.ok_or(NO_ACTIVE)?;
        let _guard = store
            .hold_repo_settings_grant(project, epoch)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        share.active(store)?;
        if session.info().map_err(|_| UNAVAILABLE)?.state != State::Running {
            return Err(NO_ACTIVE);
        }
        Ok(json!({"handle":session.id()}))
    }
}
