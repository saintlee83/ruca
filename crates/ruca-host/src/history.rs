//! One owner-selected Codex home. Only aggregate size is sent to runtime pairings.
use crate::{
    files::browse::Grant,
    shares::{DENIED, Fault, INVALID, guard_wsl},
};
use cap_std::fs::Dir;
use ruca_workspace::history_usage::{Usage, measure};
use serde_json::Value;
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub const READ: &str = "workspaceCleanup.codexHistoryDiskUsage";
pub const RELEASE: &str = "workspaceCleanup.releaseCodexHistoryDiskUsage";
pub const CAPABILITY: &str = "workspaceCleanup.codexHistoryUsage.v1";
const CANCELLED: Fault = (
    "cancelled",
    "No consumer is waiting for this history measurement",
);
const LIMIT: Fault = (
    "request_limit",
    "Too many pending history reads on this connection",
);
const TTL: Duration = Duration::from_secs(300);
type Outcome = Result<Usage, Fault>;

struct Job {
    home: Dir,
    cancelled: AtomicBool,
    result: watch::Sender<Option<Outcome>>,
}
#[derive(Default)]
struct State {
    cached: Option<(Instant, Usage)>,
    active: Option<Arc<Job>>,
    readers: usize,
    worker_running: bool,
}
pub(crate) struct Service {
    grant: Grant,
    state: Mutex<State>,
}
impl Service {
    pub fn open(path: &Path) -> anyhow::Result<Arc<Self>> {
        guard_wsl(path).map_err(|(_, m)| anyhow::anyhow!(m))?;
        Ok(Arc::new(Self {
            grant: Grant::open(path)?,
            state: Mutex::default(),
        }))
    }
    pub async fn current(self: &Arc<Self>) -> Result<Dir, Fault> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || service.grant.checked_root())
            .await
            .map_err(|_| DENIED)?
    }

    // Exactly one blocking walk runs at a time. If a cancelled worker has yet to retire,
    // new readers share a single queued replacement instead of spawning more walkers.
    fn drive(self: Arc<Self>) {
        loop {
            let job = {
                let mut state = self.state.lock().unwrap();
                let Some(job) = state.active.clone() else {
                    state.worker_running = false;
                    return;
                };
                job
            };
            let usage = measure(&job.home, &job.cancelled);
            let checked = self.grant.checked_root().map(|_| usage);
            let mut state = self.state.lock().unwrap();
            if state
                .active
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &job))
            {
                state.active = None;
                state.readers = 0;
                if !job.cancelled.load(Ordering::Acquire) {
                    if let Ok(value) = checked {
                        state.cached = Some((Instant::now(), value));
                    }
                    job.result.send_replace(Some(checked));
                }
            }
        }
    }

    fn leave(&self, job: &Arc<Job>) {
        let mut state = self.state.lock().unwrap();
        if state
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, job))
        {
            state.readers -= 1;
            if state.readers == 0 {
                job.cancelled.store(true, Ordering::Release);
                job.result.send_replace(Some(Err(CANCELLED)));
                state.active = None;
            }
        }
    }
}
struct Reader {
    service: Arc<Service>,
    job: Arc<Job>,
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.service.leave(&self.job);
    }
}
struct Pending {
    id: String,
    consumer: Option<String>,
    reader: Option<Reader>,
    result: watch::Receiver<Option<Outcome>>,
}
#[derive(Default)]
pub(crate) struct Connection {
    pending: Vec<Pending>,
}

pub fn consumer(params: &Value, required: bool) -> Result<Option<&str>, Fault> {
    let obj = params.as_object().ok_or(INVALID)?;
    if obj.is_empty() && !required {
        return Ok(None);
    }
    let value = obj
        .get("consumerId")
        .and_then(Value::as_str)
        .ok_or(INVALID)?;
    if obj.len() != 1 || value.is_empty() || value.encode_utf16().count() > 128 {
        return Err(INVALID);
    }
    Ok(Some(value))
}

impl Connection {
    pub fn active(&self) -> bool {
        !self.pending.is_empty()
    }
    pub async fn read(
        &mut self,
        service: &Arc<Service>,
        id: &str,
        consumer: Option<&str>,
    ) -> Result<Option<Usage>, Fault> {
        if self.pending.len() >= 16 {
            return Err(LIMIT);
        }
        if self.pending.iter().any(|p| p.id == id) {
            return Err(INVALID);
        }
        let home = service.current().await?;
        let (cached, start) = self.join(service, home, id, consumer);
        if start {
            let service = service.clone();
            tokio::task::spawn_blocking(move || service.drive());
        }
        Ok(cached)
    }
    fn join(
        &mut self,
        service: &Arc<Service>,
        home: Dir,
        id: &str,
        consumer: Option<&str>,
    ) -> (Option<Usage>, bool) {
        let mut state = service.state.lock().unwrap();
        if let Some((since, value)) = state.cached
            && since.elapsed() < TTL
        {
            return (Some(value), false);
        }
        let job = state
            .active
            .get_or_insert_with(|| {
                Arc::new(Job {
                    home,
                    cancelled: AtomicBool::new(false),
                    result: watch::channel(None).0,
                })
            })
            .clone();
        state.readers += 1;
        self.pending.push(Pending {
            id: id.into(),
            consumer: consumer.map(str::to_owned),
            result: job.result.subscribe(),
            reader: Some(Reader {
                service: service.clone(),
                job,
            }),
        });
        let start = !state.worker_running;
        state.worker_running = true;
        (None, start)
    }
    pub fn release(&mut self, consumer: &str) {
        for pending in self
            .pending
            .iter_mut()
            .filter(|p| p.consumer.as_deref() == Some(consumer))
        {
            pending.reader.take();
        }
    }
    pub async fn next(&mut self) -> (String, Outcome) {
        // Outstanding reads share one job. An abandoned earlier job can already have a reply.
        let index = self
            .pending
            .iter()
            .position(|p| p.result.borrow().is_some())
            .unwrap_or(0);
        let value = match self.pending[index].result.wait_for(Option::is_some).await {
            Ok(value) => (*value).unwrap(),
            Err(_) => Err(CANCELLED),
        };
        let pending = self.pending.swap_remove(index);
        (pending.id, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    #[test]
    fn history_consumer_uses_original_utf16_limit_and_strict_shape() {
        let exact = "🦀".repeat(64);
        assert!(consumer(&json!({"consumerId":exact}), true).is_ok());
        for p in [
            json!({"consumerId":format!("{}!",exact)}),
            json!({"consumerId":""}),
            json!({"consumerId":null}),
            json!({"path":"/"}),
            json!([]),
        ] {
            assert_eq!(consumer(&p, false), Err(INVALID));
        }
        assert_eq!(consumer(&json!({}), false), Ok(None));
        assert_eq!(consumer(&json!({}), true), Err(INVALID));
    }
    #[tokio::test]
    async fn history_shared_walk_releases_only_its_connection_and_retires_before_retry() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let service = Service::open(&root).unwrap();
        let home = || service.grant.checked_root().unwrap();
        let mut a = Connection::default();
        let mut b = Connection::default();
        assert!(a.join(&service, home(), "a1", Some("settings")).1);
        assert!(!a.join(&service, home(), "a2", Some("settings")).1);
        assert!(!b.join(&service, home(), "b1", Some("settings")).1);
        let first = service.state.lock().unwrap().active.clone().unwrap();
        a.release("settings");
        a.release("settings");
        assert!(!first.cancelled.load(Ordering::Acquire));
        assert_eq!(service.state.lock().unwrap().readers, 1);
        drop(b);
        assert!(first.cancelled.load(Ordering::Acquire));
        assert_eq!(a.next().await.1.unwrap_err(), CANCELLED);
        assert_eq!(a.next().await.1.unwrap_err(), CANCELLED);
        assert!(!a.join(&service, home(), "anonymous", None).1);
        a.release("anonymous");
        let second = service.state.lock().unwrap().active.clone().unwrap();
        assert!(!second.cancelled.load(Ordering::Acquire));
        service.clone().drive();
        assert!(a.next().await.1.unwrap().complete);
        assert!(a.join(&service, home(), "cached", None).0.is_some());
        service.state.lock().unwrap().cached.as_mut().unwrap().0 = Instant::now() - TTL;
        fs::create_dir(root.join("sessions")).unwrap();
        fs::write(root.join("sessions/rollout-a.jsonl"), "private").unwrap();
        assert!(a.join(&service, home(), "new", None).1);
        service.clone().drive();
        assert_eq!(a.next().await.1.unwrap().rollouts, 1);
    }
}
