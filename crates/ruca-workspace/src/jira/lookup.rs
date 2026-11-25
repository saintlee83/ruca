//! Single-tenant favourite JQL filters, directory search, issue summaries and Jira Software board columns.
use super::{Jira, Value, id, invalid, io, json, key, project};
use std::collections::HashSet;
pub const ISSUE_SUMMARY_FIELDS: &str = "summary,project,issuetype,status,created,updated";

impl Jira {
    pub fn test_connection(&self) -> io::Result<Value> {
        let v = self.get("myself", &[])?;
        let viewer = if self.is_server() {
            v["name"].as_str().or(v["key"].as_str())
        } else {
            v["accountId"].as_str()
        };
        if viewer.is_none_or(str::is_empty) || v["active"] != true {
            return Err(invalid(
                "Jira did not return an active authenticated account",
            ));
        }
        Ok(
            json!({"authenticated":true,"site":self.site,"accountId":viewer,"displayName":v["displayName"]}),
        )
    }
    pub fn summary(&self, issue: &str) -> io::Result<Value> {
        let key = key(issue)?;
        let result = self.get(
            &format!("issue/{key}"),
            &[("fields", ISSUE_SUMMARY_FIELDS.into())],
        )?;
        if result["key"] != key || !result["fields"]["summary"].is_string() {
            return Err(invalid("Jira did not return the selected issue summary"));
        }
        Ok(result)
    }
    pub fn users(&self, query: &str, start: u32, limit: u32) -> io::Result<Value> {
        if query.trim().is_empty() || query.len() > 4096 {
            return Err(invalid("Expected a Jira user search of 1 to 4096 bytes"));
        }
        let result = self.get(
            "user/search",
            &[
                (
                    if self.is_server() {
                        "username"
                    } else {
                        "query"
                    },
                    query.into(),
                ),
                ("startAt", start.to_string()),
                ("maxResults", limit.clamp(1, 100).to_string()),
            ],
        )?;
        if !result.is_array() {
            return Err(invalid("Invalid Jira user list"));
        }
        Ok(result)
    }
    pub fn favourites(&self) -> io::Result<Value> {
        let data = self.get("filter/favourite", &[("expand", "jql".into())])?;
        favourite_filter_list(&data, self.cloud.as_deref().unwrap_or(&self.site))
    }
    pub fn status_order(&self, project_key: &str) -> io::Result<Value> {
        let boards = self.get(
            "agile/board",
            &[
                ("projectKeyOrId", project(project_key)?),
                ("maxResults", "2".into()),
            ],
        )?;
        let Some(n) = single_board(&boards)? else {
            return Ok(json!({"statusIdsByColumn":[]}));
        };
        let config = self.get(&format!("agile/board/{n}/configuration"), &[])?;
        board_columns(&config, n)
    }
}

/// Return the board ID only if the complete Jira page proves this project has one board.
pub fn single_board(boards: &Value) -> io::Result<Option<u64>> {
    let rows = boards["values"]
        .as_array()
        .ok_or_else(|| invalid("Invalid Jira board page"))?;
    let [board] = rows.as_slice() else {
        return Ok(None);
    };
    if boards["isLast"] == false
        || !(boards["total"] == 1 || boards["total"].is_null() && boards["isLast"] == true)
    {
        return Ok(None);
    }
    let n = board["id"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("Invalid Jira board ID"))?;
    Ok(Some(n))
}

/// Read ordered column names and distinct status IDs from the selected board configuration.
pub fn board_columns(config: &Value, n: u64) -> io::Result<Value> {
    if config["id"] != n {
        return Err(invalid("Jira returned a different board configuration"));
    }
    let columns = config["columnConfig"]["columns"]
        .as_array()
        .ok_or_else(|| invalid("Missing Jira board columns"))?;
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    let mut details = Vec::new();
    for column in columns {
        let mut ids = Vec::new();
        let statuses = column["statuses"]
            .as_array()
            .ok_or_else(|| invalid("Missing Jira board column statuses"))?;
        for status in statuses {
            let id = id(status["id"].as_str().unwrap_or(""))?;
            if seen.insert(id) {
                ids.push(id);
            }
        }
        if !ids.is_empty() {
            order.push(ids.clone());
        }
        if let Some(name) = column["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            details.push(json!({"name":name,"statusIds":ids}));
        }
    }
    let mut result = json!({"statusIdsByColumn":order});
    if !details.is_empty() {
        result["columns"] = details.into();
    }
    Ok(result)
}

/// Project the bounded Jira filter picker used by owner and paired clients.
pub fn favourite_filter_list(data: &Value, site: &str) -> io::Result<Value> {
    let rows = data
        .as_array()
        .ok_or_else(|| invalid("Invalid Jira favourite filter list"))?;
    let mut result = json!({"filters":[],"truncated":false});
    let mut bytes = serde_json::to_vec(&result)?.len();
    let mut seen = HashSet::new();
    let mut truncated = rows.len() > 1000;
    let filters = result["filters"].as_array_mut().unwrap();
    for row in rows.iter().take(1000) {
        let filter_id = row["id"]
            .as_str()
            .map(|s| s.trim().to_owned())
            .or_else(|| {
                row["id"]
                    .as_u64()
                    .filter(|&n| (1..=(1_u64 << 53) - 1).contains(&n))
                    .map(|n| n.to_string())
            })
            .unwrap_or_default();
        let name = row["name"].as_str().unwrap_or("").trim();
        let jql = row["jql"].as_str().unwrap_or("").trim();
        if filter_id.is_empty()
            || filter_id.len() > 128
            || name.is_empty()
            || name.encode_utf16().count() > 200
            || jql.is_empty()
            || jql.len() > 8192
        {
            truncated = true;
            continue;
        }
        if !seen.insert(filter_id.clone()) {
            continue;
        }
        let filter = json!({"id":filter_id,"name":name,"jql":jql,"siteId":site});
        bytes += serde_json::to_vec(&filter)?.len() + 1;
        if filters.len() >= 100 || bytes > 512 * 1024 {
            truncated = true;
            break;
        }
        filters.push(filter);
    }
    result["truncated"] = truncated.into();
    Ok(result)
}
