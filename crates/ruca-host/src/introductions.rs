//! Owner-mediated introductions between two reciprocally pinned runtime hosts.
pub(crate) mod allowances;
use crate::{
    Devices, Host,
    peer_box::{self, public_key},
    shares,
};
use anyhow::{Context, Result, bail, ensure};
#[cfg(test)]
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::Subcommand;
use libsodium_rs::crypto_box::{KeyPair, PublicKey};
use ruca_remote::{PeerEnvelope, RuntimeRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Command {
    /// Deliver a request, or repeat its exact fields and ID to read the decision.
    Introduce {
        #[arg(long)]
        environment: String,
        #[arg(long)]
        bot: Uuid,
        /// Existing chat on this sending host.
        #[arg(long)]
        root_session: Uuid,
        /// Caller-owned UUID. Keep it to retry delivery safely.
        #[arg(long)]
        request_id: Uuid,
        #[arg(long)]
        subject: String,
        #[arg(long, default_value = "")]
        body: String,
    },
    /// List local incoming requests, newest first. Use a row's cursor for older requests.
    List {
        #[arg(long)]
        bot: Option<Uuid>,
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        before: Option<i64>,
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u16).range(1..=200))]
        limit: u16,
    },
    /// Decide one request by its receiver-issued message ID.
    Decide {
        message_id: Uuid,
        #[arg(value_enum)]
        decision: Decision,
    },
    /// List the host keys currently allowed for a local bot.
    Allowances {
        #[arg(long)]
        bot: Uuid,
    },
    /// Preapprove future introductions from this saved host to this local bot.
    Allow {
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        environment: String,
    },
    /// Withdraw future approval for an exact local bot and server key.
    Disallow {
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        server_key: String,
    },
}

pub(crate) use ruca_remote::ServerAskDecision as Decision;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    pub request_id: Uuid,
    pub bot: Uuid,
    pub root_session: Uuid,
    pub subject: String,
    pub body: String,
}

impl Request {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.request_id.is_nil() && !self.bot.is_nil() && !self.root_session.is_nil(),
            "Expected nonzero IDs"
        );
        ensure!(
            !self.subject.trim().is_empty()
                && self.subject.len() <= 200
                && !self.subject.chars().any(char::is_control),
            "Expected a single-line subject of 1 to 200 bytes"
        );
        ensure!(
            self.body.len() <= 4096
                && !self
                    .body
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t'),
            "Expected a body of at most 4096 bytes without control codes"
        );
        Ok(())
    }
}

const DOMAIN: &[u8] = b"ruca/paired-server-introduction/v1\0";

fn seal(key: &KeyPair, recipient: &PublicKey, request: &Request) -> Result<RuntimeRequest> {
    request.validate()?;
    let PeerEnvelope {
        sender_key,
        nonce,
        ciphertext,
    } = peer_box::seal(key, recipient, DOMAIN, request)?;
    Ok(RuntimeRequest::ServerIntroduction {
        sender_key,
        nonce,
        ciphertext,
    })
}
fn open(key: &KeyPair, envelope: &PeerEnvelope) -> Result<Request> {
    let request: Request = peer_box::open(key, DOMAIN, envelope)?;
    request.validate()?;
    Ok(request)
}

pub(super) fn cards(
    host: &Host,
    method: &str,
    params: Value,
) -> std::result::Result<Value, shares::Fault> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Filter {
        bot_id: Option<Uuid>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Answer {
        message_id: Uuid,
        decision: Decision,
    }
    let write = method == "pairedServerAsks.decide";
    if host.decide_server_asks.is_empty() && (write || host.share_server_asks.is_empty()) {
        return Err(shares::DENIED);
    }
    let failure = (
        "server_ask_unavailable",
        "Could not read the selected local request",
    );
    let chats = ruca_sessions::Store::at(host.store.profile_dir())
        .and_then(|s| s.chats())
        .map_err(|_| failure)?;
    if write {
        let answer: Answer = serde_json::from_value(params).map_err(|_| shares::INVALID)?;
        let mut active = Vec::new();
        for &id in &host.decide_server_asks {
            if chats.bot(id).is_ok() {
                active.push(id);
            }
        }
        return host
            .devices
            .lock()
            .unwrap()
            .decide_scoped(answer.message_id, answer.decision, Some(&active))
            .map_err(|_| failure);
    }
    let filter: Filter = serde_json::from_value(params).map_err(|_| shares::INVALID)?;
    let mut names = std::collections::BTreeMap::new();
    for &id in host
        .share_server_asks
        .iter()
        .chain(&host.decide_server_asks)
    {
        if filter.bot_id.is_none_or(|b| b == id)
            && let Ok(bot) = chats.bot(id)
        {
            names.insert(id, bot.role.name);
        }
    }
    if filter.bot_id.is_some_and(|b| !names.contains_key(&b)) {
        return Err(shares::DENIED);
    }
    let environments = host.store.environments().map_err(|_| failure)?;
    host.devices
        .lock()
        .unwrap()
        .pending_cards(&names, &environments)
        .map_err(|_| failure)
}

const FAILED: shares::Fault = ("introduction_failed", "Could not record this introduction");
pub(super) fn receive(host: &Host, params: Value) -> std::result::Result<Value, shares::Fault> {
    let envelope: PeerEnvelope = serde_json::from_value(params).map_err(|_| shares::INVALID)?;
    let request = open(&host.key, &envelope).map_err(|_| shares::DENIED)?;
    let (name, _) = host
        .store
        .environments()
        .map_err(|_| FAILED)?
        .into_iter()
        .find(|(_, env)| env.host_key == envelope.sender_key)
        .ok_or(shares::DENIED)?;
    let chats = ruca_sessions::Store::at(host.store.profile_dir())
        .and_then(|store| store.chats())
        .map_err(|_| FAILED)?;
    chats.bot(request.bot).map_err(|_| shares::DENIED)?;
    host.devices.lock().unwrap().record_introduction(
        &envelope.sender_key,
        &name,
        &request,
        host.require_server_introductions.contains(&request.bot),
    )
}

pub(super) async fn run(action: Command, mut devices: Devices) -> Result<Value> {
    match action {
        Command::Introduce {
            environment,
            bot,
            root_session,
            request_id,
            subject,
            body,
        } => {
            ruca_sessions::Store::open_default()?
                .chats()?
                .info(root_session)
                .context("Unknown local root chat")?;
            let env = peer_box::environment(&environment)?;
            let request = Request {
                request_id,
                bot,
                root_session,
                subject,
                body,
            };
            let proof = seal(
                &devices.identity()?.1,
                &public_key(&env.host_key)?,
                &request,
            )?;
            let reply = peer_box::exchange(env, proof).await?;
            if reply["ok"] != true {
                let error = match reply["error"]["code"].as_str() {
                    Some("request_conflict") => "Request ID already belongs to different contents",
                    Some("inbox_full") => "The peer's pending inbox for this host is full",
                    Some("permission_denied") => "Peer did not authorize this sender or target",
                    Some("method_not_found") => "Peer does not support introductions",
                    _ => "Peer rejected the introduction",
                };
                bail!(error);
            }
            let receipt = &reply["result"];
            let id: Uuid = serde_json::from_value(receipt["messageId"].clone())
                .context("Invalid receipt message ID")?;
            let status = receipt["status"]
                .as_str()
                .filter(|s| matches!(*s, "pending" | "once" | "always" | "deny" | "allowed"))
                .context("Invalid receipt decision")?;
            ensure!(
                receipt["requestId"] == request_id.to_string(),
                "Mismatched introduction receipt"
            );
            Ok(serde_json::json!({"requestId":request_id,"messageId":id,"status":status}))
        }
        Command::List { bot, before, limit } => devices.introductions(bot, before, limit),
        Command::Decide {
            message_id,
            decision,
        } => devices.decide_introduction(message_id, decision),
        Command::Allowances { bot } => devices.allowances(bot),
        Command::Allow { bot, environment } => {
            ruca_sessions::Store::open_default()?
                .chats()?
                .bot(bot)
                .context("Unknown local bot")?;
            let env = peer_box::environment(&environment)?;
            let key = public_key(&env.host_key)?;
            ensure!(
                key != devices.identity()?.1.public_key,
                "Choose a different host"
            );
            devices.set_allowance(bot, &env.host_key, Some(&environment))
        }
        Command::Disallow { bot, server_key } => {
            public_key(&server_key)?;
            devices.set_allowance(bot, &server_key, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_authenticates_contents_sender_destination_and_direction() -> Result<()> {
        libsodium_rs::ensure_init()?;
        let alice = KeyPair::generate();
        let bob = KeyPair::generate();
        let other = KeyPair::generate();
        let request = Request {
            request_id: Uuid::new_v4(),
            bot: Uuid::new_v4(),
            root_session: Uuid::new_v4(),
            subject: "Review".into(),
            body: String::new(),
        };
        let RuntimeRequest::ServerIntroduction {
            sender_key,
            nonce,
            ciphertext,
        } = seal(&alice, &bob.public_key, &request)?
        else {
            unreachable!()
        };
        let mut envelope = PeerEnvelope {
            sender_key,
            nonce,
            ciphertext,
        };
        assert_eq!(open(&bob, &envelope)?.request_id, request.request_id);
        assert!(peer_box::open::<Request>(&bob, crate::peer_mail::DOMAIN, &envelope).is_err());
        assert!(open(&other, &envelope).is_err());
        envelope.sender_key = STANDARD.encode(other.public_key.as_bytes());
        assert!(open(&bob, &envelope).is_err());
        envelope.sender_key = STANDARD.encode(bob.public_key.as_bytes());
        assert!(open(&alice, &envelope).is_err());
        envelope.sender_key = STANDARD.encode(alice.public_key.as_bytes());
        let mut bytes = STANDARD.decode(&envelope.ciphertext)?;
        *bytes.last_mut().unwrap() ^= 1;
        envelope.ciphertext = STANDARD.encode(bytes);
        assert!(open(&bob, &envelope).is_err());
        Ok(())
    }
}
