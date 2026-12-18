//! Images use an exact issue and attachment ID. Ignore all URLs in Jira
//! responses, and never send a remote filename to the client for storage.
use super::{
    BUSY, DENIED, Fault, Grant, INVALID, STANDARD, UNAVAILABLE, Value, get, json, numeric_id,
};
use base64::Engine as _;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use ring::digest::{SHA256, digest};
use ruca_workspace::file_metadata::inline_image_mime;
use serde::Deserialize;
const MAX: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Input {
    key: String,
    site_id: String,
    attachment_id: String,
}
impl Grant {
    pub(crate) fn has_images(&self) -> bool {
        !self.reads.share_jira_image.is_empty()
    }
    pub(crate) async fn image(&self, params: Value) -> Result<Value, Fault> {
        let p: Input = serde_json::from_value(params).map_err(|_| INVALID)?;
        let (key, template) = self.issue(&p.key, Some(&p.site_id))?;
        let id = p.attachment_id;
        if !numeric_id(&id)
            || !self
                .reads
                .share_jira_image
                .chunks_exact(2)
                .any(|pair| pair[0].eq_ignore_ascii_case(&key) && pair[1] == id)
        {
            return Err(DENIED);
        }
        let _permit = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let mut lookup = template.try_clone().ok_or(UNAVAILABLE)?;
        lookup
            .url_mut()
            .query_pairs_mut()
            .append_pair("fields", "attachment");
        let issue = get(&self.client, lookup).await?;
        if issue["key"] != key {
            return Err(DENIED);
        }
        let mut matches = issue["fields"]["attachment"]
            .as_array()
            .ok_or(UNAVAILABLE)?
            .iter()
            .filter(|a| a["id"] == id);
        let item = matches.next().ok_or(DENIED)?;
        if matches.next().is_some() {
            return Err(DENIED);
        }
        let size = item["size"]
            .as_u64()
            .filter(|n| (1..=MAX as u64).contains(n))
            .ok_or(UNAVAILABLE)? as usize;
        let mime = match item["mimeType"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "image/png" | "image/apng" => "image/png",
            "image/jpeg" | "image/jpg" => "image/jpeg",
            "image/gif" => "image/gif",
            "image/webp" => "image/webp",
            _ => return Err(DENIED),
        };
        let mut request = self.site_request.try_clone().ok_or(UNAVAILABLE)?;
        if self.is_server() {
            let file = item["filename"]
                .as_str()
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 1024
                        && !matches!(*name, "." | "..")
                        && !name.contains(['/', '\\', '%'])
                        && !name.chars().any(char::is_control)
                })
                .ok_or(DENIED)?;
            let mut url = reqwest::Url::parse(&self.site).map_err(|_| DENIED)?;
            if url.origin() != request.url().origin() {
                return Err(DENIED);
            }
            url.path_segments_mut()
                .map_err(|_| DENIED)?
                .pop_if_empty()
                .extend(["secure", "attachment", &id, file]);
            *request.url_mut() = url;
        } else {
            request
                .url_mut()
                .path_segments_mut()
                .map_err(|_| DENIED)?
                .pop_if_empty()
                .extend(["attachment", "content", &id]);
            request
                .url_mut()
                .query_pairs_mut()
                .append_pair("redirect", "false");
        }
        request.headers_mut().insert(
            ACCEPT,
            "image/*, application/octet-stream"
                .parse()
                .map_err(|_| UNAVAILABLE)?,
        );
        let (token, encoded) = super::credential_parts(&request)?;
        let mut response = self
            .client
            .execute(request)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if response.status().as_u16() != 200
            || response.content_length().is_some_and(|n| n != size as u64)
        {
            return Err(UNAVAILABLE);
        }
        if let Some(header) = response.headers().get(CONTENT_TYPE) {
            let value = header
                .to_str()
                .map_err(|_| UNAVAILABLE)?
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if value != "application/octet-stream"
                && value != mime
                && !(value == "image/jpg" && mime == "image/jpeg")
                && !(value == "image/apng" && mime == "image/png")
            {
                return Err(DENIED);
            }
        }
        let mut bytes = Vec::with_capacity(size);
        while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
            if chunk.len() > size - bytes.len() {
                return Err(UNAVAILABLE);
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() != size
            || inline_image_mime(&bytes) != Some(mime)
            || [&token, &encoded]
                .iter()
                .any(|s| bytes.windows(s.len()).any(|window| window == s.as_bytes()))
        {
            return Err(UNAVAILABLE);
        }
        let sha: String = digest(&SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(
            json!({"key":key,"attachmentId":id,"mimeType":mime,"bytes":size,"sha256":sha,"contentBase64":STANDARD.encode(bytes)}),
        )
    }
}
