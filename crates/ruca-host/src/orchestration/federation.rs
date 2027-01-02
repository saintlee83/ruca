//! Explicitly granted structured workers on a second Ruca host.
//! Only the named, reciprocally pinned home may use a dispatch. Control
//! and access to provisional and completed answers are separate decisions.
mod relay;

use super::{
    BTreeMap, BTreeSet, Chats, DENIED, Fault, Grants, INVALID, Scope, Store, UNAVAILABLE, Uuid,
    Value, ensure, failure, json,
};
use crate::{Devices, Host, peer_box};
use anyhow::{Context, Result, bail};
use ruca_remote::{
    PeerEnvelope, RuntimeRequest,
    federation::{Action, Command},
};
use ruca_sessions::chat::runs::{
    Runs,
    peer::{Approval, LivePage, LiveReader, relay::Address},
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

const REQUEST: &[u8] = b"ruca/peer-worker/v1\0";
const RESPONSE: &[u8] = b"ruca/peer-worker-result/v1\0";

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Permit one named home host to start a reviewed dispatch. Review at concurrency one.
    #[arg(long,num_args=4,value_names=["HOME_ENV","RUN","TASK","VERSION"],action=clap::ArgAction::Append,
        requires_all=["identity_file","run_session_worker"])]
    allow_peer_worker: Vec<String>,
    /// Also let the approved home retain, release and stop that task's exact worker.
    #[arg(long, value_name = "TASK", requires = "allow_peer_worker")]
    manage_peer_worker: Vec<Uuid>,
    /// Share this running task's assistant text, including provisional messages.
    #[arg(long, value_name = "TASK", requires = "allow_peer_worker")]
    share_peer_worker_live: Vec<Uuid>,
    /// Also share the completed answer of this exact task with its approved home.
    #[arg(long, value_name = "TASK", requires = "allow_peer_worker")]
    share_peer_worker_output: Vec<Uuid>,
    /// Share this exact dispatch's mailbox questions with its approved home.
    #[arg(long, value_name = "TASK", requires = "allow_peer_worker")]
    share_peer_worker_mail: Vec<Uuid>,
    /// Let the home answer this dispatch's questions. Never launches a provider.
    #[arg(long, value_name = "TASK", requires = "share_peer_worker_mail")]
    allow_peer_worker_replies: Vec<Uuid>,
}
impl Options {
    pub(super) fn empty(&self) -> bool {
        self.allow_peer_worker.is_empty()
            && self.manage_peer_worker.is_empty()
            && self.share_peer_worker_live.is_empty()
            && self.share_peer_worker_output.is_empty()
            && self.share_peer_worker_mail.is_empty()
            && self.allow_peer_worker_replies.is_empty()
    }
}

pub(super) struct Grant {
    home: String,
    key: String,
    index: usize,
    worker: Approval,
    live: Option<Mutex<Option<LiveReader>>>,
    output: bool,
    control: bool,
    mail: bool,
    replies: bool,
}

impl Grant {
    pub(super) fn shares_live(&self) -> bool {
        self.live.is_some()
    }

    pub(super) fn shares_mail(&self) -> bool {
        self.mail
    }
}

pub(super) fn open(
    store: &Store,
    scopes: &[Scope],
    chats: &Chats,
    o: Options,
) -> Result<BTreeMap<Uuid, Grant>> {
    let mut out = BTreeMap::new();
    if o.empty() {
        return Ok(out);
    }
    let environments = store.environments()?;
    let list = &o.allow_peer_worker;
    ensure!(
        list.len().is_multiple_of(4) && list.len() <= 256,
        "Approve up to 64 complete peer worker grants"
    );
    for row in list.chunks_exact(4) {
        let home = &row[0];
        let key = &environments
            .get(home)
            .context("Save the home host first")?
            .host_key;
        peer_box::public_key(key)?;
        let run = row[1].parse::<Uuid>()?;
        let task = row[2].parse::<Uuid>()?;
        let mut found = None;
        for (index, scope) in scopes.iter().enumerate() {
            let grant = &scope.grant;
            let runs = chats.runs(&grant.share.session_cwd)?;
            if runs.show(run).is_err() {
                continue;
            }
            let registration = store
                .repo_settings_registration(&grant.project)?
                .context("Missing grant registration")?;
            let worker = runs
                .approve_peer_worker(run, task, key, &registration, &row[3])
                .context(
                    "Review this task and its exact run at concurrency one before granting access",
                )?;
            found = Some(Grant {
                home: home.clone(),
                key: key.clone(),
                index,
                worker,
                live: o
                    .share_peer_worker_live
                    .contains(&task)
                    .then(Mutex::default),
                output: o.share_peer_worker_output.contains(&task),
                control: o.manage_peer_worker.contains(&task),
                mail: o.share_peer_worker_mail.contains(&task),
                replies: o.allow_peer_worker_replies.contains(&task),
            });
            break;
        }
        ensure!(
            out.insert(
                task,
                found.context("Share the selected run workspace first")?
            )
            .is_none(),
            "Approve one home per remote task"
        );
    }
    for tasks in [
        &o.manage_peer_worker,
        &o.share_peer_worker_live,
        &o.share_peer_worker_output,
        &o.share_peer_worker_mail,
        &o.allow_peer_worker_replies,
    ] {
        ensure!(
            tasks.iter().collect::<BTreeSet<_>>().len() == tasks.len()
                && tasks.iter().all(|t| out.contains_key(t)),
            "Select each approved dispatch at most once per worker permission"
        );
    }
    ensure!(
        out.values().all(|g| !g.replies || g.mail),
        "Share the same dispatch's mail before allowing replies"
    );
    Ok(out)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    request: Uuid,
    command: Command,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    request: Uuid,
    value: Value,
}

fn reading(command: &Command) -> Option<(Address, Option<&str>, u16)> {
    let Command::Read {
        dispatch,
        run,
        session,
        cursor,
        limit,
    } = command
    else {
        return None;
    };
    Some((
        Address {
            dispatch: *dispatch,
            run: *run,
            session: *session,
        },
        cursor.as_deref(),
        *limit,
    ))
}

fn valid(command: &Command) -> bool {
    if let Some((target, cursor, limit)) = reading(command) {
        return LivePage::valid_request(target, cursor, limit);
    }
    match command {
        Command::Fleet { dispatches } => {
            (1..=16).contains(&dispatches.len())
                && dispatches.iter().all(|v| !v.is_nil())
                && dispatches.iter().collect::<BTreeSet<_>>().len() == dispatches.len()
        }
        Command::Start {
            dispatch,
            request_id,
        } => !dispatch.is_nil() && !request_id.is_nil(),
        Command::Show { dispatch }
        | Command::ReadOutput { dispatch, .. }
        | Command::Stop { dispatch }
        | Command::Retain { dispatch }
        | Command::Release { dispatch } => !dispatch.is_nil(),
        _ => relay::valid(command),
    }
}

impl Grants {
    fn with_peer<T>(
        &self,
        store: &Store,
        key: &str,
        id: Uuid,
        f: impl FnOnce(&Grant, &Runs<'_>) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let grant = self.peers.get(&id).filter(|p| p.key == key).ok_or(DENIED)?;
        let scope = &self.scopes[grant.index].grant;
        let chats = self.store.lock(UNAVAILABLE)?;
        let _held = scope.hold_registration(store).map_err(|_| DENIED)?;
        scope.active(store)?;
        let saved = store.environments().map_err(|_| UNAVAILABLE)?;
        if saved.get(&grant.home).is_none_or(|env| env.host_key != key) {
            return Err(DENIED);
        }
        let runs = chats.runs(&scope.share.session_cwd).map_err(failure)?;
        f(grant, &runs)
    }

    fn query_peer(&self, host: &Host, key: &str, command: Command) -> Result<Value, Fault> {
        let store = &host.store;
        let call = |id, op: Action| {
            self.with_peer(store, key, id, |grant, runs| {
                if !grant.control {
                    return Err(DENIED);
                }
                match op {
                    Action::Stop => grant.worker.stop(runs),
                    Action::Retain => grant.worker.retain(runs),
                    Action::Release => grant.worker.release(runs),
                    _ => return Err(INVALID),
                }
                .map_err(failure)
            })
        };
        match command {
            command @ (Command::Pull { .. } | Command::Ack { .. } | Command::Import { .. }) => {
                let target = relay::address(&command).ok_or(INVALID)?;
                self.with_peer(store, key, target.dispatch, |grant, runs| {
                    relay::receive(host, grant, runs, target, command)
                })
            }
            Command::Fleet { dispatches } => {
                let environments = store.environments().map_err(|_| UNAVAILABLE)?;
                if !self.peers.values().any(|g| {
                    g.key == key && environments.get(&g.home).is_some_and(|e| e.host_key == key)
                }) {
                    return Err(DENIED);
                }
                let mut items = Vec::new();
                for id in dispatches {
                    let observation = self
                        .with_peer(store, key, id, |g, runs| {
                            g.worker.show(runs).map_err(failure)
                        })
                        .map(|mut row| row["observation"].take())
                        .unwrap_or_else(|_| json!({"status":"unverifiable","exactWorker":false}));
                    items.push(json!({"dispatchId":id,"observation":observation}));
                }
                Ok(json!({"runtimeEpoch":host.id,"items":items}))
            }
            Command::Start {
                dispatch,
                request_id,
            } => self.with_peer(store, key, dispatch, |g, runs| {
                let worker = self.worker.as_ref().ok_or(DENIED)?.check()?;
                g.worker
                    .start(runs, request_id, worker, host.key.public_key.as_bytes())
                    .map_err(failure)
            }),
            Command::Show { dispatch } => self.with_peer(store, key, dispatch, |g, runs| {
                g.worker.show(runs).map_err(failure)
            }),
            command @ Command::Read { .. } => {
                let (target, cursor, limit) = reading(&command).ok_or(INVALID)?;
                // Only readers of this exact dispatch serialize here. In particular,
                // no shared Chats or catalog guard spans file I/O and page assembly.
                let live = self
                    .peers
                    .get(&target.dispatch)
                    .filter(|g| g.key == key)
                    .and_then(|g| g.live.as_ref())
                    .ok_or(DENIED)?;
                let mut saved = live.lock().map_err(|_| UNAVAILABLE)?;
                let host_key = host.key.public_key.as_bytes();
                let previous = saved.take();
                let mut reader = self.with_peer(store, key, target.dispatch, |g, runs| {
                    g.worker
                        .open_live(runs, target, host_key, previous)
                        .map_err(failure)
                })?;
                let page = reader.page(cursor, limit);
                self.with_peer(store, key, target.dispatch, |g, runs| {
                    g.worker
                        .confirm_live(runs, host_key, &reader)
                        .map_err(|error| match error.kind() {
                            std::io::ErrorKind::WouldBlock => (
                                "worker_updating",
                                "The live reply changed during this read. Retry the same page.",
                            ),
                            _ => failure(error),
                        })
                })?;
                let page = page.map_err(|error| match error.kind() {
                    std::io::ErrorKind::InvalidInput if cursor.is_some() => (
                        "worker_source_changed",
                        "The live answer changed. Start a fresh read.",
                    ),
                    _ => failure(error),
                })?;
                *saved = Some(reader);
                let mut value = serde_json::to_value(page).map_err(|_| UNAVAILABLE)?;
                value["runtimeEpoch"] = json!(host.id);
                Ok(value)
            }
            Command::ReadOutput { dispatch, offset } => {
                self.with_peer(store, key, dispatch, |g, runs| {
                    if !g.output {
                        return Err(DENIED);
                    }
                    g.worker
                        .output(runs, offset)
                        .map_err(|error| match error.kind() {
                            std::io::ErrorKind::WouldBlock => {
                                ("worker_not_completed", "The worker has no completed answer")
                            }
                            _ => failure(error),
                        })
                })
            }
            Command::Retain { dispatch } => call(dispatch, Action::Retain),
            Command::Release { dispatch } => call(dispatch, Action::Release),
            Command::Stop { dispatch } => call(dispatch, Action::Stop),
        }
    }
}

pub(crate) fn receive(host: &Host, method: &str, params: Value) -> Result<Value, Fault> {
    let grants = host
        .runs
        .as_ref()
        .filter(|g| !g.peers.is_empty())
        .ok_or(DENIED)?;
    let proof: PeerEnvelope = serde_json::from_value(params).map_err(|_| INVALID)?;
    let packet: Packet = peer_box::open(&host.key, REQUEST, &proof).map_err(|_| DENIED)?;
    if packet.request.is_nil()
        || method != packet.command.action().method()
        || !valid(&packet.command)
    {
        return Err(INVALID);
    }
    let value = grants.query_peer(host, &proof.sender_key, packet.command)?;
    let receipt = Receipt {
        request: packet.request,
        value,
    };
    let recipient = peer_box::public_key(&proof.sender_key).map_err(|_| DENIED)?;
    Ok(json!(
        peer_box::seal(&host.key, &recipient, RESPONSE, &receipt).map_err(|_| UNAVAILABLE)?
    ))
}

pub(crate) async fn run(db: Devices, environment: String, mut command: Command) -> Result<Value> {
    let live = if let Some((address, cursor, limit)) = reading(&command) {
        ensure!(
            LivePage::valid_request(address, cursor, limit),
            "Select a nonzero run, task and session with nextCursor from a live read or omit --cursor"
        );
        Some((address, cursor.map(str::to_owned), limit))
    } else {
        ensure!(
            command.action().is_relay() || valid(&command),
            "Select nonzero dispatch and request IDs, up to 16 distinct workers"
        );
        None
    };
    let remote = peer_box::environment(&environment)?;
    let target = remote.host_key.clone();
    let key = db.identity()?.1;
    let action = command.action();
    let delivery = if action.is_relay() {
        Some(relay::prepare(&key, &target, &mut command)?)
    } else {
        None
    };
    ensure!(valid(&command), "Select a valid peer worker mail request");
    let request = Uuid::new_v4();
    let proof = peer_box::seal(
        &key,
        &peer_box::public_key(&target)?,
        REQUEST,
        &Packet { request, command },
    )?;
    ensure!(
        proof.ciphertext.len() <= 16_384,
        "This worker request exceeds the transport limit"
    );
    let response =
        peer_box::exchange(remote.clone(), RuntimeRequest::PeerWorker(action, proof)).await?;
    if response["ok"] != true {
        bail!(match response["error"]["code"].as_str() {
            Some("permission_denied") => "The peer did not approve this worker or operation",
            Some("terminal_kept_open") => "The worker is protected by its owner",
            Some("worker_updating") =>
                "The worker updated its answer during this read. Retry the same page.",
            Some("worker_source_changed") =>
                "The live answer changed. Read again without --cursor.",
            Some("worker_not_completed") => "The peer has no completed answer for this worker",
            Some("invalid_run") => "Review the selected peer run, dependencies and saved task",
            _ => "The worker host refused this request",
        })
    }
    let result: PeerEnvelope = serde_json::from_value(response["result"].clone())?;
    ensure!(result.sender_key == target, "Unexpected worker host");
    let receipt: Receipt = if matches!(action, Action::Pull | Action::Read) {
        peer_box::open_page(&key, RESPONSE, &result)?
    } else {
        peer_box::open(&key, RESPONSE, &result)?
    };
    ensure!(
        receipt.request == request,
        "The reply belongs to another request"
    );
    if let Some((address, cursor, limit)) = live {
        ensure!(
            peer_box::environment(&environment)? == remote,
            "The worker host changed during this read"
        );
        ruca_remote::Offer::read_environment(&remote)?;
        let mut value = receipt.value;
        let epoch = value
            .as_object_mut()
            .and_then(|o| o.remove("runtimeEpoch"))
            .context("Missing worker runtime")?;
        ensure!(
            epoch
                .as_str()
                .is_some_and(|id| !id.is_empty() && id.len() <= 128)
                && epoch == response["_meta"]["runtimeId"],
            "Unexpected worker runtime"
        );
        let page: LivePage = serde_json::from_value(value)
            .map_err(|_| anyhow::anyhow!("Invalid live worker response"))?;
        ensure!(
            page.matches(address, cursor.as_deref(), limit),
            "The reply belongs to another worker or cursor"
        );
        let mut value = serde_json::to_value(page)?;
        value["runtimeEpoch"] = epoch;
        Ok(value)
    } else if let Some(delivery) = delivery {
        ensure!(
            peer_box::environment(&environment)?.host_key == target,
            "The worker host changed during delivery"
        );
        delivery.finish(receipt.value)
    } else {
        Ok(receipt.value)
    }
}
