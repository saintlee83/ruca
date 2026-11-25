use super::{Account, DOCUMENT, Store, Value, invalid, io, json, uuid};
use std::collections::BTreeSet;

impl Account {
    pub fn comments(&self, store: &Store, id: &str) -> io::Result<Value> {
        self.with_client(store, |client| {
            let data = client.request(DOCUMENT, "IssueDiscussion", json!({"id":id}))?;
            self.organization(&data)?;
            project_comments(
                data.get("issue")
                    .ok_or_else(|| invalid("Missing Linear issue result"))?,
                id,
            )
        })
    }
}

fn project_comments(issue: &Value, id: &str) -> io::Result<Value> {
    if issue.is_null() {
        return Ok(json!([]));
    }
    if !issue["id"].as_str().is_some_and(uuid)
        || !["id", "identifier"].iter().any(|key| {
            issue[key]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(id))
        })
    {
        return Err(invalid("Linear returned a different issue"));
    }
    let nodes = issue["comments"]["nodes"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or_else(|| invalid("Invalid Linear comment page"))?;
    let mut rows = Vec::with_capacity(nodes.len());
    let mut seen = BTreeSet::new();
    for node in nodes {
        let key = node["id"]
            .as_str()
            .filter(|s| uuid(s))
            .ok_or_else(|| invalid("Invalid Linear comment ID"))?;
        if !seen.insert(key) {
            return Err(invalid("Repeated Linear comment"));
        }
        let mut row = json!({"id":key, "body":node["body"].as_str().unwrap_or_default(),
            "createdAt":node["createdAt"].as_str().unwrap_or_default()});
        if node["user"].is_object() {
            row["user"] =
                json!({"displayName":node["user"]["displayName"].as_str().unwrap_or_default()});
            if let Some(url) = node["user"]["avatarUrl"].as_str() {
                row["user"]["avatarUrl"] = url.into();
            }
        }
        rows.push(row);
    }
    rows.sort_by_cached_key(|row| {
        row["createdAt"]
            .as_str()
            .and_then(|s| s.parse::<jiff::Timestamp>().ok())
    });
    Ok(rows.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comments_preserve_body_sort_by_time_and_project_only_display_fields() {
        let a = "00000000-0000-4000-8000-000000000001";
        let b = "00000000-0000-4000-8000-000000000002";
        let late = json!({"id":a, "body":"**later**", "createdAt":"2026-01-01T12:00:00Z",
            "user":{"displayName":"Reader","email":"private"}});
        let early = json!({"id":b,"body":null,"createdAt":"2026-01-01T13:00:00+09:00","user":null});
        let mut issue = json!({"id":a,"identifier":"QA-2","comments":{"nodes":[late, early]}});
        let rows = project_comments(&issue, "qa-2").unwrap();
        assert_eq!(
            rows[0],
            json!({"id":b,"body":"","createdAt":"2026-01-01T13:00:00+09:00"})
        );
        assert_eq!(rows[1]["body"], "**later**");
        assert_eq!(rows[1]["user"], json!({"displayName":"Reader"}));
        assert!(project_comments(&issue, "QA-3").is_err());
        issue["comments"]["nodes"][1]["id"] = a.into();
        assert!(project_comments(&issue, a).is_err());
        assert_eq!(project_comments(&Value::Null, a).unwrap(), json!([]));
    }
}
