use super::{BUSY, DENIED, Fault, Grant, INVALID, UNAVAILABLE, Value, issue_reads, json};
use anyhow::{Result, ensure};
use ruca_workspace::jira::{board_columns, create_metadata_path, project, single_board};
use serde::Deserialize;
use std::collections::BTreeSet;
use tokio::time::{Duration, Instant};

pub(super) fn parse_grant(raw: &str) -> Result<(String, String)> {
    let (key, id) = raw
        .split_once('=')
        .ok_or_else(|| anyhow::anyhow!("Use a Jira project KEY=ID"))?;
    let key = project(key)?;
    ensure!(
        key.as_bytes()[0].is_ascii_uppercase() && super::numeric_id(id),
        "Expected a Jira project key and numeric project ID"
    );
    Ok((key, id.to_owned()))
}

pub(super) fn check_grants(grants: &[(String, String)]) -> Result<()> {
    let mut keys = BTreeSet::new();
    let mut ids = BTreeSet::new();
    ensure!(
        grants.len() <= 128
            && grants
                .iter()
                .all(|(k, id)| keys.insert(k) && ids.insert(id)),
        "Approve up to 128 distinct Jira project keys and IDs"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    site_id: Option<String>,
    project_key: Option<String>,
    project_id_or_key: Option<String>,
    issue_type_id: Option<String>,
    strict: Option<bool>,
}

impl Grant {
    pub(crate) async fn project_read(&self, method: &str, params: Value) -> Result<Value, Fault> {
        let grants = &self.reads.share_jira_project_metadata;
        if grants.is_empty() {
            return Err(DENIED);
        }
        let p: Selection = serde_json::from_value(params).map_err(|_| INVALID)?;
        if p.site_id
            .as_deref()
            .is_some_and(|s| s != self.site && Some(s) != self.cloud.as_deref())
        {
            return Err(DENIED);
        }
        let board = method == "jira.getProjectStatusOrder";
        let fields = method == "jira.listCreateFields";
        if board != p.project_key.is_some()
            || board == p.project_id_or_key.is_some()
            || fields != p.issue_type_id.is_some()
            || board && p.strict.is_some()
        {
            return Err(INVALID);
        }
        let selector = project(
            p.project_key
                .as_deref()
                .or(p.project_id_or_key.as_deref())
                .ok_or(INVALID)?,
        )
        .map_err(|_| INVALID)?;
        let (key, id) = grants
            .iter()
            .find(|(k, i)| k == &selector || i == &selector)
            .ok_or(DENIED)?;
        let route = create_metadata_path(id, p.issue_type_id.as_deref()).map_err(|_| INVALID)?;
        let _permit = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let deadline = Instant::now() + Duration::from_secs(90);
        let strict = p.strict.unwrap_or(false);
        let identity = self
            .directory_page(&format!("project/{id}"), &[], strict, deadline)
            .await?;
        if identity == json!([]) && !strict {
            return Ok(if board {
                json!({"statusIdsByColumn":[]})
            } else {
                json!([])
            });
        }
        if identity["id"] != *id || identity["key"] != *key {
            return Err(DENIED);
        }
        if board {
            let boards = self
                .directory_page(
                    "agile/board",
                    &[("projectKeyOrId", id), ("maxResults", "2")],
                    false,
                    deadline,
                )
                .await?;
            let empty = json!({"statusIdsByColumn":[]});
            if boards == json!([]) {
                return Ok(empty);
            }
            let Some(board) = single_board(&boards).map_err(|_| UNAVAILABLE)? else {
                return Ok(empty);
            };
            let config = self
                .directory_page(
                    &format!("agile/board/{board}/configuration"),
                    &[],
                    false,
                    deadline,
                )
                .await?;
            if config == json!([]) {
                return Ok(empty);
            }
            return issue_reads::bounded(board_columns(&config, board).map_err(|_| UNAVAILABLE)?);
        }
        self.metadata(&route, fields, strict, deadline, |fallback, raw| {
            if fields {
                issue_reads::create_field(fallback, raw)
            } else {
                issue_reads::issue_type(raw)
            }
        })
        .await
    }

    pub(super) async fn metadata(
        &self,
        route: &str,
        fields: bool,
        strict: bool,
        deadline: Instant,
        project_row: impl Fn(&str, &Value) -> Value,
    ) -> Result<Value, Fault> {
        let mut start = 0_u64;
        let mut result = Vec::new();
        let mut ids = BTreeSet::new();
        let mut bytes = 2;
        for _ in 0..100 {
            let page = self
                .directory_page(
                    route,
                    &[("maxResults", "100"), ("startAt", &start.to_string())],
                    strict,
                    deadline,
                )
                .await?;
            if page == json!([]) && !strict {
                return Ok(page);
            }
            if page["startAt"].as_u64().is_some_and(|n| n != start) {
                return Err(UNAVAILABLE);
            }
            let key = if fields { "fields" } else { "issueTypes" };
            let data = page.get("values").unwrap_or(&page[key]);
            let rows: Vec<_> = if let Some(rows) = data.as_array() {
                rows.iter().map(|v| ("", v)).collect()
            } else if let Some(rows) = data.as_object().filter(|_| fields) {
                rows.iter().map(|(k, v)| (k.as_str(), v)).collect()
            } else {
                return Err(UNAVAILABLE);
            };
            let count = rows.len();
            if count > 100 {
                return Err(UNAVAILABLE);
            }
            for (fallback, raw) in rows {
                let value = project_row(fallback, raw);
                let row_id = value[if fields { "key" } else { "id" }]
                    .as_str()
                    .unwrap_or_default();
                if fields && row_id.is_empty() {
                    continue;
                }
                if row_id.is_empty() || !ids.insert(row_id.to_owned()) {
                    return Err(UNAVAILABLE);
                }
                bytes += value.to_string().len() + 1;
                if bytes > 3 * 1024 * 1024 {
                    return Err(("too_large", "Jira metadata exceeds the reply limit"));
                }
                result.push(value);
            }
            start += count as u64;
            let total = page["total"].as_u64();
            let last = page["isLast"].as_bool();
            if total.is_some_and(|n| {
                n < start || last == Some(true) && n != start || last == Some(false) && n == start
            }) {
                return Err(UNAVAILABLE);
            }
            if last.unwrap_or_else(|| total.map_or(count < 100, |n| start == n)) {
                return Ok(Value::Array(result));
            }
            if count == 0 {
                return Err(UNAVAILABLE);
            }
        }
        Err(("too_large", "Jira metadata exceeds 100 pages"))
    }
}
