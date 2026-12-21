//! Attachment bodies use raw authenticated binary frames. This socket has
//! exactly one binary consumer. Every progress event follows a committed
//! SQLite append, and end only permits the separate verified commit.
#[cfg(test)]
mod tests;
use super::{DENIED, Fault, INVALID, IO, Pending, Session, fault, fields, id};
use crate::{Session as Channel, Socket, rpc_reply, send, terminal_stream::emit};
use anyhow::{Context as _, Result};
use ring::digest::{Context, SHA256};
use ruca_transport::catalog::CHAT_STREAM_BYTES;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::time::timeout;

const STALL: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(300);
const INVALID_FRAME: Fault = (
    "attachment_stream_frame",
    "Send the exact next attachment frame",
);
const ABORTED: Fault = (
    "attachment_stream_aborted",
    "The pending attachment was discarded",
);
const STALLED: Fault = (
    "attachment_stream_stalled",
    "The sender stopped transmitting this attachment",
);
pub(super) const STARTED: Fault = (
    "attachment_stream_started",
    "The upload already has a body transfer",
);
const _: () = assert!(
    CHAT_STREAM_BYTES > 0 && CHAT_STREAM_BYTES <= ruca_sessions::chat::attachments::WRITE_CHUNK
);

pub(super) enum Mode {
    Fresh,
    Chunks,
    Receiving {
        request: String,
        written: u64,
        digest: Box<Context>,
    },
    Ended(String),
}

fn hex(digest: Context) -> String {
    digest
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Pending {
    pub(super) fn stream_id(&self) -> Option<&str> {
        match &self.mode {
            Mode::Receiving { request, .. } => Some(request),
            _ => None,
        }
    }

    pub(super) fn commit_hash<'a>(
        &'a self,
        expected: Option<&'a str>,
    ) -> Result<Option<&'a str>, Fault> {
        match &self.mode {
            Mode::Receiving { .. } => Err((
                "attachment_stream_incomplete",
                "Wait for the stream end before committing",
            )),
            Mode::Ended(digest) => {
                if expected.is_some_and(|hash| hash != digest) {
                    return Err(INVALID);
                }
                Ok(Some(digest.as_str()))
            }
            Mode::Fresh | Mode::Chunks => Ok(expected),
        }
    }

    fn receive(&mut self, bytes: &[u8]) -> Result<(u64, bool), Fault> {
        let Mode::Receiving {
            written, digest, ..
        } = &mut self.mode
        else {
            return Err(DENIED);
        };
        if self.last_chunk.elapsed() >= STALL {
            return Err(STALLED);
        }
        let expected = self
            .size
            .saturating_sub(*written)
            .min(CHAT_STREAM_BYTES as u64);
        if bytes.is_empty() || bytes.len() as u64 != expected {
            return Err(INVALID_FRAME);
        }
        let stored = self
            .chats
            .attachment_append(self.chat, self.id, *written, bytes)
            .map_err(fault)?;
        if stored.size != self.size || stored.ready || stored.received != *written + expected {
            return Err(IO);
        }
        digest.update(bytes);
        *written = stored.received;
        self.last_chunk = Instant::now();
        let done = stored.received == self.size;
        if done {
            self.mode = Mode::Ended(hex((**digest).clone()));
        }
        Ok((stored.received, done))
    }

    fn expired(&self, now: Instant) -> bool {
        let idle = if self.stream_id().is_some() {
            STALL
        } else {
            IDLE
        };
        now.saturating_duration_since(self.last_chunk) >= idle
    }
}

async fn failure(
    ws: &mut Socket,
    channel: &mut Channel,
    runtime: &str,
    request: &str,
    error: Fault,
) -> Result<()> {
    timeout(
        Duration::from_secs(10),
        send(ws, channel, rpc_reply(runtime, request, Err(error))),
    )
    .await??;
    Ok(())
}

impl Session {
    pub(crate) fn streaming(&self) -> bool {
        self.pending.as_ref().and_then(Pending::stream_id).is_some()
    }

    pub(crate) fn deadline(&self) -> tokio::time::Instant {
        let at = self
            .pending
            .as_ref()
            .map_or_else(Instant::now, |upload| upload.last_chunk);
        (at + STALL).into()
    }

    fn take_expired(&mut self, now: Instant) -> Option<Pending> {
        if self.pending.as_ref()?.expired(now) {
            self.pending.take()
        } else {
            None
        }
    }

    fn begin_stream(&mut self, request: &str, params: &Value) -> Result<bool, Fault> {
        fields(params, &["uploadId"])?;
        let selected = id(&params["uploadId"])?;
        let pending = self
            .pending
            .as_mut()
            .filter(|p| p.id == selected)
            .ok_or(DENIED)?;
        if !matches!(pending.mode, Mode::Fresh) {
            return Err(STARTED);
        }
        let fresh = pending
            .chats
            .attachments(pending.chat)
            .map_err(fault)?
            .into_iter()
            .any(|item| {
                item.id == selected
                    && !item.ready
                    && item.received == 0
                    && item.size == pending.size
            });
        if !fresh {
            return Err(STARTED);
        }
        pending.last_chunk = Instant::now();
        let digest = Context::new(&SHA256);
        let empty = pending.size == 0;
        pending.mode = if empty {
            Mode::Ended(hex(digest))
        } else {
            Mode::Receiving {
                request: request.to_owned(),
                written: 0,
                digest: Box::new(digest),
            }
        };
        Ok(empty)
    }

    pub(crate) async fn start_stream(
        &mut self,
        ws: &mut Socket,
        channel: &mut Channel,
        runtime: &str,
        request: &str,
        params: &Value,
    ) -> Result<Option<Fault>> {
        let mut session = std::mem::take(self);
        let (stream, args) = (request.to_owned(), params.clone());
        let (session, admitted) = tokio::task::spawn_blocking(move || {
            let result = session.begin_stream(&stream, &args);
            (session, result)
        })
        .await?;
        *self = session;
        let empty = match admitted {
            Ok(empty) => empty,
            Err(error) => return Ok(Some(error)),
        };
        emit(ws, channel, runtime, request, json!({"type":"start"})).await?;
        if empty {
            emit(ws, channel, runtime, request, json!({"type":"end"})).await?;
        }
        Ok(None)
    }

    pub(crate) async fn poll(
        &mut self,
        ws: &mut Socket,
        channel: &mut Channel,
        runtime: &str,
    ) -> Result<()> {
        if let Some(request) = self.aborted.take() {
            failure(ws, channel, runtime, &request, ABORTED).await?;
        }
        if let Some(pending) = self.take_expired(Instant::now()) {
            let request = pending.stream_id().map(str::to_owned);
            tokio::task::spawn_blocking(move || drop(pending)).await?;
            if let Some(request) = request {
                failure(ws, channel, runtime, &request, STALLED).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn stream_bytes(
        &mut self,
        ws: &mut Socket,
        channel: &mut Channel,
        runtime: &str,
        bytes: Vec<u8>,
    ) -> Result<()> {
        let mut pending = self.pending.take().context("No active attachment")?;
        let request = pending
            .stream_id()
            .context("No active attachment stream")?
            .to_owned();
        // Dispatch one frame at a time. This bounds host-side memory even
        // when the peer has filled its eight-frame sending window.
        let stored = tokio::task::spawn_blocking(move || {
            let update = pending.receive(&bytes)?;
            Ok::<_, Fault>((pending, update))
        })
        .await?;
        let (pending, (written, done)) = match stored {
            Ok(receipt) => receipt,
            Err(error) => return failure(ws, channel, runtime, &request, error).await,
        };
        self.pending = Some(pending);
        emit(
            ws,
            channel,
            runtime,
            &request,
            json!({"type":"progress","written":written}),
        )
        .await?;
        if done {
            emit(ws, channel, runtime, &request, json!({"type":"end"})).await?;
        }
        Ok(())
    }
}
