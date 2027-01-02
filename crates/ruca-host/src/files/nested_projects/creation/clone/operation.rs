//! Runtime links can be shared. Only this authenticated socket can stop
//! its own request. No global operation lookup or client-supplied identity.
use super::{BTreeMap, DENIED, Fault, INVALID, Value, json};
use crate::Host;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::{task::JoinHandle, time::Instant};
use uuid::Uuid;

const ACTIVE: u8 = 0;
const STOP: u8 = 1;
const SEALED: u8 = 2;
const MAX_OPERATIONS: usize = 64;
const BUSY: Fault = (
    "clone_busy",
    "A clone request is already pending on this connection",
);
pub(super) const UNCONFIRMED: Fault = (
    "clone_unconfirmed",
    "Check the destination and private staging on the host before retrying",
);
type Answer = Result<Value, Fault>;

#[derive(Default)]
pub(super) struct Control(AtomicU8);

impl Control {
    fn cancel(&self) {
        let _ = self
            .0
            .compare_exchange(ACTIVE, STOP, Ordering::AcqRel, Ordering::Acquire);
    }

    pub(super) fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire) == STOP
    }

    /// Exactly one transition can win, including while waiting for the
    /// catalog lock. Once sealed no cancellation is allowed to undo a rename.
    pub(super) fn seal(&self) -> bool {
        self.0
            .compare_exchange(ACTIVE, SEALED, Ordering::AcqRel, Ordering::Acquire)
            != Err(STOP)
    }
}

struct Pending {
    operation: Uuid,
    request: String,
    cancel: Option<String>,
    control: Arc<Control>,
    deadline: Instant,
    job: JoinHandle<Answer>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        // Never abort the worker. It owns the destination lock, the child
        // tree, and the only authority to clean up private staging.
        self.control.cancel();
    }
}

#[derive(Default)]
pub(crate) struct Connection {
    pending: Option<Pending>,
    // Never evict an ID that a delayed cancel could target again.
    settled: BTreeMap<Uuid, &'static str>,
}

fn outcome(status: &str) -> Value {
    json!({"cancelled":status == "cancelled","outcome":status})
}

fn operation(params: &mut Value) -> Result<Uuid, Fault> {
    let raw = params
        .as_object_mut()
        .and_then(|p| p.remove("operationId"))
        .ok_or(INVALID)?;
    let text = raw.as_str().ok_or(INVALID)?;
    Uuid::parse_str(text)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == text)
        .ok_or(INVALID)
}

impl Connection {
    pub(crate) fn active(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn request(
        &mut self,
        host: Arc<Host>,
        id: &str,
        method: &str,
        mut params: Value,
    ) -> Result<Option<Value>, Fault> {
        if !host.repo_clone.enabled() {
            return Err(DENIED);
        }
        let key = operation(&mut params)?;
        if method == "repo.cloneCancel" {
            if !params.as_object().is_some_and(|p| p.is_empty()) {
                return Err(INVALID);
            }
            return self.cancel(id, key);
        }
        if method != "repo.cloneCancellable" {
            return Err(INVALID);
        }
        if self.active() {
            return Err(BUSY);
        }
        if self.settled.contains_key(&key) || self.settled.len() >= MAX_OPERATIONS {
            return Err((
                "clone_operation_used",
                "Use a fresh operation ID and connection",
            ));
        }
        // Validate the exact grant before enqueuing any blocking work.
        host.repo_clone.select(params.clone())?;
        let control = Arc::new(Control::default());
        let worker = control.clone();
        let job = tokio::task::spawn_blocking(move || {
            host.repo_clone
                .select(params)?
                .run(&host.store, Some(&worker))
        });
        self.pending = Some(Pending {
            operation: key,
            request: id.to_owned(),
            cancel: None,
            control,
            job,
            deadline: Instant::now() + Duration::from_secs(135),
        });
        Ok(None)
    }

    fn cancel(&mut self, id: &str, operation: Uuid) -> Result<Option<Value>, Fault> {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.request == id || p.cancel.as_deref() == Some(id))
        {
            return Err(INVALID);
        }
        if let Some(status) = self.settled.get(&operation) {
            return Ok(Some(outcome(status)));
        }
        let p = self
            .pending
            .as_mut()
            .filter(|p| p.operation == operation)
            .ok_or(DENIED)?;
        if p.cancel.is_some() {
            return Err(BUSY);
        }
        p.control.cancel();
        p.cancel = Some(id.to_owned());
        p.deadline = p.deadline.min(Instant::now() + Duration::from_secs(10));
        Ok(None)
    }

    pub(crate) async fn next(&mut self) -> Vec<(String, Answer)> {
        let p = self.pending.as_mut().expect("pending clone");
        // Waiting on &mut JoinHandle is cancellation-safe in serve_socket's
        // select. A heartbeat or another frame cannot discard the result.
        let result = match tokio::time::timeout_at(p.deadline, &mut p.job).await {
            Ok(Ok(reply)) => reply,
            _ => Err(UNCONFIRMED),
        };
        let mut done = self.pending.take().expect("settled clone");
        let status = match &result {
            Ok(data) if data["cancelled"] == true => "cancelled",
            Err(e) if *e == UNCONFIRMED => "unconfirmed",
            _ => "finished",
        };
        self.settled.insert(
            done.operation,
            if status == "unconfirmed" {
                status
            } else {
                "finished"
            },
        );
        let mut replies = vec![(std::mem::take(&mut done.request), result)];
        if let Some(cancel_id) = done.cancel.take() {
            replies.push((cancel_id, Ok(outcome(status))));
        }
        replies
    }
}

#[cfg(test)]
mod tests;
