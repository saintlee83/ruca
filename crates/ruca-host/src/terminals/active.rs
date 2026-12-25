//! Resolve a headless handle only in the registered terminal shares captured by this host.
use super::{DENIED, Fault, INVALID, Sessions, Shares, State, Store, UNAVAILABLE};
use ruca_workspace::Project;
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

    pub(crate) fn identity(
        &self,
        store: &Store,
        scopes: [&Shares; 2],
        params: &Value,
    ) -> Result<Value, Fault> {
        if self.0.is_empty() {
            return Err(DENIED);
        }
        let p = params.as_object().filter(|p| p.len() == 1).ok_or(INVALID)?;
        let handle = p.get("terminal").and_then(Value::as_str).ok_or(INVALID)?;
        let info = self.lookup(store, scopes, handle)?;
        let live = match info.state {
            State::Running => true,
            State::Starting => return Err(UNAVAILABLE),
            _ => false,
        };
        Ok(json!({"identity":{"handle":handle,"live":live}}))
    }

    fn lookup(
        &self,
        store: &Store,
        scopes: [&Shares; 2],
        handle: &str,
    ) -> Result<ruca_sessions::Info, Fault> {
        self.with_session(store, scopes, handle, |session, _| {
            session.info().map_err(|_| UNAVAILABLE)
        })
    }
    pub(crate) fn with_session<T>(
        &self,
        store: &Store,
        scopes: [&Shares; 2],
        handle: &str,
        operation: impl FnOnce(ruca_sessions::Session, &crate::shares::Share) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let id = uuid::Uuid::parse_str(handle).map_err(|_| DENIED)?;
        if id.to_string() != handle {
            return Err(DENIED);
        }
        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        let session = sessions.open(id).map_err(|_| DENIED)?;
        let info = session.info().map_err(|_| DENIED)?;
        let share = scopes
            .into_iter()
            .flat_map(|s| &s.0)
            .find(|s| s.session_cwd == info.cwd)
            .ok_or(DENIED)?;
        let (project, epoch) = self.0.get(&share.project).ok_or(DENIED)?;
        let _guard = store
            .hold_repo_settings_grant(project, epoch)
            .map_err(|_| UNAVAILABLE)?
            .ok_or(DENIED)?;
        share.active(store)?;
        if session
            .active_terminal_matches(store, &share.path, share.directory(), epoch)
            .map_err(|_| UNAVAILABLE)?
            != Some(true)
        {
            return Err(DENIED);
        }
        operation(session, share)
    }

    pub(crate) fn inspect(
        &self,
        store: &Store,
        scopes: [&Shares; 2],
        method: &str,
        params: Value,
    ) -> Result<Value, Fault> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Inspect {
            terminal: String,
            expected_incarnation_id: Option<String>,
            #[serde(default)]
            scan_child_processes: bool,
        }
        if !params.is_object() {
            return Err(INVALID);
        }
        let q: Inspect = serde_json::from_value(params).map_err(|_| INVALID)?;
        if q.expected_incarnation_id
            .as_ref()
            .is_some_and(|id| id != &q.terminal)
        {
            return Err(DENIED);
        }
        if q.scan_child_processes && method != "terminal.inspectProcess" {
            return Err(INVALID);
        }
        let status = self.with_session(store, scopes, &q.terminal, |session, _| {
            session
                .inspect_process(q.scan_child_processes)
                .map_err(|_| UNAVAILABLE)
        })?;
        Ok(match method {
            "terminal.inspectProcess" => json!({"process":status}),
            "terminal.isRunningAgent" => json!({"isRunningAgent":status.is_running_agent}),
            "terminal.agentStatus" => {
                json!({"agentStatus":{"handle":status.handle,"isRunningAgent":status.is_running_agent,"status":null,
                "launchAgent":status.launch_agent,"verified":status.verified}})
            }
            _ => return Err(INVALID),
        })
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
        let rows = if p.require_unambiguous {
            sessions.placed()
        } else {
            sessions.list()
        };
        for info in rows.map_err(|_| UNAVAILABLE)? {
            if info.state != State::Running {
                continue;
            }
            let Some(&(share, project, epoch)) = shares.get(&info.cwd) else {
                continue;
            };
            if info.unread() {
                if p.require_unambiguous {
                    return Err(UNAVAILABLE);
                }
                continue;
            }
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

/// Each probe rechecks the checkout and registration. Never keep a catalog lock across a wait.
pub(crate) async fn wait(host: std::sync::Arc<crate::Host>, params: Value) -> Result<Value, Fault> {
    use tokio::time::{Duration, Instant, sleep_until};
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Wait {
        terminal: String,
        #[serde(rename = "for")]
        condition: String,
        timeout_ms: Option<u64>,
    }
    if !params.is_object() {
        return Err(INVALID);
    }
    let wait: Wait = serde_json::from_value(params).map_err(|_| INVALID)?;
    let timeout = wait.timeout_ms.unwrap_or(10000);
    if wait.condition != "exit" || timeout > 10000 {
        return Err(INVALID);
    }
    let deadline = Instant::now() + Duration::from_millis(timeout);
    loop {
        let worker = host.clone();
        let handle = wait.terminal.clone();
        let info = tokio::task::spawn_blocking(move || {
            worker.active_terminals.lookup(
                &worker.store,
                [&worker.terminals, &worker.terminal_controls],
                &handle,
            )
        })
        .await
        .map_err(|_| UNAVAILABLE)??;
        let exited = matches!(info.state, State::Exited | State::Stopped);
        if !exited && matches!(info.state, State::Lost | State::Failed) {
            return Err((
                "terminal_unavailable",
                "No confirmed terminal exit is available",
            ));
        }
        if exited || Instant::now() >= deadline {
            let mut result = json!({"handle":info.id,"condition":"exit","satisfied":exited,
                "status":if exited{"exited"}else if info.state==State::Running{"running"}else{"unknown"},"exitCode":info.exit_code});
            match (info.state, info.exit_code) {
                (State::Stopped, _) => result["exitCause"] = json!({"kind":"operator_close"}),
                (State::Exited, Some(code)) => {
                    result["exitCause"] = json!({"kind":"exited","exitCode":code})
                }
                _ => {}
            }
            return Ok(json!({"wait":result}));
        }
        sleep_until(deadline.min(Instant::now() + Duration::from_millis(200))).await;
    }
}
