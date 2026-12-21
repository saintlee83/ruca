//! Waits live on the authenticated socket. Dropping it drops all pending
//! futures. At most one short read per wait can still be finishing.
use super::{Command, DENIED, Fault, Host, INVALID, UNAVAILABLE, Uuid, Value, agents, json};
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::time::{Instant, sleep_until, timeout_at};

const MAX_WAITS: usize = 4;
const POLL: Duration = Duration::from_millis(150);
type Answer = Result<Value, Fault>;
type Pending = BoxFuture<'static, (String, Answer)>;

#[derive(Default)]
pub(crate) struct Waits {
    ids: BTreeSet<String>,
    pending: FuturesUnordered<Pending>,
}

impl Waits {
    pub(crate) fn active(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn start(&mut self, host: Arc<Host>, id: &str, params: Value) -> Result<(), Fault> {
        if !host
            .agent_chats
            .as_ref()
            .is_some_and(|g| g.has_agent_delivery())
        {
            return Err(DENIED);
        }
        let Command::Wait {
            request_id,
            timeout_ms,
        } = serde_json::from_value(json!({"agent.wait":params})).map_err(|_| INVALID)?
        else {
            return Err(INVALID);
        };
        if request_id.is_nil() || !(1..=agents::WAIT_MAX_MS).contains(&timeout_ms) {
            return Err(INVALID);
        }
        if self.ids.len() >= MAX_WAITS || !self.ids.insert(id.to_owned()) {
            return Err((
                "agent_wait_busy",
                "Use at most four simultaneous waits with distinct RPC IDs",
            ));
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let id = id.to_owned();
        self.pending.push(
            async move {
                let reply = wait(host, request_id, deadline).await;
                (id, reply)
            }
            .boxed(),
        );
        Ok(())
    }

    pub(crate) async fn next(&mut self) -> (String, Answer) {
        let (id, result) = self.pending.next().await.expect("active agent wait");
        self.ids.remove(&id);
        (id, result)
    }
}

async fn wait(host: Arc<Host>, request: Uuid, deadline: Instant) -> Answer {
    loop {
        let service = host.clone();
        let sample = tokio::task::spawn_blocking(move || {
            service
                .agent_chats
                .as_ref()
                .ok_or(DENIED)?
                .observe_agent_send(&service.store, &service.id, request)
        });
        // Even a final read cannot keep the connection waiting for a busy
        // database. Never reuse a cached answer after a grant check failed.
        let observed = match timeout_at(deadline + Duration::from_millis(100), sample).await {
            Ok(result) => result.map_err(|_| UNAVAILABLE)??,
            Err(_) => {
                return Ok(json!({"requestId":request,"status":"unproven","reason":"unread"}));
            }
        };
        let now = Instant::now();
        if observed["status"] != "timed_out" || now >= deadline {
            return Ok(observed);
        }
        sleep_until(deadline.min(now + POLL)).await;
    }
}
