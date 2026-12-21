//! One explicit question from a local chat to an approved bot mailbox.
//! Only owners submit replies. Network delivery does not touch the chat,
//! launch a provider or move the operator's inbox cursor.
use super::{
    Address, Devices, FAILED, Host, PeerEnvelope, Remote, Request, RuntimeRequest, peer_box,
};
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use ruca_remote::PeerMailAction;
use ruca_workspace::Environment;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf};
use uuid::Uuid;

const REQUEST: &[u8] = b"ruca/peer-mail-question/v1\0";
const RESPONSE: &[u8] = b"ruca/peer-mail-receipt/v1\0";

#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct Text {
    /// Up to 4096 bytes. Prefer a private file for sensitive text.
    #[arg(long)]
    body: Option<String>,
    #[arg(long)]
    body_file: Option<PathBuf>,
}
impl Text {
    pub(super) fn read(self) -> Result<String> {
        let text = if let Some(path) = self.body_file {
            let mut text = String::new();
            std::fs::File::open(path)?
                .take(4097)
                .read_to_string(&mut text)?;
            text
        } else {
            self.body.unwrap_or_default()
        };
        ensure!(valid_body(&text), "Expected 1 to 4096 bytes of plain text");
        Ok(text)
    }
}
fn valid_body(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= 4096
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reply {
    pub(crate) id: Uuid,
    pub(crate) body: String,
}
impl Reply {
    fn valid(&self, a: &Address) -> bool {
        !self.id.is_nil() && self.id != a.message_id && valid_body(&self.body)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
enum Operation {
    Deliver { subject: String, body: String },
    Pull { sequence: i64 },
    Ack { sequence: i64, id: Uuid },
    Return { sequence: i64, reply: Reply },
}
impl Operation {
    fn action(&self) -> PeerMailAction {
        match self {
            Self::Deliver { .. } => PeerMailAction::Deliver,
            Self::Pull { .. } => PeerMailAction::Pull,
            Self::Ack { .. } => PeerMailAction::Ack,
            Self::Return { .. } => PeerMailAction::Return,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    request: Uuid,
    address: Address,
    operation: Operation,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "camelCase", deny_unknown_fields)]
enum Outcome {
    Delivered { sequence: i64 },
    Pulled { reply: Option<Reply> },
    Acknowledged { id: Uuid },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    request: Uuid,
    outcome: Outcome,
}

fn validate_address(address: &Address) -> Result<()> {
    Request::Status {
        address: address.clone(),
    }
    .validate()
}

pub(crate) fn receive(host: &Host, method: &str, params: Value) -> Result<Value, Fault> {
    let envelope: PeerEnvelope = serde_json::from_value(params).map_err(|_| INVALID)?;
    let packet: Packet = peer_box::open(&host.key, REQUEST, &envelope).map_err(|_| DENIED)?;
    if packet.request.is_nil() || packet.operation.action().method() != method {
        return Err(INVALID);
    }
    let peer = &envelope.sender_key;
    let (environment, _) = host
        .store
        .environments()
        .map_err(|_| FAILED)?
        .into_iter()
        .find(|(_, e)| e.host_key == *peer)
        .ok_or(DENIED)?;
    let a = &packet.address;
    validate_address(a).map_err(|_| INVALID)?;
    let chats = ruca_sessions::Store::at(host.store.profile_dir())
        .and_then(|s| s.chats())
        .map_err(|_| FAILED)?;
    if matches!(packet.operation, Operation::Return { .. }) {
        chats.info(a.conversation).map_err(|_| DENIED)?;
    } else {
        chats.bot(a.bot).map_err(|_| DENIED)?;
    }
    let mut db = host.devices.lock().map_err(|_| FAILED)?;
    let outcome = match packet.operation {
        Operation::Deliver { subject, body } => {
            if !valid_body(&body) {
                return Err(INVALID);
            }
            let request = Request::Send {
                address: a.clone(),
                subject,
                body,
            };
            request.validate().map_err(|_| INVALID)?;
            let delivery = db.receive_mail(peer, &environment, &request, true)?;
            Outcome::Delivered {
                sequence: delivery["sequence"].as_i64().ok_or(FAILED)?,
            }
        }
        Operation::Pull { sequence } => {
            let (actual, reply, _) = db.pending_reply(peer, a)?;
            if sequence != actual {
                return Err(DENIED);
            }
            Outcome::Pulled { reply }
        }
        Operation::Ack { sequence, id } => {
            db.confirm_reply(peer, a, sequence, id)?;
            Outcome::Acknowledged { id }
        }
        Operation::Return { sequence, reply } => {
            if !reply.valid(a) {
                return Err(INVALID);
            }
            db.accept_reply(peer, a, sequence, &reply)?;
            Outcome::Acknowledged { id: reply.id }
        }
    };
    drop(db);
    // A runtime pairing alone must never reveal the answer in a pull
    // response. Reuse the host-to-host envelope for the response as well.
    let recipient = peer_box::public_key(peer).map_err(|_| DENIED)?;
    let result = Receipt {
        request: packet.request,
        outcome,
    };
    Ok(json!(
        peer_box::seal(&host.key, &recipient, RESPONSE, &result).map_err(|_| FAILED)?
    ))
}

fn check_local(a: &Address, asking: bool) -> Result<()> {
    validate_address(a)?;
    let chats = ruca_sessions::Store::open_default()?.chats()?;
    if asking {
        chats
            .info(a.conversation)
            .context("Unknown local conversation")?;
    } else {
        chats.bot(a.bot).context("Unknown local bot")?;
    }
    Ok(())
}
fn local(fault: Fault) -> anyhow::Error {
    anyhow::anyhow!("{}", fault.1)
}

async fn exchange(
    db: &Devices,
    environment: Environment,
    a: &Address,
    operation: Operation,
) -> Result<Outcome> {
    let key = db.identity()?.1;
    let peer = environment.host_key.clone();
    let recipient = peer_box::public_key(&peer)?;
    let request = Uuid::new_v4();
    let action = operation.action();
    let packet = Packet {
        request,
        address: a.clone(),
        operation,
    };
    let envelope = peer_box::seal(&key, &recipient, REQUEST, &packet)?;
    let reply = peer_box::exchange(
        environment,
        RuntimeRequest::PeerMailExchange(action, envelope),
    )
    .await?;
    if reply["ok"] != true {
        bail!(match reply["error"]["code"].as_str() {
            Some("permission_denied") => "Peer did not authorize this conversation or message",
            Some("request_conflict") => "The peer recorded different contents for that ID",
            Some("inbox_full") => "The peer mailbox is full",
            _ => "Peer did not accept the mailbox operation",
        });
    }
    let sealed: PeerEnvelope = serde_json::from_value(reply["result"].clone())?;
    ensure!(sealed.sender_key == peer, "Unexpected mailbox host");
    let receipt: Receipt = peer_box::open(&key, RESPONSE, &sealed)?;
    ensure!(
        receipt.request == request,
        "Mailbox receipt belongs to another request"
    );
    Ok(receipt.outcome)
}

pub(super) async fn ask(
    db: &mut Devices,
    remote: Remote,
    subject: String,
    body: String,
) -> Result<Value> {
    use ring::digest::{SHA256, digest};
    let a = &remote.address;
    check_local(a, true)?;
    let env = peer_box::environment(&remote.environment)?;
    let peer = env.host_key.clone();
    let request = Request::Send {
        address: a.clone(),
        subject: subject.clone(),
        body: body.clone(),
    };
    request.validate()?;
    let fingerprint = digest(&SHA256, &serde_json::to_vec(&request)?);
    db.reserve_question(&peer, a, fingerprint.as_ref())
        .map_err(local)?;
    let Outcome::Delivered { sequence } =
        exchange(db, env, a, Operation::Deliver { subject, body }).await?
    else {
        bail!("Expected a question receipt")
    };
    db.confirm_question(&peer, a, sequence).map_err(local)?;
    Ok(
        json!({"messageId":a.message_id,"bot":a.bot,"conversationId":a.conversation,
        "sequence":sequence,"status":"delivered"}),
    )
}

pub(super) fn answer(db: &mut Devices, remote: Remote, id: Uuid, body: String) -> Result<Value> {
    let a = &remote.address;
    check_local(a, false)?;
    let env = peer_box::environment(&remote.environment)?;
    let reply = Reply { id, body };
    ensure!(reply.valid(a), "Use a new nonzero reply ID and plain text");
    let (sequence, replayed, acknowledged) = db
        .answer_question(&env.host_key, a, &reply)
        .map_err(local)?;
    Ok(
        json!({"messageId":a.message_id,"replyId":id,"sequence":sequence,
        "status":if acknowledged{"acknowledged"}else{"ready"},"replayed":replayed}),
    )
}

pub(super) async fn pull(db: &mut Devices, remote: Remote) -> Result<Value> {
    let a = &remote.address;
    check_local(a, true)?;
    let env = peer_box::environment(&remote.environment)?;
    let (sequence, _) = db.saved_reply(&env.host_key, a).map_err(local)?;
    let Outcome::Pulled { reply } =
        exchange(db, env.clone(), a, Operation::Pull { sequence }).await?
    else {
        bail!("Expected a mailbox reply")
    };
    let Some(reply) = reply else {
        return Ok(json!({"messageId":a.message_id,"sequence":sequence,"status":"pending"}));
    };
    ensure!(reply.valid(a), "Invalid mailbox reply");
    check_local(a, true)?;
    let changed = db
        .accept_reply(&env.host_key, a, sequence, &reply)
        .map_err(local)?;
    // Respond only after the exact answer is durable. A failed acknowledgment
    // leaves it readable locally and a retry repeats the same acknowledgment.
    let receipt = exchange(
        db,
        env,
        a,
        Operation::Ack {
            sequence,
            id: reply.id,
        },
    )
    .await
    .context("Reply was saved. Retry pull to confirm delivery")?;
    ensure!(
        matches!(receipt,Outcome::Acknowledged{id} if id==reply.id),
        "Expected the exact reply acknowledgment"
    );
    Ok(
        json!({"messageId":a.message_id,"sequence":sequence,"replyId":reply.id,"body":reply.body,
        "status":"acknowledged","replayed":!changed}),
    )
}

pub(super) async fn send_back(db: &mut Devices, remote: Remote) -> Result<Value> {
    let a = &remote.address;
    check_local(a, false)?;
    let env = peer_box::environment(&remote.environment)?;
    let peer = env.host_key.clone();
    let (sequence, reply, acked) = db.pending_reply(&peer, a).map_err(local)?;
    let reply = reply.context("No answer has been recorded")?;
    let reply_id = reply.id;
    if !acked {
        let result = exchange(db, env, a, Operation::Return { sequence, reply }).await?;
        ensure!(
            matches!(result,Outcome::Acknowledged{id} if id==reply_id),
            "Expected the exact reply acknowledgment"
        );
        db.confirm_reply(&peer, a, sequence, reply_id)
            .map_err(local)?;
    }
    Ok(
        json!({"messageId":a.message_id,"sequence":sequence,"replyId":reply_id,
        "status":"acknowledged","replayed":acked}),
    )
}

pub(super) fn response(db: &Devices, remote: Remote) -> Result<Value> {
    let a = &remote.address;
    check_local(a, true)?;
    let env = peer_box::environment(&remote.environment)?;
    let (sequence, reply) = db.saved_reply(&env.host_key, a).map_err(local)?;
    Ok(match reply {
        Some(reply) => json!({"messageId":a.message_id,"sequence":sequence,"replyId":reply.id,
            "body":reply.body,"status":"received"}),
        None => json!({"messageId":a.message_id,"sequence":sequence,"status":"pending"}),
    })
}
