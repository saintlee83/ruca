//! A pairing may propose one new page in the local window. The connection
//! owns the permit. It never gets a page handle or any data from the browser.
use crate::{
    Host,
    shares::{DENIED, Fault, INVALID},
    worktree_ps::Grant,
};
use anyhow::{Result, ensure};
use futures_util::future::BoxFuture;
use ruca_sessions::desktop::{
    self,
    browser::{self, Decision, Permit},
};
use ruca_workspace::{Store, canonical_path};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    task::spawn_blocking,
};
use uuid::Uuid;

pub(super) const BUSY: Fault = (
    "browser_review_busy",
    "Finish the pending browser review first",
);
const UNAVAILABLE: Fault = (
    "browser_review_unavailable",
    "Open the approved workspace in Ruca and close any dialogs",
);
const UNKNOWN: Fault = (
    "browser_review_unknown",
    "The local decision could not be confirmed",
);
const DUPLICATE: Fault = (
    "browser_review_duplicate",
    "This request ID has already been used",
);

pub(super) struct Grants {
    allowed: Vec<Grant>,
    seen: Mutex<BTreeSet<Uuid>>,
    slot: Arc<Semaphore>,
}

impl Grants {
    pub fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            paths.len() <= 32,
            "Choose at most 32 workspaces for browser review"
        );
        Ok(Self {
            allowed: Grant::capture(store, paths, credentials, true)?,
            seen: Mutex::default(),
            slot: Arc::new(Semaphore::new(1)),
        })
    }

    pub fn enabled(&self) -> bool {
        !self.allowed.is_empty()
    }

    fn prepare(&self, store: &Store, params: Params) -> Result<(Permit, desktop::Command), Fault> {
        let path = Path::new(&params.worktree);
        let grant = self
            .allowed
            .iter()
            .find(|g| g.share.path == path || g.share.supplied_path == path)
            .ok_or(DENIED)?;
        let _hold = grant.hold_registration(store).map_err(|_| DENIED)?;
        grant.active(store)?;
        if canonical_path(path).map_err(|_| DENIED)? != grant.share.path {
            return Err(DENIED);
        }
        // Do not evict a used ID to make room for a replay. A new host
        // process has a new set of grants and a new request budget.
        {
            let mut seen = self.seen.lock().map_err(|_| UNAVAILABLE)?;
            if seen.contains(&params.request_id) {
                return Err(DUPLICATE);
            }
            if seen.len() >= 4096 {
                return Err((
                    "browser_review_limit",
                    "This host has reached its browser request limit",
                ));
            }
            seen.insert(params.request_id);
        }
        let (permit, proposal) = Permit::issue(
            store,
            &grant.project,
            path,
            grant.share.directory(),
            params.request_id,
            params.url,
        )
        .map_err(|_| UNAVAILABLE)?;
        Ok((permit, desktop::Command::ReviewBrowser(Box::new(proposal))))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Params {
    request_id: Uuid,
    worktree: String,
    url: Option<String>,
}

impl Params {
    fn parse(method: &str, raw: Value) -> Result<Self, Fault> {
        if !raw.is_object() || raw.get("url").is_some_and(|url| !url.is_string()) {
            return Err(INVALID);
        }
        let params: Self = serde_json::from_value(raw).map_err(|_| INVALID)?;
        if params.worktree.is_empty()
            || params.worktree.len() > ruca_transport::catalog::WORKTREE_PATH_BYTES
            || !Path::new(&params.worktree).is_absolute()
            || params.worktree.chars().any(char::is_control)
            || params.request_id.get_version_num() != 4
            || params.request_id.get_variant() != uuid::Variant::RFC4122
            || (method == "browser.openUrl" && params.url.is_none())
            || params
                .url
                .as_deref()
                .is_some_and(|url| browser::address(url).is_err())
        {
            return Err(INVALID);
        }
        Ok(params)
    }
}

enum Stage {
    Submitting(BoxFuture<'static, Result<Permit, Fault>>),
    Awaiting(BoxFuture<'static, Result<Decision, Fault>>),
}
struct Pending {
    id: String,
    request: Uuid,
    _slot: OwnedSemaphorePermit,
    stage: Stage,
}

#[derive(Default)]
pub(super) struct Connection(Option<Pending>);

impl Connection {
    pub fn active(&self) -> bool {
        self.0.is_some()
    }

    pub fn start(
        &mut self,
        host: Arc<Host>,
        id: &str,
        method: &str,
        raw: Value,
    ) -> Result<(), Fault> {
        if !host.browser_review.enabled() {
            return Err(DENIED);
        }
        let params = Params::parse(method, raw)?;
        let slot = host
            .browser_review
            .slot
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let request = params.request_id;
        let submit = async move {
            let profile = host.store.profile_dir().to_owned();
            let (permit, command) =
                spawn_blocking(move || host.browser_review.prepare(&host.store, params))
                    .await
                    .map_err(|_| UNAVAILABLE)??;
            // Only the future owned by this socket holds the permit. A
            // blocking IPC operation can finish later without keeping it alive.
            let reply =
                spawn_blocking(move || desktop::ask(&profile, &command, desktop::ANSWER_LIMIT))
                    .await
                    .map_err(|_| UNAVAILABLE)?
                    .map_err(|_| UNAVAILABLE)?;
            if reply.message != browser::SUBMITTED {
                return Err(UNAVAILABLE);
            }
            Ok(permit)
        };
        self.0 = Some(Pending {
            id: id.to_owned(),
            request,
            _slot: slot,
            stage: Stage::Submitting(Box::pin(submit)),
        });
        Ok(())
    }

    /// The first response says only that review is on screen. The same
    /// socket receives one final result, without a URL or a tab identifier.
    pub async fn next(&mut self) -> (String, Result<Value, Fault>) {
        let active = self.0.as_mut().expect("an active review");
        let request = active.request;
        let result = match &mut active.stage {
            Stage::Submitting(start) => match start.await {
                Err(fault) => Err(fault),
                Ok(permit) => {
                    let wait = async move {
                        let receiver = permit.receiver();
                        let decision = spawn_blocking(move || receiver.wait()).await;
                        drop(permit);
                        decision.map_err(|_| UNKNOWN)?.map_err(|_| UNKNOWN)
                    };
                    active.stage = Stage::Awaiting(Box::pin(wait));
                    return (
                        active.id.clone(),
                        Ok(json!({
                            "requestId":request,"status":"submitted","opened":false
                        })),
                    );
                }
            },
            Stage::Awaiting(wait) => wait.await.map(|decision| {
                json!({
                    "requestId":request,"status":decision,"opened":decision == Decision::Opened
                })
            }),
        };
        let ended = self.0.take().expect("the completed review");
        (ended.id, result)
    }
}
