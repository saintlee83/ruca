//! Mobile-only artifact reads. Each view starts from the protected host
//! profile. Neither link credentials nor public URLs enter the UI model.
use super::{MobileProfile, Offer, mobile_status};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

pub const MOBILE_ARTIFACTS: &str = "ruca.mobile-artifacts.v1";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MobileEdition {
    pub slug: Uuid,
    pub revision: u64,
    pub share_id: String,
}
impl MobileEdition {
    fn valid(&self) -> bool {
        self.revision > 0
            && self.share_id.len() == 64
            && self.share_id.bytes().all(|v| v.is_ascii_hexdigit())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileArtifact {
    #[serde(flatten)]
    pub edition: MobileEdition,
    pub title: Option<String>,
    pub original_file_name: String,
    pub source_content_type: String,
    pub updated_at: String,
    pub expires_at: String,
}
impl MobileArtifact {
    fn valid(&self) -> bool {
        let short = |s: &str| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control);
        self.edition.valid()
            && short(&self.original_file_name)
            && self
                .title
                .as_ref()
                .is_none_or(|s| s.len() <= 512 && !s.chars().any(char::is_control))
            && matches!(
                self.source_content_type.as_str(),
                "text/html" | "text/markdown"
            )
            && short(&self.updated_at)
            && short(&self.expires_at)
    }
}

pub struct MobilePage {
    pub artifacts: Vec<MobileArtifact>,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize)]
pub struct MobilePreview {
    pub artifact: MobileArtifact,
    pub text: String,
    pub truncated: bool,
}

fn is_cursor(text: &str) -> bool {
    Uuid::parse_str(text).is_ok_and(|v| v.to_string() == text)
}

fn decode_list(value: &Value, after: Option<&str>) -> Result<Option<MobilePage>> {
    if value["status"] == "disabled" {
        return Ok(None);
    }
    ensure!(value["status"] == "ok", "Could not load shared artifacts");
    let page = &value["value"];
    let items = page["artifacts"]
        .as_array()
        .filter(|v| v.len() <= 8)
        .context("Invalid artifact list")?;
    let mut artifacts = Vec::with_capacity(items.len());
    let mut last = after.map(str::to_owned);
    for item in items {
        let artifact: MobileArtifact =
            serde_json::from_value(item["artifact"].clone()).context("Invalid artifact")?;
        let id = artifact.edition.slug.to_string();
        ensure!(
            artifact.valid() && last.as_ref().is_none_or(|v| v < &id),
            "Invalid artifact page"
        );
        last = Some(id);
        artifacts.push(artifact);
    }
    let next_cursor = match page.get("nextCursor") {
        Some(Value::Null) | None => None,
        Some(Value::String(s)) if !artifacts.is_empty() && last.as_ref() == Some(s) => {
            Some(s.clone())
        }
        _ => anyhow::bail!("Invalid next page"),
    };
    Ok(Some(MobilePage {
        artifacts,
        next_cursor,
    }))
}

impl MobileProfile {
    async fn shared_artifact(&self, method: &str, params: Value) -> Result<Option<Value>> {
        timeout(Duration::from_secs(20), async {
            let offer = Offer::read_for(self.code.as_bytes(), "mobile")?;
            let mut conn = self.connection().await?;
            let status = conn.call("status.get", None).await?;
            mobile_status(&status)?;
            if !status["result"]["capabilities"]
                .as_array()
                .is_some_and(|caps| caps.iter().any(|c| c == MOBILE_ARTIFACTS))
            {
                return Ok(None);
            }
            let id = offer.paired_device_id.context("Missing paired device ID")?;
            ensure!(
                status["result"]["pairedDeviceId"] == id,
                "Mismatched paired device"
            );
            let available = conn.call("artifacts.mobileAvailability", None).await?;
            ensure!(available["ok"] == true, "Could not check mobile sharing");
            if available["result"] == false {
                return Ok(None);
            }
            ensure!(available["result"] == true, "Invalid availability");
            let reply = conn.call(method, Some(params)).await?;
            ensure!(reply["ok"] == true, "Artifact changed or was withdrawn");
            Ok(reply.get("result").cloned())
        })
        .await
        .context("Mobile artifact read timed out")?
    }

    /// Returns None for older hosts and phones with no artifact grants.
    pub async fn artifact_page(&self, after: Option<&str>) -> Result<Option<MobilePage>> {
        let mut params = json!({});
        if let Some(cursor) = after {
            ensure!(is_cursor(cursor), "Invalid cursor");
            params["cursor"] = json!(cursor);
        }
        let Some(value) = self.shared_artifact("artifacts.mobileList", params).await? else {
            return Ok(None);
        };
        decode_list(&value, after)
    }

    pub async fn artifact_preview(&self, edition: &MobileEdition) -> Result<MobilePreview> {
        ensure!(edition.valid(), "Invalid artifact selection");
        let value = self
            .shared_artifact("ruca.artifacts.mobilePreview", json!(edition))
            .await?
            .context("No shared artifacts")?;
        let preview: MobilePreview = serde_json::from_value(value)?;
        ensure!(
            preview.artifact.valid()
                && &preview.artifact.edition == edition
                && preview.text.len() <= 64 * 1024
                && !preview.text.contains('\0'),
            "Invalid artifact preview"
        );
        Ok(preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: u128) -> Value {
        json!({"shareUrl":"https://example.invalid/a/private","artifact":{
            "slug":Uuid::from_u128(n),"revision":1,"shareId":"c".repeat(64),
            "originalFileName":"brief.md","title":"Brief","sourceContentType":"text/markdown",
            "updatedAt":"2027-01-02T10:10:00Z","expiresAt":"2027-01-02T12:00:00Z"
        }})
    }

    #[test]
    fn list_rejects_duplicates_other_pages_and_invalid_metadata() {
        let id = Uuid::from_u128(1).to_string();
        let list = |items: Vec<Value>, cursor: Option<&str>| {
            json!({"status":"ok","value":{
            "artifacts":items,"nextCursor":cursor}})
        };
        let first = list(vec![row(1)], Some(&id));
        let page = decode_list(&first, None).unwrap().unwrap();
        assert_eq!(page.next_cursor, Some(id.clone()));
        assert_eq!(page.artifacts[0].edition.slug.to_string(), id);
        assert!(decode_list(&first, Some(&id)).is_err());
        assert!(decode_list(&list(vec![row(1), row(1)], None), None).is_err());
        assert!(decode_list(&list(vec![row(2), row(1)], None), None).is_err());
        assert!(decode_list(&list(vec![row(2)], Some(&id)), None).is_err());
        assert!(decode_list(&list(vec![], Some(&id)), None).is_err());
        assert!(decode_list(&list((1..=9).map(row).collect(), None), None).is_err());
        for (name, value) in [
            ("revision", json!(0)),
            ("sourceContentType", json!("video/mp4")),
            ("originalFileName", json!("a\nb")),
            ("title", json!("a".repeat(513))),
            ("shareId", json!("short")),
        ] {
            let mut item = row(2);
            item["artifact"][name] = value;
            assert!(decode_list(&list(vec![item], None), None).is_err());
        }
        assert!(
            decode_list(&json!({"status":"disabled"}), None)
                .unwrap()
                .is_none()
        );
    }
}
