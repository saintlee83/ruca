//! Flow-controlled native chat attachments. An upload still needs its own
//! uploadStart and verified uploadCommit on the authenticated connection.
use super::{Connection, Context, File, Read, SHA256, Value, accepted, json};
use anyhow::{Context as _, Result, ensure};
use futures_util::SinkExt;
use ruca_transport::catalog::{
    CHAT_STREAM_BYTES, CHAT_STREAM_FRAMES, CHAT_UPLOAD_STREAM, check_reply,
};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, timeout_at},
};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const STALL: Duration = Duration::from_secs(60);
const WINDOW: u64 = (CHAT_STREAM_BYTES * CHAT_STREAM_FRAMES) as u64;
const UNEXPECTED: &str = "Unexpected attachment stream event";

pub(super) fn supported(status: &Value) -> bool {
    status["capabilities"]
        .as_array()
        .is_some_and(|caps| caps.iter().any(|v| v == CHAT_UPLOAD_STREAM))
}

#[derive(Default)]
struct Progress {
    size: u64,
    started: bool,
    sent: u64,
    written: u64,
    ended: bool,
}

impl Progress {
    fn accept(&mut self, event: &Value) -> Result<()> {
        ensure!(!self.ended, "{UNEXPECTED}");
        match event["type"].as_str() {
            Some("start") if !self.started => self.started = true,
            Some("progress") if self.started => {
                let next = self.size.min(self.written + CHAT_STREAM_BYTES as u64);
                ensure!(
                    event["written"].as_u64() == Some(next)
                        && next > self.written
                        && next <= self.sent,
                    "{UNEXPECTED}"
                );
                self.written = next;
            }
            Some("end") if self.started && self.written == self.size => self.ended = true,
            _ => anyhow::bail!("{UNEXPECTED}"),
        }
        Ok(())
    }
    fn next_frame(&self) -> Option<usize> {
        let count = (self.size - self.sent).min(CHAT_STREAM_BYTES as u64);
        (self.started && !self.ended && count > 0 && self.sent + count - self.written <= WINDOW)
            .then_some(count as usize)
    }
}

fn event(reply: Value, id: &str, runtime: &str) -> Result<Value> {
    check_reply(&reply, id).map_err(anyhow::Error::msg)?;
    ensure!(
        reply["_meta"]["runtimeId"] == runtime,
        "Attachment runtime changed during transfer"
    );
    let streaming = reply["streaming"] == true;
    let message = accepted(reply)?;
    ensure!(streaming, "{UNEXPECTED}");
    Ok(message)
}

pub(super) async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    connection: &mut Connection<S>,
    upload: Uuid,
    file: &mut File,
    before: &std::fs::Metadata,
    expected: Option<&str>,
    runtime: &str,
) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    crate::send_rpc(
        connection,
        &id,
        "agentSessionAttachment.uploadStream",
        json!({"uploadId":upload}),
    )
    .await?;
    let mut hash = Context::new(&SHA256);
    let mut progress = Progress {
        size: before.len(),
        ..Default::default()
    };
    let mut bytes = vec![0; CHAT_STREAM_BYTES];
    let mut deadline = Instant::now() + STALL;
    while !progress.ended {
        while let Some(count) = progress.next_frame() {
            let chunk = &mut bytes[..count];
            file.read_exact(chunk)?;
            let frame = connection.channel.seal_binary(chunk)?;
            timeout_at(
                deadline,
                connection.socket.send(Message::Binary(frame.into())),
            )
            .await
            .context("Attachment sender stalled")??;
            hash.update(chunk);
            progress.sent += count as u64;
        }
        let next = timeout_at(deadline, crate::text(&mut connection.socket))
            .await
            .context("Host stopped receiving the attachment")??;
        let reply: Value = serde_json::from_str(&connection.channel.open_text(&next)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        progress.accept(&event(reply, &id, runtime)?)?;
        deadline = Instant::now() + STALL;
    }
    ensure!(
        file.read(&mut bytes[..1])? == 0 && file.metadata()?.modified()? == before.modified()?,
        "Input changed during attachment upload"
    );
    let digest: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        expected.is_none_or(|value| value == digest),
        "Input did not match the requested SHA-256"
    );
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_only_advances_with_exact_progress_and_a_final_end() -> Result<()> {
        let frame = CHAT_STREAM_BYTES as u64;
        let mut progress = Progress {
            size: WINDOW + frame + 9,
            ..Default::default()
        };
        assert!(progress.next_frame().is_none());
        assert!(progress.accept(&json!({"type":"end"})).is_err());
        progress.accept(&json!({"type":"start"}))?;
        assert!(progress.accept(&json!({"type":"start"})).is_err());
        assert!(
            progress
                .accept(&json!({"type":"progress","written":frame}))
                .is_err()
        );
        for _ in 0..CHAT_STREAM_FRAMES {
            assert_eq!(progress.next_frame(), Some(CHAT_STREAM_BYTES));
            progress.sent += frame;
        }
        assert!(progress.next_frame().is_none());
        assert!(
            progress
                .accept(&json!({"type":"progress","written":frame*2}))
                .is_err()
        );
        assert!(progress.accept(&json!({"type":"end"})).is_err());
        progress.accept(&json!({"type":"progress","written":frame}))?;
        assert!(
            progress
                .accept(&json!({"type":"progress","written":frame}))
                .is_err()
        );
        assert_eq!(progress.next_frame(), Some(CHAT_STREAM_BYTES));
        progress.sent += frame;
        progress.accept(&json!({"type":"progress","written":frame*2}))?;
        assert_eq!(progress.next_frame(), Some(9));
        progress.sent += 9;
        while progress.written < progress.size {
            let next = (progress.written + frame).min(progress.size);
            progress.accept(&json!({"type":"progress","written":next}))?;
        }
        assert!(!progress.ended);
        progress.accept(&json!({"type":"end"}))?;
        assert!(progress.ended);
        assert!(progress.accept(&json!({"type":"end"})).is_err());
        Ok(())
    }

    #[test]
    fn wrong_runtime_request_or_non_streaming_reply_cannot_advance_the_body() -> Result<()> {
        assert!(!supported(
            &json!({"capabilities":[ruca_transport::catalog::CHAT_UPLOAD]})
        ));
        assert!(supported(&json!({"capabilities":[CHAT_UPLOAD_STREAM]})));
        let mut response = json!({"ok":true,"id":"request","_meta":{"runtimeId":"current"},
            "streaming":true,"result":{"type":"start"}});
        assert_eq!(
            event(response.clone(), "request", "current")?,
            json!({"type":"start"})
        );
        assert!(event(response.clone(), "request", "previous").is_err());
        assert!(event(response.clone(), "old", "current").is_err());
        response["streaming"] = false.into();
        assert!(event(response, "request", "current").is_err());
        Ok(())
    }
}
