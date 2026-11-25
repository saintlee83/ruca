//! Resolve the row against a local per-chat grant before writing its snapshot.
use crate::{
    Host,
    shares::{DENIED, Fault, INVALID},
};
use serde_json::Value;
use uuid::Uuid;
pub(super) fn query(host: &Host, method: &str, params: &Value) -> Result<Value, Fault> {
    let obj = params.as_object().ok_or(INVALID)?;
    let agent = params["agent"]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 64)
        .ok_or(INVALID)?;
    let path = params["filePath"]
        .as_str()
        .filter(|v| !v.is_empty() && v.encode_utf16().count() <= 4096)
        .ok_or(INVALID)?;
    let native = obj
        .get("sessionId")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 512)
                .ok_or(INVALID)
        })
        .transpose()?;
    let prompts = method == "aiVault.prepareSessionHandoffPrompt";
    if prompts {
        params["title"].as_str().ok_or(INVALID)?;
        obj.get("cwd")
            .filter(|s| s.is_null() || s.as_str().is_some_and(|s| s.encode_utf16().count() <= 4096))
            .ok_or(INVALID)?;
        if obj
            .get("lastUserPrompt")
            .is_some_and(|s| !s.is_string() && !s.is_null())
        {
            return Err(INVALID);
        }
        let preview = params["previewMessages"]
            .as_array()
            .filter(|rows| rows.len() <= 200)
            .ok_or(INVALID)?;
        if preview.iter().any(|v| {
            !matches!(
                v["role"].as_str(),
                Some("user" | "assistant" | "system" | "tool" | "unknown")
            ) || !v["text"].is_string()
        }) {
            return Err(INVALID);
        }
    }
    let chat = path
        .strip_prefix("ruca-session://chat/")
        .and_then(|s| Uuid::parse_str(s).ok().filter(|id| id.to_string() == s))
        .filter(|id| host.prepare_session_handoff.contains(id))
        .ok_or(DENIED)?;
    let unavailable = (
        "session_unavailable",
        "Could not prepare the stored conversation for handoff",
    );
    let chats = ruca_sessions::Store::at(host.store.profile_dir())
        .and_then(|s| s.chats())
        .map_err(|_| unavailable)?;
    chats
        .history_handoff(chat, Some(agent), native, prompts)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => DENIED,
            std::io::ErrorKind::WouldBlock => {
                ("session_handoff_busy", "Another handoff is being prepared")
            }
            _ => unavailable,
        })
}
