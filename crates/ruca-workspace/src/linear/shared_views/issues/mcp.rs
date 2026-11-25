use super::{IssueList, Value, fields, invalid, io, json, nested, uuid};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

const CURSOR_PREFIX: &str = "orca.linear.v1.";
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    workspace_id: String,
    cursor: String,
}
pub(super) struct Page {
    pub order: &'static str,
    pub archived: bool,
    pub cursor: Option<String>,
}
pub struct McpList {
    pub query: IssueList,
    pub workspace: Option<String>,
    pub limit: Option<usize>,
}
fn bounded_text(v: &Value, maximum: usize) -> io::Result<&str> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= maximum && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("Invalid Linear list parameter"))
}
fn names(value: &str, keys: &[&str]) -> Value {
    let mut matches = Vec::new();
    if uuid(value) {
        matches.push(json!({"id":{"eq":value}}));
    }
    matches.extend(
        keys.iter()
            .map(|key| json!({(*key):{"eqIgnoreCase":value}})),
    );
    json!({"or":matches})
}

impl McpList {
    pub fn requested_by(p: &Value) -> bool {
        p.as_object().is_some_and(|m| {
            m.keys().any(|k| {
                matches!(
                    k.as_str(),
                    "team"
                        | "cycle"
                        | "label"
                        | "query"
                        | "state"
                        | "cursor"
                        | "orderBy"
                        | "project"
                        | "release"
                        | "assignee"
                        | "delegate"
                        | "parentId"
                        | "priority"
                        | "createdAt"
                        | "updatedAt"
                        | "includeArchived"
                )
            })
        })
    }
    pub fn parse(params: &Value) -> io::Result<Self> {
        let p = params
            .as_object()
            .ok_or_else(|| invalid("Expected Linear issue list parameters"))?;
        let mut filter = json!({});
        let mut order = "updatedAt";
        let mut cursor = None;
        let mut workspace = None;
        let mut archived = false;
        let mut limit = None;
        for (key, v) in p {
            match key.as_str() {
                "workspaceId" => workspace = Some(bounded_text(v, 255)?.to_owned()),
                "cursor" => cursor = Some(bounded_text(v, 8192)?.to_owned()),
                "includeArchived" => {
                    archived = v
                        .as_bool()
                        .ok_or_else(|| invalid("Expected includeArchived boolean"))?
                }
                "orderBy" => {
                    order = match v.as_str() {
                        Some("createdAt") => "createdAt",
                        Some("updatedAt") => "updatedAt",
                        _ => return Err(invalid("Invalid issue order")),
                    }
                }
                "limit" => {
                    limit = Some(
                        v.as_u64()
                            .filter(|n| (1..=250).contains(n))
                            .ok_or_else(|| invalid("Limit must be between 1 and 250"))?
                            as usize,
                    )
                }
                "priority" => {
                    filter["priority"] = json!({"eq":v.as_u64().filter(|n|*n<=4).ok_or_else(||invalid("Invalid priority"))?})
                }
                k => {
                    let s = bounded_text(v, 2048)?;
                    let (field, condition) = match k {
                        "team" => ("team", names(s, &["name", "key"])),
                        "cycle" | "project" | "assignee" | "delegate" | "parentId"
                            if s == "null" =>
                        {
                            (
                                if k == "parentId" { "parent" } else { k },
                                json!({"null":true}),
                            )
                        }
                        "cycle" => ("cycle", names(s, &["name"])),
                        "label" => ("labels", json!({"some":names(s,&["name"])})),
                        "release" => ("releases", json!({"some":names(s,&["name","version"])})),
                        "project" => ("project", names(s, &["name", "slugId"])),
                        "state" if s.eq_ignore_ascii_case("open") => {
                            ("state", json!({"type":{"nin":["completed","canceled"]}}))
                        }
                        "state" => ("state", names(s, &["name", "type"])),
                        "assignee" | "delegate" if s.eq_ignore_ascii_case("me") => {
                            (k, json!({"isMe":{"eq":true}}))
                        }
                        "assignee" | "delegate" => (k, names(s, &["displayName", "name", "email"])),
                        "parentId" => ("parent", json!({"id":{"eq":s}})),
                        "query" => ("searchableContent", json!({"contains":s})),
                        "createdAt" | "updatedAt" => (k, json!({"gte":s})),
                        _ => return Err(invalid("Unknown issue list filter")),
                    };
                    filter[field] = condition;
                }
            }
        }
        if let Some(raw) = cursor.as_deref() {
            if workspace.as_deref() == Some("all") {
                return Err(invalid("A cursor requires one Linear workspace"));
            }
            if let Some(encoded) = raw.strip_prefix(CURSOR_PREFIX) {
                let data = URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| invalid("Malformed Linear cursor"))?;
                let issued: Cursor = serde_json::from_slice(&data)
                    .map_err(|_| invalid("Malformed Linear cursor"))?;
                if !uuid(&issued.workspace_id)
                    || workspace
                        .as_ref()
                        .is_some_and(|s| s != &issued.workspace_id)
                    || issued.cursor.is_empty()
                    || issued.cursor.len() > 2048
                    || issued.cursor.chars().any(char::is_control)
                {
                    return Err(invalid("Invalid Linear cursor workspace or value"));
                }
                workspace = Some(issued.workspace_id);
                cursor = Some(issued.cursor);
            } else if workspace.is_none() || raw.len() > 2048 {
                return Err(invalid(
                    "A provider cursor requires a concrete Linear workspace",
                ));
            }
        }
        Ok(Self {
            query: IssueList {
                filter,
                op: "McpIssueDirectory",
                scoped: false,
                mcp: Some(Page {
                    order,
                    archived,
                    cursor,
                }),
                deadline: Instant::now() + Duration::from_secs(100),
            },
            workspace,
            limit,
        })
    }
    pub fn order(&self) -> &'static str {
        self.query.mcp.as_ref().unwrap().order
    }
    pub fn encode_cursor(workspace: &str, cursor: &str) -> io::Result<String> {
        let bytes = serde_json::to_vec(&Cursor {
            workspace_id: workspace.to_owned(),
            cursor: cursor.to_owned(),
        })?;
        Ok(format!("{CURSOR_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
    }
}

pub(super) fn mcp_issue(node: &Value, org: &Value) -> io::Result<Value> {
    let mut row = super::issue_row(node, org)?;
    row.as_object_mut()
        .unwrap()
        .retain(|k, _| !matches!(k.as_str(), "labelIds" | "workspaceId" | "workspaceName"));
    for (k, keys) in [
        ("cycle", &["id", "name"][..]),
        ("team", &["id", "name", "key", "color"][..]),
        ("state", &["id", "name", "type", "color"][..]),
        ("project", &["id", "name", "color"][..]),
        ("assignee", &["id", "displayName", "avatarUrl"][..]),
    ] {
        row[k] = Value::Null;
        nested(&mut row, node, k, keys);
    }
    if let Some(created) = node["createdAt"].as_str() {
        row["createdAt"] = created.into();
    }
    let labels = node["labels"]["nodes"]
        .as_array()
        .ok_or_else(|| invalid("Missing Linear issue labels"))?;
    row["labels"] = json!(
        labels
            .iter()
            .map(|l| fields(l, &["id", "name", "color"]))
            .collect::<Vec<_>>()
    );
    row["priorityLabel"] = super::priority_label(&row["priority"]).into();
    row["workspace"] = json!({"id":org["id"],"name":org["name"]});
    Ok(row)
}
