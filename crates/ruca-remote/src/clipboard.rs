use super::{AsyncRead, AsyncWrite, Connection};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_transport::catalog::{CLIPBOARD_CHUNK, CLIPBOARD_MAX};
use serde_json::{Value, json};
use uuid::Uuid;

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    pub(super) async fn clipboard_image(&mut self, bytes: &[u8]) -> Result<Value> {
        ensure!(
            !bytes.is_empty() && bytes.len() <= CLIPBOARD_MAX / 4 * 3,
            "Choose an image up to 18 MiB"
        );
        let total = bytes.len().div_ceil(3) * 4;
        let first = self
            .call(
                "clipboard.startImageUpload",
                Some(json!({"expectedBase64Length":total})),
            )
            .await?;
        if first["ok"] != true {
            return Ok(first);
        }
        let id = first["result"]["uploadId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .context("Missing temporary image upload ID")?;
        let mut offset = 0;
        for chunk in bytes.chunks(CLIPBOARD_CHUNK / 4 * 3) {
            let encoded = STANDARD.encode(chunk);
            let params = json!({"uploadId":id,"offset":offset,"contentBase64":encoded});
            let ack = self
                .call("clipboard.appendImageUploadChunk", Some(params))
                .await?;
            offset += encoded.len();
            if ack["ok"] != true || ack["result"]["receivedBase64Length"] != offset {
                let _ = self
                    .call("clipboard.abortImageUpload", Some(json!({"uploadId":id})))
                    .await;
                ensure!(
                    ack["ok"] != true,
                    "The host acknowledged a different image length"
                );
                return Ok(ack);
            }
        }
        let hash = ring::digest::digest(&ring::digest::SHA256, bytes);
        let expected: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let result = self
            .call(
                "clipboard.commitImageUpload",
                Some(json!({"uploadId":id,"expectedSha256":expected})),
            )
            .await?;
        if result["ok"] == true {
            ensure!(
                result["result"]
                    .as_str()
                    .is_some_and(|p| !p.is_empty() && !p.chars().any(char::is_control)),
                "The host did not confirm an image path"
            )
        }
        Ok(result)
    }
}
