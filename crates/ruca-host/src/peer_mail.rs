//! Local operator mail between reciprocally pinned hosts.
pub(super) mod dialog;
use crate::{Devices, Host, peer_box, shares};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use ruca_remote::{PeerEnvelope, RuntimeRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf};
use uuid::Uuid;

pub(super) const DOMAIN: &[u8] = b"ruca/paired-host-mail/v1\0";

#[derive(Args, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Address {
    /// Registered bot on the receiving host.
    #[arg(long)]
    pub bot: Uuid,
    /// Existing chat on the sending host, used as the conversation ID.
    #[arg(long)]
    pub conversation: Uuid,
    /// Sender-chosen ID. Keep it to retry the exact message.
    #[arg(long)]
    pub message_id: Uuid,
}
#[derive(Args)]
pub struct Remote {
    #[arg(long)]
    environment: String,
    #[command(flatten)]
    address: Address,
}
#[derive(Subcommand)]
pub enum Command {
    /// Deliver a question and authorize one answer from this bot and peer.
    Ask {
        #[command(flatten)]
        remote: Remote,
        #[arg(long)]
        subject: String,
        #[command(flatten)]
        message: dialog::Text,
    },
    /// Record one answer on the receiving host. Retry with the same reply ID.
    Answer {
        #[command(flatten)]
        remote: Remote,
        #[arg(long)]
        reply_id: Uuid,
        #[command(flatten)]
        message: dialog::Text,
    },
    /// Fetch a reply, save it locally and acknowledge it to the answering host.
    Pull {
        #[command(flatten)]
        remote: Remote,
    },
    /// Send the recorded answer to the original asking host.
    Return {
        #[command(flatten)]
        remote: Remote,
    },
    /// Read a saved answer locally, without contacting the peer.
    Response {
        #[command(flatten)]
        remote: Remote,
    },
    /// Deliver text to the peer's local inbox.
    Send {
        #[command(flatten)]
        remote: Remote,
        #[arg(long)]
        subject: String,
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// Read up to 4096 bytes of UTF-8 text from this local file.
        #[arg(long)]
        body_file: Option<PathBuf>,
    },
    /// Read the remote acknowledgment for a message this host sent.
    Status {
        #[command(flatten)]
        remote: Remote,
    },
    /// Opt a previously approved peer into receiving mail at this local bot.
    Allow {
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        environment: String,
    },
    /// Remove mailbox access for this peer and local bot.
    Revoke {
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        server_key: String,
    },
    /// List this local bot's mailbox grants.
    Grants {
        #[arg(long)]
        bot: Uuid,
    },
    /// Read mail locally, newest first. Use the last cursor to page backward.
    Inbox {
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        environment: Option<String>,
        #[arg(long)]
        conversation: Option<Uuid>,
        #[arg(long)]
        unacknowledged: bool,
        #[arg(long,value_parser=clap::value_parser!(i64).range(1..))]
        before: Option<i64>,
        #[arg(long,default_value_t=50,value_parser=clap::value_parser!(u16).range(1..=200))]
        limit: u16,
    },
    /// Acknowledge consecutive messages in one local bot's conversation with one peer.
    Ack {
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        environment: String,
        #[arg(long)]
        conversation: Uuid,
        #[arg(long,value_parser=clap::value_parser!(i64).range(0..))]
        through_sequence: i64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Request {
    Send {
        address: Address,
        subject: String,
        body: String,
    },
    Status {
        address: Address,
    },
}
impl Request {
    pub(super) fn address(&self) -> &Address {
        match self {
            Self::Send { address, .. } | Self::Status { address } => address,
        }
    }
    fn validate(&self) -> Result<()> {
        let target = self.address();
        ensure!(
            !target.bot.is_nil() && !target.conversation.is_nil() && !target.message_id.is_nil(),
            "Expected nonzero mail IDs"
        );
        if let Self::Send { subject, body, .. } = self {
            ensure!(
                !subject.trim().is_empty()
                    && subject.len() <= 200
                    && !subject.chars().any(char::is_control),
                "Expected a single-line subject of 1 to 200 bytes"
            );
            ensure!(
                body.len() <= 4096
                    && !body
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\n' | '\t')),
                "Expected at most 4096 bytes of text without control codes"
            );
        }
        Ok(())
    }
}

pub(super) fn receive(host: &Host, params: Value) -> std::result::Result<Value, shares::Fault> {
    let envelope: PeerEnvelope = serde_json::from_value(params).map_err(|_| shares::INVALID)?;
    let request: Request =
        peer_box::open(&host.key, DOMAIN, &envelope).map_err(|_| shares::DENIED)?;
    request.validate().map_err(|_| shares::INVALID)?;
    let (name, _) = host
        .store
        .environments()
        .map_err(|_| FAILED)?
        .into_iter()
        .find(|(_, env)| env.host_key == envelope.sender_key)
        .ok_or(shares::DENIED)?;
    ruca_sessions::Store::at(host.store.profile_dir())
        .and_then(|s| s.chats())
        .map_err(|_| FAILED)?
        .bot(request.address().bot)
        .map_err(|_| shares::DENIED)?;
    host.devices
        .lock()
        .unwrap()
        .mail_request(&envelope.sender_key, &name, &request)
}
pub(super) const FAILED: shares::Fault = ("mail_failed", "Mailbox unavailable");

async fn exchange(devices: &Devices, name: String, request: Request) -> Result<Value> {
    request.validate()?;
    let address = request.address();
    ruca_sessions::Store::open_default()?
        .chats()?
        .info(address.conversation)
        .context("Unknown local conversation")?;
    let env = peer_box::environment(&name)?;
    let proof = peer_box::seal(
        &devices.identity()?.1,
        &peer_box::public_key(&env.host_key)?,
        DOMAIN,
        &request,
    )?;
    let reply = peer_box::exchange(env, RuntimeRequest::PeerMail(proof)).await?;
    if reply["ok"] != true {
        bail!(match reply["error"]["code"].as_str() {
            Some("permission_denied") => "Peer did not authorize this mailbox or message",
            Some("request_conflict") => "Message ID already belongs to different contents",
            Some("inbox_full") => "Peer's unacknowledged mailbox for this sender and bot is full",
            Some("method_not_found") => "Peer does not support host mail",
            _ => "Peer rejected mail request",
        })
    }
    let receipt = &reply["result"];
    let sequence = receipt["sequence"]
        .as_i64()
        .filter(|n| *n > 0)
        .context("Invalid mail sequence")?;
    let through = receipt["acknowledgedThrough"]
        .as_i64()
        .filter(|n| *n >= 0)
        .context("Invalid mail acknowledgment")?;
    let expected = receipt_value(address, sequence, through);
    ensure!(expected == *receipt, "Mismatched mail receipt");
    Ok(expected)
}

pub(super) fn receipt_value(address: &Address, sequence: i64, through: i64) -> Value {
    json!({
        "bot":address.bot,
        "conversationId":address.conversation,
        "messageId":address.message_id,
        "sequence":sequence,
        "acknowledgedThrough":through,
        "status":if sequence<=through {"acknowledged"} else {"delivered"}
    })
}

pub(super) async fn run(command: Command, mut devices: Devices) -> Result<Value> {
    match command {
        Command::Ask {
            remote,
            subject,
            message,
        } => dialog::ask(&mut devices, remote, subject, message.read()?).await,
        Command::Answer {
            remote,
            reply_id,
            message,
        } => dialog::answer(&mut devices, remote, reply_id, message.read()?),
        Command::Pull { remote } => dialog::pull(&mut devices, remote).await,
        Command::Return { remote } => dialog::send_back(&mut devices, remote).await,
        Command::Response { remote } => dialog::response(&devices, remote),
        Command::Send {
            remote,
            subject,
            body,
            body_file,
        } => {
            let body = if let Some(file) = body_file {
                let mut text = String::new();
                std::fs::File::open(file)?
                    .take(4097)
                    .read_to_string(&mut text)?;
                text
            } else {
                body.unwrap_or_default()
            };
            exchange(
                &devices,
                remote.environment,
                Request::Send {
                    address: remote.address,
                    subject,
                    body,
                },
            )
            .await
        }
        Command::Status { remote } => {
            exchange(
                &devices,
                remote.environment,
                Request::Status {
                    address: remote.address,
                },
            )
            .await
        }
        Command::Allow { bot, environment } => {
            ruca_sessions::Store::open_default()?
                .chats()?
                .bot(bot)
                .context("Unknown local bot")?;
            devices.set_mail_grant(bot, &peer_box::environment(&environment)?.host_key, true)
        }
        Command::Revoke { bot, server_key } => {
            peer_box::public_key(&server_key)?;
            devices.set_mail_grant(bot, &server_key, false)
        }
        Command::Grants { bot } => devices.mail_grants(bot),
        Command::Inbox {
            bot,
            environment,
            conversation,
            unacknowledged,
            before,
            limit,
        } => {
            let key = environment
                .map(|name| peer_box::environment(&name).map(|env| env.host_key))
                .transpose()?;
            devices.mail_inbox(
                bot,
                key.as_deref(),
                conversation,
                unacknowledged,
                before,
                limit,
            )
        }
        Command::Ack {
            bot,
            environment,
            conversation,
            through_sequence,
        } => devices.mail_ack(
            bot,
            &peer_box::environment(&environment)?.host_key,
            conversation,
            through_sequence,
        ),
    }
}
