//! Negotiate before sending bytes. Never retry a possibly successful create
//! through another method after a missing or ambiguous receipt.
use super::{UPLOAD_CHUNK_BYTES, UPLOAD_INLINE, UPLOAD_NEW, Value};
use ruca_transport::catalog::STAGED_UPLOAD;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Protocol {
    Other,
    Legacy,
    Inline,
    Staged,
    Verified,
}
impl Protocol {
    pub(super) fn select(status: &Value, capability: &str, size: u64) -> Option<Self> {
        let capabilities = status["capabilities"].as_array()?;
        let supports = |key: &str| capabilities.iter().any(|v| v == key);
        if capability != UPLOAD_NEW {
            return supports(capability).then_some(Self::Other);
        }
        if supports(STAGED_UPLOAD) {
            // The original staged protocol acknowledges writes with {ok:true}.
            // Ruca's upload.new capability additionally promises digest receipts.
            return Some(if supports(UPLOAD_NEW) {
                Self::Verified
            } else {
                Self::Staged
            });
        }
        if !supports(UPLOAD_NEW) {
            return None;
        }
        Some(
            if size <= UPLOAD_CHUNK_BYTES as u64 && supports(UPLOAD_INLINE) {
                Self::Inline
            } else {
                Self::Legacy
            },
        )
    }

    pub(super) fn staged(self) -> bool {
        matches!(self, Self::Staged | Self::Verified)
    }

    pub(super) fn chunk_ok(self, reply: &Value, offset: u64) -> bool {
        reply["ok"] == true
            && match reply.get("bytesReceived") {
                Some(received) => received.as_u64() == Some(offset),
                None => self == Self::Staged,
            }
    }

    pub(super) fn commit_ok(self, reply: &Value, size: u64, digest: &str) -> bool {
        if reply["ok"] != true {
            return false;
        }
        match (reply.get("bytesWritten"), reply.get("sha256")) {
            (Some(bytes), Some(hash)) => bytes.as_u64() == Some(size) && hash == digest,
            (None, None) => self == Self::Staged,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn staged_upload_negotiation_preserves_legacy_hosts_and_never_downgrades_edits() {
        let protocol = |caps: Value, bytes: u64| {
            Protocol::select(&json!({"capabilities":caps}), UPLOAD_NEW, bytes)
        };
        assert_eq!(protocol(json!([]), 0), None);
        assert_eq!(protocol(json!([UPLOAD_INLINE]), 1), None);
        assert_eq!(protocol(json!([UPLOAD_NEW]), 1), Some(Protocol::Legacy));
        assert_eq!(
            protocol(json!([UPLOAD_NEW, UPLOAD_INLINE]), 1),
            Some(Protocol::Inline)
        );
        assert_eq!(
            protocol(
                json!([UPLOAD_NEW, UPLOAD_INLINE]),
                UPLOAD_CHUNK_BYTES as u64 + 1
            ),
            Some(Protocol::Legacy)
        );
        assert_eq!(protocol(json!([STAGED_UPLOAD]), 1), Some(Protocol::Staged));
        assert_eq!(
            protocol(json!([STAGED_UPLOAD, UPLOAD_NEW, UPLOAD_INLINE]), 0),
            Some(Protocol::Verified)
        );
        let status = json!({"capabilities":[STAGED_UPLOAD,UPLOAD_NEW]});
        assert_eq!(
            Protocol::select(&status, ruca_transport::catalog::STAGED_TEXT, 1),
            None
        );
        assert_eq!(
            Protocol::select(&status, ruca_transport::catalog::CHAT_UPLOAD, 1),
            None
        );
    }

    #[test]
    fn verified_staged_receipts_must_include_matching_sizes_and_hashes() {
        let minimal = json!({"ok":true});
        assert!(Protocol::Staged.chunk_ok(&minimal, 5));
        assert!(Protocol::Staged.commit_ok(&minimal, 5, "digest"));
        assert!(!Protocol::Verified.chunk_ok(&minimal, 5));
        assert!(!Protocol::Verified.commit_ok(&minimal, 5, "digest"));
        for protocol in [Protocol::Staged, Protocol::Verified] {
            assert!(protocol.chunk_ok(&json!({"ok":true,"bytesReceived":5}), 5));
            assert!(!protocol.chunk_ok(&json!({"ok":true,"bytesReceived":6}), 5));
            assert!(protocol.commit_ok(
                &json!({"ok":true,"bytesWritten":5,"sha256":"digest"}),
                5,
                "digest"
            ));
            for bad in [
                json!({"ok":false,"bytesWritten":5,"sha256":"digest"}),
                json!({"ok":true,"bytesWritten":5,"sha256":"wrong"}),
                json!({"ok":true,"bytesWritten":7,"sha256":"digest"}),
                json!({"ok":true,"bytesWritten":5}),
            ] {
                assert!(!protocol.commit_ok(&bad, 5, "digest"));
            }
        }
    }
}
