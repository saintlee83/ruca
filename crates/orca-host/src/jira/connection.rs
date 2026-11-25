use super::{
    BUSY, DENIED, Fault, Grant, INVALID, UNAVAILABLE, Value, directory, issue_reads, json,
};
use serde::Deserialize;
use tokio::time::{Duration, Instant};

pub(super) fn account_id(value: &str) -> Result<String, String> {
    if value.is_empty()
        || value.len() > 256
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("Expected one Jira account ID".into());
    }
    Ok(value.to_owned())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TestSite {
    site_id: Option<String>,
    #[serde(rename = "strict")]
    _strict: Option<bool>,
}

impl Grant {
    pub(crate) async fn connection(&self, method: &str, params: Value) -> Result<Value, Fault> {
        let expected = self.reads.share_jira_connection.as_deref().ok_or(DENIED)?;
        let live = method == "jira.testConnection";
        if live {
            let p: Option<TestSite> = serde_json::from_value(params).map_err(|_| INVALID)?;
            if p.and_then(|p| p.site_id)
                .as_deref()
                .is_some_and(|s| s != self.site && Some(s) != self.cloud.as_deref())
            {
                return Err(DENIED);
            }
        } else if !params.is_null() && !params.as_object().is_some_and(|o| o.is_empty()) {
            return Err(INVALID);
        }
        let _slot = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let mut cached = self.viewer.lock().await;
        if live || cached.is_none() {
            let raw = self
                .directory_page(
                    "myself",
                    &[],
                    true,
                    Instant::now() + Duration::from_secs(25),
                )
                .await;
            let fresh = raw
                .ok()
                .filter(|r| r["active"] == true)
                .and_then(|r| directory::user(&r, self.is_server()))
                .filter(|v| v["accountId"] == expected);
            let Some(mut viewer) = fresh else {
                *cached = None;
                return if live {
                    Ok(json!({"ok":false,"error":"Could not verify the approved Jira account"}))
                } else {
                    Err(UNAVAILABLE)
                };
            };
            if viewer.get("email").is_none() {
                viewer["email"] = Value::Null;
            }
            issue_reads::bounded(viewer.clone())?;
            *cached = Some(viewer);
        }
        let viewer = cached.as_ref().ok_or(UNAVAILABLE)?;
        if live {
            return Ok(json!({"ok":true,"viewer":viewer}));
        }
        let id = self.cloud.as_deref().unwrap_or(&self.site);
        let site = json!({"id":id,"siteUrl":self.site,"displayName":viewer["displayName"],"email":viewer["email"].as_str().unwrap_or(""),"accountId":expected,"authType":if self.is_server() {"server"}else{"cloud"}});
        issue_reads::bounded(
            json!({"connected":true,"viewer":viewer,"sites":[site],"activeSiteId":id,"selectedSiteId":id,"supportsScopedTokens":true}),
        )
    }
}
