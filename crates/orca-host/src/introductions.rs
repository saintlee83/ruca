//! Owner-mediated introductions between two reciprocally pinned runtime hosts.
use crate::{Devices, Host, shares};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::{Subcommand, ValueEnum};
use libsodium_rs::crypto_box::{self, KeyPair, Nonce, PublicKey};
use orca_remote::{Offer, RuntimeRequest};
use orca_workspace::Store;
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

#[derive(Clone, Copy, ValueEnum)]
pub enum Decision {
    Once,
    Always,
    Deny,
}

impl Decision {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }
}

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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope {
    sender_key: String,
    nonce: String,
    ciphertext: String,
}

const DOMAIN: &[u8] = b"ruca/paired-server-introduction/v1\0";

fn public_key(encoded: &str) -> Result<PublicKey> {
    ensure!(encoded.len() == 44, "Invalid host key");
    Ok(PublicKey::from_bytes(&STANDARD.decode(encoded)?)?)
}

// crypto_box is symmetric for the pair. Bind both directions and the protocol inside the MAC.
fn header(sender: &PublicKey, receiver: &PublicKey) -> Vec<u8> {
    [DOMAIN, sender.as_bytes(), receiver.as_bytes()].concat()
}

fn seal(key: &KeyPair, recipient: &PublicKey, request: &Request) -> Result<RuntimeRequest> {
    request.validate()?;
    ensure!(&key.public_key != recipient, "Choose a different host");
    let mut message = header(&key.public_key, recipient);
    serde_json::to_writer(&mut message, request)?;
    let nonce = Nonce::generate();
    Ok(RuntimeRequest::ServerIntroduction {
        sender_key: STANDARD.encode(key.public_key.as_bytes()),
        nonce: STANDARD.encode(nonce.as_bytes()),
        ciphertext: STANDARD.encode(crypto_box::seal(
            &message,
            &nonce,
            recipient,
            &key.secret_key,
        )?),
    })
}

fn open(key: &KeyPair, envelope: &Envelope) -> Result<Request> {
    ensure!(
        envelope.nonce.len() == 32 && envelope.ciphertext.len() <= 16_384,
        "Invalid envelope"
    );
    let sender = public_key(&envelope.sender_key)?;
    ensure!(sender != key.public_key, "Invalid sender");
    let nonce = STANDARD
        .decode(&envelope.nonce)?
        .try_into()
        .ok()
        .context("Invalid nonce")?;
    let message = crypto_box::open(
        &STANDARD.decode(&envelope.ciphertext)?,
        &Nonce::from_bytes_exact(nonce),
        &sender,
        &key.secret_key,
    )?;
    let payload = message
        .strip_prefix(header(&sender, &key.public_key).as_slice())
        .context("Invalid context")?;
    let request: Request = serde_json::from_slice(payload)?;
    request.validate()?;
    Ok(request)
}

const FAILED: shares::Fault = ("introduction_failed", "Could not record this introduction");
pub(super) fn receive(host: &Host, params: Value) -> std::result::Result<Value, shares::Fault> {
    let envelope: Envelope = serde_json::from_value(params).map_err(|_| shares::INVALID)?;
    let request = open(&host.key, &envelope).map_err(|_| shares::DENIED)?;
    let (name, _) = host
        .store
        .environments()
        .map_err(|_| FAILED)?
        .into_iter()
        .find(|(_, env)| env.host_key == envelope.sender_key)
        .ok_or(shares::DENIED)?;
    let chats = orca_sessions::Store::at(host.store.profile_dir())
        .and_then(|store| store.chats())
        .map_err(|_| FAILED)?;
    chats.bot(request.bot).map_err(|_| shares::DENIED)?;
    host.devices
        .lock()
        .unwrap()
        .record_introduction(&envelope.sender_key, &name, &request)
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
            orca_sessions::Store::open_default()?
                .chats()?
                .info(root_session)
                .context("Unknown local root chat")?;
            let env = Store::open_default()?
                .environments()?
                .remove(&environment)
                .context("Unknown environment")?;
            let offer = Offer::read_environment(&env)?;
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
            let reply = match env.ssh {
                Some(alias) => orca_remote::ssh::inspect_via_ssh(&alias, offer, proof).await?,
                None => orca_remote::inspect(offer, proof).await?,
            };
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
            orca_sessions::Store::open_default()?
                .chats()?
                .bot(bot)
                .context("Unknown local bot")?;
            let env = Store::open_default()?
                .environments()?
                .remove(&environment)
                .context("Unknown environment")?;
            let key = public_key(&env.host_key)?;
            ensure!(
                key != devices.identity()?.1.public_key,
                "Choose a different host"
            );
            devices.set_allowance(bot, &env.host_key, true)
        }
        Command::Disallow { bot, server_key } => {
            public_key(&server_key)?;
            devices.set_allowance(bot, &server_key, false)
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
        let mut envelope = Envelope {
            sender_key,
            nonce,
            ciphertext,
        };
        assert_eq!(open(&bob, &envelope)?.request_id, request.request_id);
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
