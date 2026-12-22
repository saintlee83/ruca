//! Owner-selected workspace storage measurements. One blocking walker serves
//! all current consumers. Each connection controls only its own requests.
mod analysis;
mod measure;
mod pages;
mod progress;
#[cfg(test)]
mod tests;

use crate::{
    files,
    shares::{DENIED, Fault, INVALID, guard_wsl},
    worktree_ps::Grant,
};
use anyhow::{Result, ensure};
use pages::Pages;
use progress::{Subscription, Tick};
use ruca_workspace::{ProjectKind, Store, Workspace, lineage::Checkout};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

const ANALYZE: &str = "workspaceSpace.analyze";
pub(super) const STREAM: &str = "workspaceSpace.analyzeStream";
const CANCEL: &str = "workspaceSpace.cancel";
const CACHED: &str = "workspaceSpace.getCachedAnalysis";
const PAGE: &str = "workspaceSpace.getAnalysisPage";
const CANCELLED: Fault = ("cancelled", "No clients are waiting for this scan");
const UNAVAILABLE: Fault = (
    "workspace_space_unavailable",
    "Could not inspect workspace storage",
);
const BUSY: Fault = (
    "request_limit",
    "Too many workspace storage reads are pending",
);
type Answer = Result<Value, Fault>;
type Outcome = Result<Arc<Value>, Fault>;

pub(super) fn handles(method: &str) -> bool {
    matches!(method, ANALYZE | STREAM | CANCEL | CACHED | PAGE)
}

struct Root {
    grant: Grant,
    checkout: Option<Checkout>,
    nested: Vec<Handle>,
}

struct Job {
    stop: AtomicBool,
    result: watch::Sender<Option<Outcome>>,
    progress: watch::Sender<Option<Arc<Tick>>>,
}
#[derive(Default)]
struct State {
    cache: Pages,
    active: Option<Arc<Job>>,
    readers: usize,
    pending: usize,
    running: bool,
}

struct Service {
    store: Store,
    roots: Vec<Root>,
    protected: Vec<Handle>,
    state: Mutex<State>,
}

pub(super) struct Grants(Arc<Service>);

fn nested(paths: &[PathBuf]) -> Result<Vec<Handle>, Fault> {
    if paths.len() > 128 {
        return Err(DENIED);
    }
    paths
        .iter()
        .map(|path| {
            guard_wsl(path)?;
            Handle::from_path(path).map_err(|_| DENIED)
        })
        .collect()
}

impl Grants {
    pub(super) fn enabled(&self) -> bool {
        !self.0.roots.is_empty()
    }
    pub(super) fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            paths.len() <= 32,
            "Share at most 32 active worktrees for disk usage"
        );
        let (grants, protected) = Grant::capture_protected(store, paths, credentials, true)?;
        let mut roots = Vec::new();
        let mut count = 0;
        for grant in grants {
            let share = &grant.share;
            ensure!(
                share.supplied_path.symlink_metadata()?.is_dir()
                    && [&share.path, &share.project].iter().all(|path| path
                        .to_str()
                        .is_some_and(|s| s.len() <= 1024 && !s.chars().any(char::is_control))),
                "Choose an ordinary workspace directory with a short UTF-8 path"
            );
            let checkout = (grant.project.kind == ProjectKind::Git)
                .then(|| Checkout::read(&grant.project.path, &share.path))
                .transpose()?;
            let (_, paths) = share
                .active(store)
                .map_err(|_| anyhow::anyhow!("The workspace changed"))?;
            count += paths.len();
            ensure!(
                count <= 128,
                "Too many nested projects in the selected worktrees"
            );
            let nested = nested(&paths)
                .map_err(|_| anyhow::anyhow!("Cannot verify nested workspace boundaries"))?;
            roots.push(Root {
                grant,
                checkout,
                nested,
            });
        }
        Ok(Self(Arc::new(Service {
            store: store.clone(),
            roots,
            protected,
            state: Mutex::default(),
        })))
    }
}

impl Service {
    fn current(&self) -> Result<Vec<Workspace>, Fault> {
        let mut rows = Vec::with_capacity(self.roots.len());
        // All registrations share the same catalog lock. Keep the first
        // lease while validating later roots, then release it before walking.
        let mut catalog = None;
        for root in &self.roots {
            let grant = &root.grant;
            catalog.get_or_insert(grant.hold_registration(&self.store).map_err(|_| DENIED)?);
            files::check_root(&grant.share)?;
            let (workspace, paths) = grant.share.active(&self.store)?;
            if let Some(pin) = &root.checkout
                && Checkout::read(&grant.project.path, &grant.share.path)
                    .as_ref()
                    .ok()
                    != Some(pin)
            {
                return Err(DENIED);
            }
            if paths.len() != root.nested.len()
                || nested(&paths)?.iter().any(|id| !root.nested.contains(id))
            {
                return Err(DENIED);
            }
            rows.push(workspace);
        }
        Ok(rows)
    }

    fn validate(self: &Arc<Self>) -> JoinHandle<Result<(), Fault>> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || service.current().map(drop))
    }

    // If the last reader cancels during the walk, at most one replacement
    // waits. No connection can accumulate abandoned blocking workers.
    fn drive(self: Arc<Self>) {
        loop {
            let job = {
                let mut state = self.state.lock().unwrap();
                let Some(job) = state.active.clone() else {
                    state.running = false;
                    return;
                };
                job
            };
            let outcome = self.analyze(&job).map(Arc::new);
            let mut state = self.state.lock().unwrap();
            if state
                .active
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(&job, current))
            {
                state.active = None;
                state.readers = 0;
                if let Ok(analysis) = &outcome {
                    state.cache.publish(analysis)
                }
                job.result.send_replace(Some(outcome));
            }
        }
    }
}

struct Pending {
    id: String,
    scan_id: String,
    service: Arc<Service>,
    job: Arc<Job>,
    result: watch::Receiver<Option<Outcome>>,
    progress: Option<Subscription>,
    cancelled: bool,
    validation: Option<JoinHandle<Result<(), Fault>>>,
}

impl Pending {
    fn ready(&self) -> bool {
        self.cancelled
            || self.result.borrow().is_some()
            || self.progress.as_ref().is_some_and(Subscription::ready)
    }
    async fn wait(&mut self) {
        if self.ready() {
            return;
        }
        if let Some(progress) = &mut self.progress {
            tokio::select! {
                _ = self.result.wait_for(Option::is_some) => (),
                _ = progress.wait() => (),
            }
        } else {
            let _ = self.result.wait_for(Option::is_some).await;
        }
    }
    fn cancel(&mut self) -> bool {
        if self.cancelled {
            return false;
        }
        let mut state = self.service.state.lock().unwrap();
        if !state
            .active
            .as_ref()
            .is_some_and(|j| Arc::ptr_eq(j, &self.job))
        {
            return false;
        }
        self.cancelled = true;
        state.readers -= 1;
        if state.readers == 0 {
            self.job.stop.store(true, Ordering::Release);
            state.active = None;
        }
        true
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel();
        self.service.state.lock().unwrap().pending -= 1;
    }
}

#[derive(Default)]
pub(super) struct Connection {
    pending: Vec<Pending>,
}

fn scan_id(params: &Value) -> Result<Option<&str>, Fault> {
    let obj = params.as_object().ok_or(INVALID)?;
    if obj.is_empty() {
        return Ok(None);
    }
    obj.get("scanId")
        .and_then(Value::as_str)
        .filter(|v| obj.len() == 1 && !v.is_empty() && v.encode_utf16().count() <= 256)
        .map(Some)
        .ok_or(INVALID)
}

impl Connection {
    pub(super) fn active(&self) -> bool {
        !self.pending.is_empty()
    }

    fn cancel(&mut self, key: Option<&str>) -> bool {
        let mut hit = false;
        for p in &mut self.pending {
            if key.is_none_or(|key| key == p.scan_id) {
                hit |= p.cancel()
            }
        }
        hit
    }

    fn join(
        &mut self,
        service: &Arc<Service>,
        id: &str,
        scan_id: String,
        streaming: bool,
    ) -> Result<bool, Fault> {
        if self.pending.len() >= 8 {
            return Err(BUSY);
        }
        if self.pending.iter().any(|p| p.id == id) {
            return Err(INVALID);
        }
        let mut state = service.state.lock().unwrap();
        if state.pending >= 32 {
            return Err(BUSY);
        }
        let job = state
            .active
            .get_or_insert_with(|| {
                Arc::new(Job {
                    stop: AtomicBool::new(false),
                    result: watch::channel(None).0,
                    progress: watch::channel(None).0,
                })
            })
            .clone();
        state.readers += 1;
        state.pending += 1;
        let launch = !state.running;
        state.running = true;
        drop(state);
        // Attach the replacement first so a duplicate scan ID never causes
        // an unrelated shared walk to stop.
        self.cancel(Some(&scan_id));
        self.pending.push(Pending {
            id: id.to_owned(),
            scan_id,
            service: service.clone(),
            result: job.result.subscribe(),
            progress: streaming.then(|| Subscription::new(&job)),
            job,
            cancelled: false,
            validation: None,
        });
        Ok(launch)
    }

    pub(super) async fn request(
        &mut self,
        grants: &Grants,
        id: &str,
        method: &str,
        p: &Value,
    ) -> Result<Option<Value>, Fault> {
        if !grants.enabled() {
            return Err(DENIED);
        }
        let service = &grants.0;
        match method {
            ANALYZE | STREAM => {
                let key = scan_id(p)?
                    .map(str::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                if self.join(service, id, key, method == STREAM)? {
                    let service = service.clone();
                    tokio::task::spawn_blocking(move || service.drive());
                }
                Ok(None)
            }
            CANCEL => {
                let cancelled = self.cancel(scan_id(p)?);
                service.validate().await.map_err(|_| UNAVAILABLE)??;
                Ok(Some(json!({"cancelled":cancelled})))
            }
            CACHED | PAGE => {
                if method == CACHED && !p.is_null() && p.as_object().is_none_or(|m| !m.is_empty()) {
                    return Err(INVALID);
                }
                service.validate().await.map_err(|_| UNAVAILABLE)??;
                let answer = {
                    let mut state = service.state.lock().map_err(|_| UNAVAILABLE)?;
                    if method == CACHED {
                        state.cache.cached()
                    } else {
                        state.cache.page(p)?
                    }
                };
                service.validate().await.map_err(|_| UNAVAILABLE)??;
                Ok(Some(answer))
            }
            _ => Err(INVALID),
        }
    }

    /// Stream frames, including the single final frame, use the original RPC ID.
    /// Errors still travel as normal failed RPC responses.
    pub(super) async fn next(&mut self) -> (String, Answer, bool) {
        let index = self
            .pending
            .iter()
            .position(Pending::ready)
            .or_else(|| self.pending.iter().position(|p| p.progress.is_some()))
            .unwrap_or(0);
        let p = &mut self.pending[index];
        p.wait().await;
        // Keep the reply in the queue if select! receives another socket frame.
        // Recheck before every send, including progress and the last page token.
        if p.validation.as_ref().is_some_and(JoinHandle::is_finished) {
            p.validation = None;
        }
        let check = p.validation.get_or_insert_with(|| p.service.validate());
        let validated = check
            .await
            .map_err(|_| UNAVAILABLE)
            .and_then(|result| result);
        p.validation = None;
        let result = p.result.borrow().clone();
        if validated.is_ok()
            && !p.cancelled
            && !matches!(result, Some(Err(_)))
            && let Some(progress) = &mut p.progress
            && let Some(frame) = progress.take(&p.scan_id)
        {
            let id = p.id.clone();
            self.pending.rotate_left(index + 1);
            return (id, Ok(frame), true);
        }
        let pending = self.pending.swap_remove(index);
        let streaming = pending.progress.is_some();
        let answer = validated.and_then(|()| {
            if pending.cancelled {
                let reply = json!({"ok":false,"cancelled":true});
                return Ok(if streaming {
                    json!({"kind":"result","result":reply})
                } else {
                    reply
                });
            }
            let analysis = result.ok_or(UNAVAILABLE)??;
            if streaming {
                pending
                    .service
                    .state
                    .lock()
                    .map_err(|_| UNAVAILABLE)?
                    .cache
                    .stream_result(analysis)
            } else {
                Ok(json!({"ok":true,"analysis":analysis.as_ref()}))
            }
        });
        let stream_frame = streaming && answer.is_ok();
        (pending.id.clone(), answer, stream_frame)
    }
}
