use super::Grants;
use crate::{
    catalog::repo_id,
    files,
    shares::{DENIED, Fault, INVALID},
};
use anyhow::{Context, Result, ensure};
use ruca_workspace::{
    Store, canonical_path,
    ports::{StopTarget, selected_listener},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

struct Service {
    grant: usize,
    target: StopTarget,
    port: u16,
    sent: Mutex<bool>,
}
impl Service {
    async fn listening(&self, grants: &Grants, store: &Store) -> Result<bool, Fault> {
        let g = &grants.grants[self.grant];
        let (_, boundaries) = g.current(store)?;
        if !self.target.active() {
            return Ok(false);
        }
        let deadline = Instant::now() + Duration::from_secs(12);
        let rows = selected_listener(store, &g.share.path, self.target.pid(), self.port, deadline)
            .await
            .map_err(|_| ("port_unavailable", "Could not verify the current listener"))?;
        let allowed = files::observed_cwd_filter(store, &g.share, &grants.protected)?;
        let visible = rows.iter().any(|r| allowed(&r.cwd));
        if g.current(store)?.1 != boundaries {
            return Err(DENIED);
        }
        Ok(visible && self.target.active() && Instant::now() <= deadline)
    }
}

pub(crate) struct Stops {
    grants: Grants,
    services: BTreeMap<(u32, u16), Service>,
}
impl Stops {
    pub(crate) async fn open(
        store: &Store,
        values: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            values.len().is_multiple_of(3) && values.len() <= 48,
            "Choose at most 16 worktree listeners to stop"
        );
        let paths: BTreeSet<_> = values
            .chunks_exact(3)
            .map(|v| PathBuf::from(&v[0]))
            .collect();
        let grants = Grants::open(store, &paths.into_iter().collect::<Vec<_>>(), credentials)?;
        let mut services = BTreeMap::new();
        for v in values.chunks_exact(3) {
            let path = canonical_path(Path::new(&v[0]))?;
            let grant = grants
                .grants
                .iter()
                .position(|g| g.share.path == path)
                .context("Unknown listener worktree")?;
            let pid = v[1].parse()?;
            let port = v[2].parse()?;
            ensure!(
                port > 0 && !services.contains_key(&(pid, port)),
                "Choose distinct listening PID and port pairs"
            );
            let service = Service {
                grant,
                target: StopTarget::open(pid)?,
                port,
                sent: Mutex::new(false),
            };
            ensure!(
                service.listening(&grants, store).await.unwrap_or(false),
                "The selected process must own a listener in the approved worktree"
            );
            services.insert((pid, port), service);
        }
        Ok(Self { grants, services })
    }

    pub(crate) fn stop(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if self.services.is_empty() {
            return Err(DENIED);
        }
        let host = method == "workspacePorts.killHost";
        let p = params
            .as_object()
            .filter(|p| {
                p.keys().all(|k| {
                    matches!(k.as_str(), "pid" | "port")
                        || if host {
                            matches!(k.as_str(), "worktree" | "executionHostId")
                        } else {
                            k == "repoId"
                        }
                })
            })
            .ok_or(INVALID)?;
        let number = |k: &str| {
            p.get(k)
                .and_then(Value::as_u64)
                .filter(|n| *n > 0)
                .ok_or(INVALID)
        };
        let pid = u32::try_from(number("pid")?).map_err(|_| INVALID)?;
        let port = u16::try_from(number("port")?).map_err(|_| INVALID)?;
        let service = self.services.get(&(pid, port)).ok_or(DENIED)?;
        let grant = &self.grants.grants[service.grant];
        if host {
            let worktree = p.get("worktree").and_then(Value::as_str).ok_or(INVALID)?;
            let host = p
                .get("executionHostId")
                .and_then(Value::as_str)
                .ok_or(INVALID)?;
            if !grant.share.matches(worktree) {
                return Err(DENIED);
            }
            if host != "local" {
                return Ok(
                    json!({"ok":false,"reason":"The selected listener belongs to another execution host."}),
                );
            }
        } else if let Some(repo) = p.get("repoId")
            && repo.as_str().ok_or(INVALID)? != repo_id(&grant.project)
        {
            return Err(DENIED);
        }
        let mut sent = service
            .sent
            .try_lock()
            .map_err(|_| ("busy", "This listener is already being checked"))?;
        grant.current(store)?;
        if *sent {
            return Ok(
                json!({"ok":false,"reason":"The stop request was already sent to this process."}),
            );
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ("port_unavailable", "Could not check the selected listener"))?;
        if !runtime.block_on(service.listening(&self.grants, store))? {
            return Ok(
                json!({"ok":false,"reason":"The approved process is no longer listening in this worktree."}),
            );
        }
        if service.target.terminate().is_err() && service.target.active() {
            return Ok(json!({"ok":false,"reason":"Could not stop the selected process."}));
        }
        *sent = true;
        Ok(json!({"ok":true}))
    }
}
