//! Keep the home outbox and the attached worker's mailbox separate. All
//! receipts are checked after opening the selected peer's response envelope.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_sessions::chat::runs::peer::relay::{Address, Home, Page, Reply};
use std::io::Read;

pub(super) fn address(command: &Command) -> Option<Address> {
    match command {
        Command::Pull {
            dispatch,
            run,
            session,
            ..
        }
        | Command::Ack {
            dispatch,
            run,
            session,
            ..
        }
        | Command::Import {
            dispatch,
            run,
            session,
            ..
        } => Some(Address {
            dispatch: *dispatch,
            run: *run,
            session: *session,
        }),
        _ => None,
    }
}

pub(super) fn valid(command: &Command) -> bool {
    let Some(target) = address(command) else {
        return false;
    };
    if target.dispatch.is_nil() || target.run.is_nil() || target.session.is_nil() {
        return false;
    }
    let seq = 1..=i64::MAX as u64;
    match command {
        Command::Pull {
            after_sequence,
            replay_unacknowledged,
            limit,
            ..
        } => {
            (1..=16).contains(limit)
                && (!*replay_unacknowledged || after_sequence.is_none())
                && after_sequence.unwrap_or(0) <= i64::MAX as u64
        }
        Command::Ack {
            through_sequence,
            message_id,
            ..
        } => seq.contains(through_sequence) && message_id.is_some_and(|id| !id.is_nil()),
        Command::Import {
            question,
            request_id,
            sequence,
            payload,
            body,
            body_file,
            ..
        } => {
            !question.is_nil()
                && !request_id.is_nil()
                && question != request_id
                && seq.contains(sequence)
                && (1..=10924).contains(&payload.len())
                && body.is_none()
                && body_file.is_none()
        }
        _ => false,
    }
}

pub(super) fn receive(
    host: &Host,
    grant: &Grant,
    runs: &Runs<'_>,
    target: Address,
    command: Command,
) -> Result<Value, Fault> {
    if !grant.mail {
        return Err(DENIED);
    }
    match command {
        Command::Pull {
            after_sequence,
            replay_unacknowledged,
            limit,
            ..
        } => {
            let page = grant
                .worker
                .pull(
                    runs,
                    target,
                    after_sequence.unwrap_or(0),
                    replay_unacknowledged,
                    limit,
                )
                .map_err(failure)?;
            let mut value = serde_json::to_value(page).map_err(|_| UNAVAILABLE)?;
            value["runtimeEpoch"] = json!(host.id);
            Ok(value)
        }
        Command::Ack {
            through_sequence,
            message_id: Some(id),
            ..
        } => grant
            .worker
            .acknowledge(runs, target, through_sequence, id)
            .map_err(failure),
        Command::Import {
            question,
            request_id,
            sequence,
            payload,
            ..
        } => {
            if !grant.replies {
                return Err(DENIED);
            }
            let bytes = STANDARD.decode(payload).map_err(|_| INVALID)?;
            let reply = Reply {
                sequence,
                question,
                message_id: request_id,
                body: String::from_utf8(bytes).map_err(|_| INVALID)?,
            };
            match grant.worker.import_reply(runs, target, &reply) {
                // This explicit refusal is sealed, unlike a network error.
                // The home can safely retire this request without claiming
                // the sequence was imported or dropping a different reply.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(json!({
                    "dispatchId":target.dispatch,"runId":target.run,"sessionId":target.session,
                    "questionId":question,"messageId":request_id,"rejectedSequence":sequence,
                    "rejected":"answer_conflict"
                })),
                other => other.map_err(failure),
            }
        }
        _ => Err(INVALID),
    }
}

enum Expected {
    Page {
        after: u64,
        replay: bool,
        limit: u16,
    },
    Ack {
        through: u64,
        message: Uuid,
    },
    Reply(Reply),
}

pub(super) struct Delivery {
    home: Home,
    target: Address,
    expected: Expected,
}

pub(super) fn prepare(
    key: &ruca_transport::paired::KeyPair,
    peer: &str,
    command: &mut Command,
) -> Result<Delivery> {
    let target = address(command).context("Choose a peer worker")?;
    let home = Home::new(&STANDARD.encode(key.public_key.as_bytes()), peer, target)?;
    let expected = match command {
        Command::Pull {
            after_sequence,
            replay_unacknowledged,
            limit,
            ..
        } => Expected::Page {
            after: after_sequence.unwrap_or(0),
            replay: *replay_unacknowledged,
            limit: *limit,
        },
        Command::Ack {
            through_sequence,
            message_id,
            ..
        } => {
            let chats = ruca_sessions::Store::open_default()?.chats()?;
            let message = home.proof(&chats, *through_sequence)?;
            *message_id = Some(message);
            Expected::Ack {
                through: *through_sequence,
                message,
            }
        }
        Command::Import {
            question,
            request_id,
            body,
            body_file,
            sequence,
            payload,
            ..
        } => {
            let text = if let Some(path) = body_file.take() {
                ensure!(body.is_none(), "Choose one answer source");
                let mut value = String::new();
                std::fs::File::open(path)?
                    .take(8193)
                    .read_to_string(&mut value)?;
                Some(value)
            } else {
                body.take()
            };
            let chats = ruca_sessions::Store::open_default()?.chats()?;
            let reply = home.prepare(&chats, *question, *request_id, text.as_deref())?;
            *sequence = reply.sequence;
            // One 8192-byte answer fits the ordinary 16 KiB encrypted
            // request even if JSON would escape every character.
            *payload = STANDARD.encode(reply.body.as_bytes());
            Expected::Reply(reply)
        }
        _ => bail!("Choose a peer mailbox operation"),
    };
    Ok(Delivery {
        home,
        target,
        expected,
    })
}

impl Delivery {
    pub(super) fn finish(self, mut value: Value) -> Result<Value> {
        ensure!(
            value["dispatchId"] == json!(self.target.dispatch)
                && value["runId"] == json!(self.target.run)
                && value["sessionId"] == json!(self.target.session),
            "The receipt belongs to another worker"
        );
        match self.expected {
            Expected::Page {
                after,
                replay,
                limit,
            } => {
                let epoch = value
                    .as_object_mut()
                    .and_then(|o| o.remove("runtimeEpoch"))
                    .context("Missing worker runtime")?;
                ensure!(
                    epoch
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && s.len() <= 128),
                    "Invalid worker runtime"
                );
                let page: Page = serde_json::from_value(value)?;
                ensure!(
                    page.items.len() <= usize::from(limit)
                        && page.after_sequence
                            == if replay {
                                page.acknowledged_through
                            } else {
                                after
                            },
                    "Unexpected peer mail page"
                );
                let chats = ruca_sessions::Store::open_default()?.chats()?;
                let stored = self.home.ingest(&chats, &page)?;
                value = serde_json::to_value(page)?;
                value["runtimeEpoch"] = epoch;
                value["stored"] = json!(stored);
            }
            Expected::Ack { through, message } => {
                ensure!(
                    value["acknowledgedThrough"] == through && value["messageId"] == json!(message),
                    "Unexpected mail acknowledgment"
                );
            }
            Expected::Reply(reply) => {
                ensure!(
                    value["questionId"] == json!(reply.question)
                        && value["messageId"] == json!(reply.message_id),
                    "Unexpected reply receipt"
                );
                let chats = ruca_sessions::Store::open_default()?.chats()?;
                if value["rejected"] == "answer_conflict"
                    && value["rejectedSequence"] == reply.sequence
                {
                    self.home.reject(&chats, &reply)?;
                    bail!("The worker already has an answer or the answer ID is unavailable");
                }
                ensure!(
                    value["acknowledgedThrough"] == reply.sequence
                        && matches!(value["imported"].as_u64(), Some(0 | 1)),
                    "The peer did not confirm this answer"
                );
                self.home.confirm(&chats, &reply)?;
            }
        }
        Ok(value)
    }
}
