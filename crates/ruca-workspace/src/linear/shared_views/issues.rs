use crate::references::{CurrentLinearIssue, Reference};
mod change;
mod comments;
mod post;
mod state;
mod task;
pub use post::CommentWrite;
pub use task::TaskUpdate;
mod list;
mod mcp;
use super::{Account, DOCUMENT, Linear, Store, fields, invalid, map_issue, nested, uuid};
pub use list::IssueList;
pub use mcp::McpList;
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::BTreeSet, io};

pub enum IssueWriteTarget<'a> {
    Id(&'a str),
    Current {
        link: &'a CurrentLinearIssue,
        approved: &'a BTreeSet<(String, String)>,
    },
}

impl IssueWriteTarget<'_> {
    fn lookup(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Current { link, .. } => &link.identifier,
        }
    }

    fn permits(&self, account: &str, org: &Value, row: &Value) -> bool {
        let Some(id) = row["id"].as_str().filter(|id| uuid(id)) else {
            return false;
        };
        match self {
            Self::Id(expected) => id == *expected,
            Self::Current { link, approved } => {
                if !approved.contains(&(account.to_owned(), id.to_owned()))
                    || !org["urlKey"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&link.organization_url_key))
                    || !row["identifier"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&link.identifier))
                {
                    return false;
                }
                let Some(url) = row["url"]
                    .as_str()
                    .and_then(|s| reqwest::Url::parse(s).ok())
                else {
                    return false;
                };
                if url.scheme() != "https"
                    || url.host_str() != Some("linear.app")
                    || url.port().is_some()
                {
                    return false;
                }
                let Some(parsed) = Reference::parse(url.as_str()).ok() else {
                    return false;
                };
                parsed.provider == "linear"
                    && parsed.identifier.as_ref() == Some(&link.identifier)
                    && url
                        .path_segments()
                        .and_then(|mut p| p.next())
                        .is_some_and(|s| s.eq_ignore_ascii_case(&link.organization_url_key))
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum IssueRead<'a> {
    Show(&'a str),
    Search {
        term: &'a str,
        first: usize,
        agent: bool,
    },
}

impl Account {
    pub fn issues(&self, store: &Store, read: IssueRead<'_>) -> io::Result<Value> {
        self.with_client(store, |client| self.fetch_issues(client, read))
    }

    pub(super) fn fetch_issues(&self, client: &Linear, read: IssueRead<'_>) -> io::Result<Value> {
        let (op, vars) = match read {
            IssueRead::Show(id) if !id.is_empty() && id.len() <= 255 => {
                ("DirectoryIssue", json!({"id":id}))
            }
            IssueRead::Search { term, first, agent }
                if !term.is_empty() && term.len() <= 2048 && (1..=51).contains(&first) =>
            {
                (
                    "SearchIssueDirectory",
                    json!({"term":term,"first":first,"agent":agent}),
                )
            }
            _ => return Err(invalid("Invalid Linear issue request")),
        };
        let data = client.request(DOCUMENT, op, vars)?;
        let org = self.organization(&data)?;
        match read {
            IssueRead::Show(id) => {
                let node = data
                    .get("issue")
                    .ok_or_else(|| invalid("Missing Linear issue result"))?;
                if node.is_null() {
                    return Ok(Value::Null);
                }
                if !["id", "identifier"]
                    .iter()
                    .any(|k| node[k].as_str().is_some_and(|v| v.eq_ignore_ascii_case(id)))
                {
                    return Err(invalid("Linear returned a different issue"));
                }
                let mut row = issue_row(node, org)?;
                if let Some(nodes) = node["children"]["nodes"].as_array() {
                    if nodes.len() > 25 {
                        return Err(invalid("Invalid Linear issue children"));
                    }
                    let mut children = Vec::with_capacity(nodes.len());
                    for v in nodes {
                        if !v["id"].as_str().is_some_and(uuid) {
                            return Err(invalid("Invalid Linear child issue ID"));
                        }
                        let mut child = fields(v, &["id", "identifier", "title", "url"]);
                        nested(&mut child, v, "state", &["name", "type", "color"]);
                        children.push(child);
                    }
                    row["subIssues"] = children.into();
                }
                Ok(row)
            }
            IssueRead::Search { first, agent, .. } => {
                let page = &data["searchIssues"];
                let nodes = page["nodes"]
                    .as_array()
                    .filter(|a| a.len() <= first)
                    .ok_or_else(|| invalid("Invalid Linear search page"))?;
                let mut seen = BTreeSet::new();
                let mut rows = Vec::with_capacity(nodes.len());
                for node in nodes {
                    let row = issue_row(node, org)?;
                    if !seen.insert(node["id"].as_str()) {
                        return Err(invalid("Duplicate Linear search result"));
                    }
                    rows.push(if agent { agent_issue(row, org) } else { row });
                }
                Ok(json!({"items":rows,"total":page["totalCount"].as_u64()}))
            }
        }
    }
}
fn issue_row(node: &Value, org: &Value) -> io::Result<Value> {
    let mut row = map_issue(node, org)?;
    if let Some(v) = node.get("dueDate").filter(|v| v.is_null() || v.is_string()) {
        row["dueDate"] = v.clone();
    }
    nested(&mut row, node, "project", &["id", "name", "url", "color"]);
    Ok(row)
}

fn priority_label(value: &Value) -> &'static str {
    match value.as_u64() {
        Some(1) => "urgent",
        Some(2) => "high",
        Some(3) => "medium",
        Some(4) => "low",
        _ => "none",
    }
}
fn agent_issue(mut row: Value, org: &Value) -> Value {
    let fields = row.as_object_mut().expect("normalized Linear issue");
    fields.retain(|key, _| {
        matches!(
            key.as_str(),
            "id" | "identifier"
                | "title"
                | "url"
                | "state"
                | "team"
                | "project"
                | "assignee"
                | "priority"
                | "estimate"
                | "dueDate"
                | "updatedAt"
        )
    });
    for field in ["project", "assignee"] {
        if row.get(field).is_none() {
            row[field] = Value::Null;
        }
    }
    row["priorityLabel"] = priority_label(&row["priority"]).into();
    row["workspace"] = json!({"id":org["id"],"name":org["name"]});
    row
}

pub fn newest_issues_first(rows: &mut [Value], timestamp: &str) {
    rows.sort_by_cached_key(|r| {
        Reverse(
            r[timestamp]
                .as_str()
                .and_then(|s| s.parse::<jiff::Timestamp>().ok()),
        )
    });
}
