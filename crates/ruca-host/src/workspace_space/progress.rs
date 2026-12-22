//! The walker keeps only the latest counters and one measurement per approved
//! workspace. Slow and late consumers each advance their own delivery cursor.
use super::{Job, Root};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

const INTERVAL: Duration = Duration::from_millis(100);

pub(super) struct Tick {
    first: Arc<Value>,
    progress: Value,
    measurements: Vec<Value>,
}

pub(super) struct Progress {
    started: u64,
    total: usize,
    remaining: BTreeMap<String, usize>,
    measurements: Vec<Value>,
    first: Option<Arc<Value>>,
    last: Option<Instant>,
}

impl Progress {
    pub(super) fn new(roots: &[Root], started: u64) -> Self {
        let mut remaining = BTreeMap::new();
        for root in roots {
            *remaining
                .entry(root.grant.project.runtime_id())
                .or_default() += 1;
        }
        Self {
            started,
            total: roots.len(),
            remaining,
            measurements: Vec::new(),
            first: None,
            last: None,
        }
    }

    pub(super) fn begin(&mut self, job: &Job, repo: &str, name: &str) {
        if self.last.is_none_or(|last| last.elapsed() >= INTERVAL) {
            self.send(job, Some(repo), Some(name));
        }
    }

    pub(super) fn complete(&mut self, job: &Job, repo_id: &str, row: &Value) {
        if let Some(count) = self.remaining.get_mut(repo_id) {
            *count -= 1;
        }
        self.measurements.push(json!({
            "worktreeId":row["worktreeId"],"executionHostId":row["executionHostId"],
            "status":row["status"],"sizeBytes":row["sizeBytes"]
        }));
        if self.measurements.len() == self.total {
            self.send(job, None, None);
        }
    }

    fn send(&mut self, job: &Job, repo: Option<&str>, name: Option<&str>) {
        let updated = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(self.started)
            .max(self.started);
        let progress = json!({
            "state":"running","startedAt":self.started,"updatedAt":updated,
            "totalRepoCount":self.remaining.len(),
            "scannedRepoCount":self.remaining.values().filter(|&&n|n==0).count(),
            "totalWorktreeCount":self.total,"scannedWorktreeCount":self.measurements.len(),
            "currentRepoDisplayName":repo,"currentWorktreeDisplayName":name,
        });
        self.last = Some(Instant::now());
        let first = self
            .first
            .get_or_insert_with(|| Arc::new(progress.clone()))
            .clone();
        job.progress.send_replace(Some(Arc::new(Tick {
            first,
            progress,
            measurements: self.measurements.clone(),
        })));
    }
}

pub(super) struct Subscription {
    updates: watch::Receiver<Option<Arc<Tick>>>,
    from_start: bool,
    sent: Option<usize>,
}

impl Subscription {
    pub(super) fn new(job: &Job) -> Self {
        let updates = job.progress.subscribe();
        let from_start = updates.borrow().is_none();
        Self {
            updates,
            from_start,
            sent: None,
        }
    }
    pub(super) fn ready(&self) -> bool {
        self.updates
            .borrow()
            .as_ref()
            .is_some_and(|t| self.sent.is_none_or(|n| t.measurements.len() > n))
    }
    pub(super) async fn wait(&mut self) {
        let sent = self.sent;
        let _ = self
            .updates
            .wait_for(|t| {
                t.as_ref()
                    .is_some_and(|t| sent.is_none_or(|n| t.measurements.len() > n))
            })
            .await;
    }
    pub(super) fn take(&mut self, scan_id: &str) -> Option<Value> {
        let tick = self.updates.borrow().clone()?;
        // A small directory may finish during the authorization check. Keep
        // the actual first tick for initial readers. Late joiners start with
        // the latest measurement batch instead.
        if self.from_start && self.sent.is_none() {
            self.sent = Some(0);
            let mut progress = tick.first.as_ref().clone();
            progress["scanId"] = scan_id.into();
            return Some(json!({"kind":"progress","progress":progress}));
        }
        let count = tick.measurements.len();
        if self.sent.is_some_and(|n| count <= n) {
            return None;
        }
        let mut progress = tick.progress.clone();
        let added = &tick.measurements[self.sent.unwrap_or(0)..];
        if !added.is_empty() {
            progress["completedMeasurements"] = json!(added);
        }
        self.sent = Some(count);
        progress["scanId"] = scan_id.into();
        Some(json!({"kind":"progress","progress":progress}))
    }
}
