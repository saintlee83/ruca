//! A paired connection can add attachments only to a chat named by the host owner.
mod stream;
use crate::{
    Host,
    shares::{DENIED, Fault, INVALID},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_sessions::{
    Store,
    chat::{Chats, attachments},
};
use serde_json::{Value, json};
use stream::Mode;
use tokio::sync::OwnedSemaphorePermit;
use uuid::Uuid;

const _: () = assert!(
    attachments::WRITE_CHUNK == ruca_transport::catalog::CHAT_UPLOAD_CHUNK
        && attachments::MAX_BYTES == ruca_transport::catalog::CHAT_UPLOAD_MAX
);

const IO: Fault = (
    "attachment_unavailable",
    "Could not access the selected chat attachment",
);

struct Pending {
    chats: Chats,
    chat: Uuid,
    id: Uuid,
    size: u64,
    mode: Mode,
    _slot: OwnedSemaphorePermit,
    finished: bool,
    last_chunk: std::time::Instant,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.chats.abort_attachment(self.chat, self.id);
        }
    }
}

#[derive(Default)]
pub(super) struct Session {
    pending: Option<Pending>,
    aborted: Option<String>,
}

fn fields(p: &Value, allowed: &[&str]) -> Result<(), Fault> {
    if p.as_object()
        .is_none_or(|o| o.keys().any(|k| !allowed.contains(&k.as_str())))
    {
        return Err(INVALID);
    }
    Ok(())
}
fn id(v: &Value) -> Result<Uuid, Fault> {
    v.as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(INVALID)
}
fn fault(e: std::io::Error) -> Fault {
    if e.kind() == std::io::ErrorKind::InvalidInput {
        INVALID
    } else {
        IO
    }
}
impl Session {
    pub(super) fn request(&mut self, host: &Host, method: &str, p: &Value) -> Result<Value, Fault> {
        if method == "agentSessionAttachment.uploadStart" {
            fields(p, &["sessionId", "name", "byteLength"])?;
            let chat = id(&p["sessionId"])?;
            if !host.receive_chat_attachments.contains(&chat) {
                return Err(DENIED);
            }
            if self.pending.is_some() {
                return Err((
                    "upload_in_progress",
                    "An attachment upload is already active on this connection",
                ));
            }
            let name = p["name"].as_str().ok_or(INVALID)?;
            let length = p["byteLength"].as_u64().ok_or(INVALID)?;
            let slot = host
                .upload_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| ("upload_limit", "Too many active uploads"))?;
            let chats = Store::at(host.store.profile_dir())
                .and_then(|s| s.chats())
                .map_err(|_| IO)?;
            let attachment = chats
                .attachment_start(chat, name, length, None)
                .map_err(fault)?;
            self.pending = Some(Pending {
                chats,
                chat,
                id: attachment.id,
                size: attachment.size,
                mode: Mode::Fresh,
                _slot: slot,
                finished: false,
                last_chunk: std::time::Instant::now(),
            });
            return Ok(json!({"uploadId":attachment.id}));
        }
        let id = id(&p["uploadId"])?;
        let pending = self
            .pending
            .as_mut()
            .filter(|upload| upload.id == id)
            .ok_or(DENIED)?;
        match method {
            "agentSessionAttachment.uploadAppend" => {
                fields(p, &["uploadId", "offset", "contentBase64"])?;
                if !matches!(pending.mode, Mode::Fresh | Mode::Chunks) {
                    return Err(stream::STARTED);
                }
                let offset = p["offset"].as_u64().ok_or(INVALID)?;
                let content = p["contentBase64"]
                    .as_str()
                    .filter(|s| s.len() <= attachments::WRITE_CHUNK.div_ceil(3) * 4)
                    .ok_or(INVALID)?;
                let data = STANDARD.decode(content).map_err(|_| INVALID)?;
                let item = pending
                    .chats
                    .attachment_append(pending.chat, id, offset, &data)
                    .map_err(fault)?;
                pending.mode = Mode::Chunks;
                pending.last_chunk = std::time::Instant::now();
                Ok(json!({"receivedBytes":item.received}))
            }
            "agentSessionAttachment.uploadCommit" => {
                fields(p, &["uploadId", "expectedSha256"])?;
                let requested = p
                    .get("expectedSha256")
                    .map(|v| v.as_str().ok_or(INVALID))
                    .transpose()?;
                let hash = pending.commit_hash(requested)?;
                let item = pending
                    .chats
                    .attachment_commit_from_peer(pending.chat, id, hash)
                    .map_err(fault)?;
                pending.finished = true;
                let path = format!(
                    "ruca-attachment:/agent-session-attachments/{}/{}/{}",
                    pending.chat, id, item.name
                );
                self.pending = None;
                Ok(
                    json!({"path":path,"name":item.name,"byteLength":item.size,"attachmentId":id,"sha256":item.sha256}),
                )
            }
            "agentSessionAttachment.uploadAbort" => {
                fields(p, &["uploadId"])?;
                pending
                    .chats
                    .abort_attachment(pending.chat, id)
                    .map_err(fault)?;
                self.aborted = pending.stream_id().map(str::to_owned);
                pending.finished = true;
                self.pending = None;
                Ok(json!({"aborted":true}))
            }
            _ => Err(INVALID),
        }
    }
}

pub(super) fn read(host: &Host, method: &str, p: &Value) -> Result<Value, Fault> {
    let range = method == "agentSessionAttachment.readTextChunk";
    if range {
        fields(p, &["path", "offset", "length", "expectedSnapshot"])?;
    } else {
        fields(p, &["path"])?;
    }
    let path = p["path"].as_str().ok_or(INVALID)?;
    let (key, name) =
        if let Some(v) = path.strip_prefix("ruca-attachment:/agent-session-attachments/") {
            let (key, name) = v.rsplit_once('/').ok_or(DENIED)?;
            (key, Some(name))
        } else {
            (path.strip_prefix("ruca-attachment:").ok_or(DENIED)?, None)
        };
    let (chat, attachment) = key
        .split_once('/')
        .and_then(|(a, b)| Some((Uuid::parse_str(a).ok()?, Uuid::parse_str(b).ok()?)))
        .ok_or(DENIED)?;
    if !host.share_chat_attachments.contains(&chat) {
        return Err(DENIED);
    }
    let chats = Store::at(host.store.profile_dir())
        .and_then(|s| s.chats())
        .map_err(|_| IO)?;
    if range {
        let offset = p["offset"].as_u64().ok_or(INVALID)?;
        let length = p["length"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|v| (1..=attachments::READ_CHUNK).contains(v))
            .ok_or(INVALID)?;
        let expected = p
            .get("expectedSnapshot")
            .map(|v| {
                v.as_str()
                    .filter(|s| {
                        s.len() == 64
                            && s.bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    })
                    .ok_or(INVALID)
            })
            .transpose()?;
        let (item, data) = chats
            .read_attachment(chat, attachment, offset, length)
            .map_err(fault)?;
        if name.is_some_and(|v| v != item.name) {
            return Err(DENIED);
        }
        let sha = item.sha256.ok_or(IO)?;
        if expected.is_some_and(|v| v != sha) {
            return Err((
                "attachment_changed",
                "The attachment snapshot does not match",
            ));
        }
        return Ok(
            json!({"snapshot":sha,"size":item.size,"contentBase64":STANDARD.encode(&data),"bytesRead":data.len(),"eof":offset+data.len() as u64==item.size}),
        );
    }
    let (saved_name, mime, bytes) = chats
        .attachment_preview(chat, attachment, 256 * 1024)
        .map_err(|_| {
            (
                "attachment_preview_unavailable",
                "Choose a committed PNG or JPEG attachment up to 256 KiB",
            )
        })?;
    if name.is_some_and(|v| v != saved_name) {
        return Err(DENIED);
    }
    Ok(json!({"content":STANDARD.encode(bytes),"isBinary":true,"isImage":true,"mimeType":mime}))
}
