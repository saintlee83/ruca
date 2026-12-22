//! Share a single read-only review for identical scan parameters. Progress
//! consumers keep independent append cursors and never share execution grants.
mod cache;
use super::{
    BAD, CACHED, Choice, Connection, DENIED, Fault, Grants, INVALID, Root, STREAM, Scan, Store,
};
use crate::Host;
use cache::{Saved, Scope};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

const BUSY: Fault = ("cleanup_busy", "Another cleanup review is in progress");
const CHANGED: Fault = (
    "cleanup_changed",
    "The checkout, catalog or editor reports changed during the review",
);
const LIMIT: Fault = (
    "cleanup_scan_limit",
    "Select fewer cleanup worktrees for this request",
);
const CANCELLED: Fault = ("cancelled", "The cleanup review has no remaining readers");
const MAX_BYTES: usize = 3 * 1024 * 1024;
type Answer = Result<Value, Fault>;

impl Scan {
    fn params(&self) -> Answer {
        serde_json::to_value(self).map_err(|_| BAD)
    }
    fn parse(grants: &Grants, p: &Value) -> Result<(Self, String), Fault> {
        let mut p = p.clone();
        let fields = p.as_object_mut().ok_or(INVALID)?;
        let key = match fields.remove("scanId") {
            Some(Value::String(s)) if !s.is_empty() && s.encode_utf16().count() <= 128 => s,
            None => Uuid::new_v4().to_string(),
            _ => return Err(INVALID),
        };
        if fields.get("worktreeIds").is_some_and(Value::is_null) {
            return Err(INVALID);
        }
        let mut scan: Self = serde_json::from_value(p).map_err(|_| INVALID)?;
        if scan
            .worktree_ids
            .as_ref()
            .is_some_and(|ids| ids.len() > 500)
            || scan.skip_git_worktree_ids.len() > 20_000
        {
            return Err(INVALID);
        }
        // Validate the entire selection before joining another caller's scan.
        if let Some(ids) = &mut scan.worktree_ids {
            let mut seen = std::collections::HashSet::new();
            for id in ids.iter() {
                grants.choice(id)?;
            }
            ids.retain(|id| seen.insert(id.clone()));
        }
        scan.skip_git_worktree_ids.sort_unstable();
        scan.skip_git_worktree_ids.dedup();
        for id in &scan.skip_git_worktree_ids {
            grants.choice(id)?;
        }
        Ok((scan, key))
    }
    fn full(&self) -> bool {
        self.include_all_workspaces && self.worktree_ids.is_none()
    }
}

#[derive(Default)]
pub(super) struct State {
    active: Option<Arc<Job>>,
    running: bool,
    readers: usize,
    outstanding: usize,
    cached: Option<Saved>,
}

struct Update {
    value: Result<Arc<Value>, Fault>,
    total: usize,
    done: bool,
}
impl Update {
    fn count(&self) -> usize {
        self.value
            .as_ref()
            .ok()
            .and_then(|v| v["candidates"].as_array())
            .map_or(0, Vec::len)
    }
}

pub(super) struct Job {
    scan: Scan,
    stop: AtomicBool,
    deadline: Instant,
    scope: OnceLock<Arc<Scope>>,
    events: watch::Sender<Option<Arc<Update>>>,
}
impl Job {
    fn new(scan: Scan) -> Self {
        Self {
            scan,
            stop: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(15),
            scope: OnceLock::new(),
            events: watch::channel(None).0,
        }
    }
    pub(super) fn check(&self) -> Result<(), Fault> {
        if self.stop.load(Ordering::Acquire) {
            return Err(CANCELLED);
        }
        if Instant::now() >= self.deadline {
            return Err(LIMIT);
        }
        Ok(())
    }
    pub(super) fn begin(
        &self,
        store: &Store,
        choices: &[&Choice],
        at: u64,
        revision: u64,
        catalog: &Handle,
    ) -> Result<(), Fault> {
        self.check()?;
        let scope = Scope::capture(store, choices, revision, catalog, self)?;
        self.scope.set(Arc::new(scope)).map_err(|_| BAD)?;
        self.progress(at, &[], &[])
    }
    pub(super) fn progress(&self, at: u64, found: &[Value], errors: &[Value]) -> Result<(), Fault> {
        self.check()?;
        let total = if self.scan.include_all_workspaces || self.scan.worktree_ids.is_some() {
            self.scope.get().ok_or(BAD)?.len()
        } else {
            found.len()
        };
        let progress = json!({"scannedAt":at,"candidates":found,"errors":errors});
        let value = bounded(progress)?;
        self.events.send_replace(Some(Arc::new(Update {
            value: Ok(value),
            total,
            done: false,
        })));
        Ok(())
    }
}

fn bounded(value: Value) -> Result<Arc<Value>, Fault> {
    // Reserve space for the scan ID, counters and progress wrapper.
    if serde_json::to_vec(&value).map_err(|_| BAD)?.len() > MAX_BYTES - 4096 {
        return Err(LIMIT);
    }
    Ok(Arc::new(value))
}

impl Grants {
    fn perform(&self, store: &Store, job: &Job) -> Result<Arc<Value>, Fault> {
        let _slot = self.slot.try_lock().map_err(|_| BUSY)?;
        let value = self.review_observed(store, false, &job.scan.params()?, Some(job))?;
        job.check()?;
        job.scope.get().ok_or(BAD)?.verify(self, store)?;
        job.check()?;
        bounded(value)
    }
    fn drive(&self, store: &Store) {
        loop {
            let job = {
                let mut state = self.scans.lock().unwrap();
                let Some(job) = state.active.clone() else {
                    state.running = false;
                    return;
                };
                job
            };
            let result = self.perform(store, &job);
            let mut state = self.scans.lock().unwrap();
            if state.active.as_ref().is_some_and(|a| Arc::ptr_eq(a, &job)) {
                state.active = None;
                state.readers = 0;
                if let (Ok(result), Some(scope)) = (&result, job.scope.get())
                    && job.scan.full()
                {
                    state.cached =
                        Some(Saved::new(scope.clone(), job.scan.clone(), result.clone()));
                }
                let total = result
                    .as_ref()
                    .ok()
                    .and_then(|v| v["candidates"].as_array())
                    .map_or(0, Vec::len);
                job.events.send_replace(Some(Arc::new(Update {
                    value: result,
                    total,
                    done: true,
                })));
            }
        }
    }
}

pub(super) struct Pending {
    id: String,
    scan_id: Option<String>,
    sent: Option<usize>,
    updates: watch::Receiver<Option<Arc<Update>>>,
    job: Arc<Job>,
    host: Arc<Host>,
    check: Option<JoinHandle<Result<(), Fault>>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut state = self.host.cleanup.scans.lock().unwrap();
        state.outstanding -= 1;
        if state
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &self.job))
        {
            state.readers -= 1;
            if state.readers == 0 {
                self.job.stop.store(true, Ordering::Release);
                state.active = None;
            }
        }
    }
}

impl Pending {
    fn ready(&self) -> bool {
        self.updates.borrow().as_ref().is_some_and(|update| {
            update.done
                || self.scan_id.is_some() && self.sent.is_none_or(|count| update.count() > count)
        })
    }
    async fn wait(&mut self) {
        let sent = self.sent;
        let stream = self.scan_id.is_some();
        let _ = self
            .updates
            .wait_for(|v| {
                v.as_ref()
                    .is_some_and(|e| e.done || stream && sent.is_none_or(|count| e.count() > count))
            })
            .await;
    }
    async fn validate(&mut self) -> Result<(), Fault> {
        // An interrupted select! may have completed an old verification while
        // the socket was processing another request.
        if self.check.as_ref().is_some_and(JoinHandle::is_finished) {
            self.check = None
        }
        if self.check.is_none() {
            let host = self.host.clone();
            let scope = self.job.scope.get().cloned().ok_or(BAD)?;
            self.check = Some(tokio::task::spawn_blocking(move || {
                scope.verify(&host.cleanup, &host.store)
            }));
        }
        let checked = self.check.as_mut().ok_or(BAD)?.await.map_err(|_| BAD)?;
        self.check = None;
        checked
    }
    fn frame(&mut self, update: &Update) -> Result<(Value, bool), Fault> {
        let value = update.value.as_ref().map_err(|e| *e)?;
        let Some(key) = &self.scan_id else {
            return Ok((value.as_ref().clone(), true));
        };
        let rows = value["candidates"].as_array().ok_or(BAD)?;
        if self.sent.is_none_or(|n| n < rows.len()) {
            let start = self.sent.unwrap_or(0);
            // Preserve a first discovery frame even for a very fast scan.
            let end = if self.sent.is_none() { 0 } else { rows.len() };
            self.sent = Some(end);
            return Ok((
                json!({"kind":"progress","progress":{"scanId":key,"scannedAt":value["scannedAt"],
                "totalWorktreeCount":update.total,"scannedWorktreeCount":end,
                "candidateMode":"append","candidates":&rows[start..end],"errors":value["errors"]}}),
                false,
            ));
        }
        if !update.done {
            return Err(BAD);
        }
        Ok((json!({"kind":"result","result":value.as_ref()}), true))
    }
}

impl Connection<'_> {
    pub(crate) fn active(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) async fn request(
        &mut self,
        host: &Arc<Host>,
        id: &str,
        method: &str,
        p: &Value,
    ) -> Result<Option<Value>, Fault> {
        if !self.service.enabled() {
            return Err(DENIED);
        }
        if method == CACHED {
            if !p.is_null() && p.as_object().is_none_or(|obj| !obj.is_empty()) {
                return Err(INVALID);
            }
            let host = host.clone();
            return tokio::task::spawn_blocking(move || host.cleanup.cached(&host.store).map(Some))
                .await
                .map_err(|_| BAD)?;
        }
        if !matches!(method, "workspaceCleanup.scan" | STREAM)
            || self.pending.iter().any(|r| r.id == id)
        {
            return Err(INVALID);
        }
        if self.pending.len() >= 4 {
            return Err(BUSY);
        }
        let (scan, key) = Scan::parse(self.service, p)?;
        let (job, start) = {
            let mut state = self.service.scans.lock().map_err(|_| BAD)?;
            if state.outstanding >= 16 || state.active.as_ref().is_some_and(|job| job.scan != scan)
            {
                return Err(BUSY);
            }
            let job = state
                .active
                .get_or_insert_with(|| Arc::new(Job::new(scan)))
                .clone();
            state.readers += 1;
            state.outstanding += 1;
            let start = !state.running;
            state.running = true;
            (job, start)
        };
        self.pending.push(Pending {
            id: id.into(),
            scan_id: (method == STREAM).then_some(key),
            sent: None,
            updates: job.events.subscribe(),
            job,
            host: host.clone(),
            check: None,
        });
        if start {
            let host = host.clone();
            tokio::task::spawn_blocking(move || host.cleanup.drive(&host.store));
        }
        Ok(None)
    }

    pub(crate) async fn next(&mut self) -> (String, Answer, bool) {
        let index = self
            .pending
            .iter()
            .position(Pending::ready)
            .or_else(|| self.pending.iter().position(|p| p.scan_id.is_some()))
            .unwrap_or(0);
        let p = &mut self.pending[index];
        p.wait().await;
        let fault = p
            .updates
            .borrow()
            .as_ref()
            .and_then(|u| u.value.as_ref().err())
            .copied();
        let frame = if let Some(fault) = fault {
            Err(fault)
        } else {
            p.validate().await.and_then(|()| {
                let update = p.updates.borrow().clone().ok_or(BAD)?;
                p.frame(&update)
            })
        };
        let id = p.id.clone();
        let streaming = p.scan_id.is_some() && frame.is_ok();
        if !matches!(frame, Ok((_, false))) {
            self.pending.swap_remove(index);
        } else {
            self.pending.rotate_left(index + 1);
        }
        (id, frame.map(|(reply, _)| reply), streaming)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_inspection::cleanup::ProjectKind;
    use std::fs;

    #[test]
    fn cleanup_full_scan_only_and_editor_revision_limits_survive_coalescing() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().join("profile"));
        let work = temp.path().join("work");
        fs::create_dir(&work)?;
        store.add_as(&work, ProjectKind::Folder)?;
        let grants = Grants::open(&store, &[work], &[])?;
        let all = json!({"includeAllWorkspaces":true});
        let (scan, _) = Scan::parse(&grants, &all).unwrap();
        assert!(scan.full());
        let (empty, _) = Scan::parse(
            &grants,
            &json!({"includeAllWorkspaces":true,"worktreeIds":[]}),
        )
        .unwrap();
        assert!(!empty.full());
        let share = &grants.list[0].share().id;
        let (explicit, _) =
            Scan::parse(&grants, &json!({"worktreeIds":[share,share],"scanId":"s"})).unwrap();
        assert_eq!(explicit.worktree_ids.unwrap().len(), 1);
        assert!(Scan::parse(&grants, &json!({"worktreeIds":null})).is_err());
        let job = Job::new(scan);
        let review = grants.perform(&store, &job).unwrap();
        assert_eq!(review["candidates"].as_array().unwrap().len(), 1);
        let scope = job.scope.get().unwrap();
        scope.verify(&grants, &store).unwrap();
        let editor = Uuid::new_v4();
        grants
            .report(&store, editor, &json!({"worktreeIds":[share]}))
            .unwrap();
        assert_eq!(scope.verify(&grants, &store), Err(CHANGED));
        grants.release(editor);
        assert_eq!(scope.verify(&grants, &store), Err(CHANGED));
        Ok(())
    }

    #[test]
    fn cleanup_cancelled_or_oversized_scans_are_not_publishable() {
        let job = Job::new(Scan::default());
        job.stop.store(true, Ordering::Release);
        assert_eq!(job.check(), Err(CANCELLED));
        assert!(matches!(
            bounded(json!({"data":"x".repeat(MAX_BYTES)})),
            Err(LIMIT)
        ));
    }
}
