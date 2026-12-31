//! One scoped, coalesced state subscription per socket. Read grants are
//! checked again at every sample and the output queue holds one update.
use crate::{
    Host,
    shares::{DENIED, Fault, INVALID},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;
use uuid::Uuid;

type Reply = Result<Value, Fault>;
const STOPPED: Fault = ("subscription_ended", "The observation worker stopped");

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "agentSession.subscribe"
            | "agentSession.subscribeStatus"
            | "agentSession.unsubscribe"
            | "accounts.subscribe"
            | "accounts.unsubscribe"
            | "orchestration.workerDockSubscribe"
            | "ruca.orchestration.workerDockUnsubscribe"
            | "orchestration.workerApprovalsSubscribe"
            | "orchestration.workerApprovalsUnsubscribe"
    )
}

struct Stream {
    request: String,
    subscription: Uuid,
    stop: &'static str,
    chat: Option<Uuid>,
    receiver: mpsc::Receiver<Reply>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub(super) struct Connection(Option<Stream>);
impl Connection {
    pub(super) fn active(&self) -> bool {
        self.0.is_some()
    }
    pub(super) fn handle(
        &mut self,
        host: &Arc<Host>,
        id: &str,
        method: &str,
        params: Value,
    ) -> Result<Option<Value>, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        if matches!(
            method,
            "agentSession.unsubscribe"
                | "accounts.unsubscribe"
                | "ruca.orchestration.workerDockUnsubscribe"
                | "orchestration.workerApprovalsUnsubscribe"
        ) {
            let stream = self.0.as_ref().ok_or(DENIED)?;
            if method != stream.stop
                || params["subscriptionId"].as_str() != Some(&stream.subscription.to_string())
                || fields
                    .keys()
                    .any(|s| s != "sessionId" && s != "subscriptionId")
                || params
                    .get("sessionId")
                    .is_some_and(|s| stream.chat.is_none_or(|c| s != &c.to_string()))
            {
                return Err(DENIED);
            }
            self.0 = None;
            return Ok(Some(json!({"unsubscribed":true})));
        }
        if self.active() {
            return Err(("subscription_busy", "End the current observation first"));
        }
        let mut chat = None;
        let stop = match method {
            "agentSession.subscribe" => {
                if fields.len() != 1 {
                    return Err(INVALID);
                }
                let id = params["sessionId"]
                    .as_str()
                    .ok_or(INVALID)?
                    .parse::<Uuid>()
                    .map_err(|_| INVALID)?;
                chat = Some(id);
                "agentSession.unsubscribe"
            }
            "agentSession.subscribeStatus" if fields.is_empty() => "agentSession.unsubscribe",
            "accounts.subscribe" if fields.is_empty() => {
                if !host
                    .agent_chats
                    .as_ref()
                    .is_some_and(|grants| grants.has_accounts())
                {
                    return Err(DENIED);
                }
                "accounts.unsubscribe"
            }
            "orchestration.workerDockSubscribe" => "ruca.orchestration.workerDockUnsubscribe",
            "orchestration.workerApprovalsSubscribe" => "orchestration.workerApprovalsUnsubscribe",
            _ => return Err(INVALID),
        };
        if (method.starts_with("agentSession.") && host.agent_chats.is_none())
            || (method.starts_with("orchestration.") && host.runs.is_none())
        {
            return Err(DENIED);
        }
        let (tx, receiver) = mpsc::channel(1);
        let subscription = Uuid::new_v4();
        let host = host.clone();
        let method = method.to_owned();
        let task = tokio::spawn(async move {
            let mut old = None;
            let mut version = 0u64;
            loop {
                let worker = host.clone();
                let p = params.clone();
                let topic = method.clone();
                let outcome = tokio::task::spawn_blocking(move || sample(&worker, &topic, p, chat))
                    .await
                    .unwrap_or(Err(STOPPED));
                let next = match outcome {
                    Err(fault) => {
                        let _ = tx.send(Err(fault)).await;
                        break;
                    }
                    Ok(data) => data,
                };
                if old.as_ref() != Some(&next) {
                    let event = json!({"type":if old.is_none(){"snapshot"}else{"update"},"subscriptionId":subscription,"revision":version,"data":next});
                    if tx.send(Ok(event)).await.is_err() {
                        break;
                    }
                    old = Some(next);
                    version += 1;
                }
                tokio::time::sleep(Duration::from_millis(750)).await;
            }
        });
        self.0 = Some(Stream {
            request: id.to_owned(),
            subscription,
            stop,
            chat,
            receiver,
            task,
        });
        Ok(None)
    }
    pub(super) async fn next(&mut self) -> (String, Reply) {
        let stream = self.0.as_mut().expect("active observation");
        let result = stream.receiver.recv().await.unwrap_or(Err(STOPPED));
        let id = stream.request.clone();
        if result.is_err() {
            self.0 = None;
        }
        (id, result)
    }
}

fn sample(host: &Host, method: &str, params: Value, chat: Option<Uuid>) -> Reply {
    match method {
        // Reuse the exact list projection. A sample rechecks the account's
        // original registration and directory and each eligible chat slot.
        "accounts.subscribe" => {
            host.agent_chats
                .as_ref()
                .ok_or(DENIED)?
                .query(&host.store, "accounts.list", params)
        }
        "agentSession.subscribe" | "agentSession.subscribeStatus" => host
            .agent_chats
            .as_ref()
            .ok_or(DENIED)?
            .observe(&host.store, chat),
        "orchestration.workerDockSubscribe" => host.runs.as_ref().ok_or(DENIED)?.query(
            &host.store,
            "orchestration.workerDockRead",
            params,
        ),
        "orchestration.workerApprovalsSubscribe" => host.runs.as_ref().ok_or(DENIED)?.query(
            &host.store,
            "ruca.orchestration.pending",
            params,
        ),
        _ => Err(INVALID),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_a_socket_aborts_its_observation_even_with_no_more_changes() {
        // A quiet account list could otherwise keep the sampling loop alive
        // indefinitely without another send to notice a closed receiver.
        let (held, released) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        let (_, receiver) = mpsc::channel(1);
        let connection = Connection(Some(Stream {
            request: "watch".into(),
            subscription: Uuid::new_v4(),
            stop: "accounts.unsubscribe",
            chat: None,
            receiver,
            task,
        }));
        drop(connection);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), released)
                .await
                .expect("subscription task survived its connection")
                .is_err()
        );
    }
}
