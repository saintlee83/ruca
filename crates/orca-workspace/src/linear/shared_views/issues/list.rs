use super::{Account, DOCUMENT, Linear, Store, Value, agent_issue, invalid, io, issue_row, json};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Facets {
    state_ids: Vec<String>,
    priorities: Vec<u8>,
    assignee: Option<Assignee>,
    label_ids: Vec<String>,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Assignee {
    User { id: String },
    Unassigned,
}

fn facet_id(id: &str) -> io::Result<&str> {
    let id = id.trim();
    if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
        return Err(invalid("Invalid Linear facet ID"));
    }
    Ok(id)
}

pub struct IssueList {
    pub(super) op: &'static str,
    pub(super) filter: Value,
    pub(super) mcp: Option<super::mcp::Page>,
    pub(super) deadline: Instant,
    pub scoped: bool,
}
impl IssueList {
    pub fn new(scope: &str, team: Option<&str>, facets: Option<&Value>) -> io::Result<Self> {
        let mut filter = json!({});
        let op = match scope {
            "assigned" => "AssignedIssueDirectory",
            "created" => "CreatedIssueDirectory",
            "all" | "open" | "completed" => "IssueDirectory",
            _ => return Err(invalid("Invalid issue list filter")),
        };
        if scope != "all" {
            filter["state"] = if scope == "completed" {
                json!({"type":{"in":["completed","canceled"]}})
            } else {
                json!({"type":{"nin":["completed","canceled"]}})
            };
        }
        let mut scoped = false;
        if let Some(team) = team {
            filter["team"] = json!({"id":{"eq":facet_id(team)?}});
            scoped = true;
        }
        if let Some(v) = facets.filter(|v| !v.is_null()) {
            if !v
                .as_object()
                .is_some_and(|m| m.len() == 4 && m.contains_key("assignee"))
            {
                return Err(invalid("Incomplete Linear filter settings"));
            }
            let f: Facets = serde_json::from_value(v.clone())
                .map_err(|_| invalid("Invalid Linear filter settings"))?;
            let ids = |values: &[String]| -> io::Result<Value> {
                if values.len() > 100 {
                    return Err(invalid("Too many Linear facet IDs"));
                }
                Ok(json!(
                    values
                        .iter()
                        .map(|s| facet_id(s))
                        .collect::<io::Result<BTreeSet<_>>>()?
                ))
            };
            if !f.state_ids.is_empty() {
                filter["state"]["id"] = json!({"in":ids(&f.state_ids)?});
                scoped = true;
            }
            if !f.label_ids.is_empty() {
                filter["labels"] = json!({"some":{"id":{"in":ids(&f.label_ids)?}}});
                scoped = true;
            }
            if !f.priorities.is_empty() {
                if f.priorities.len() > 5 || f.priorities.iter().any(|v| *v > 4) {
                    return Err(invalid("Invalid Linear priorities"));
                }
                filter["priority"] =
                    json!({"in":f.priorities.into_iter().collect::<BTreeSet<_>>()});
                scoped = true;
            }
            if let Some(selection) = f.assignee {
                filter["assignee"] = match selection {
                    Assignee::User { id } => json!({"id":{"eq":facet_id(&id)?}}),
                    Assignee::Unassigned => json!({"null":true}),
                };
                scoped = true;
            }
        }
        Ok(Self {
            op,
            filter,
            scoped,
            mcp: None,
            deadline: Instant::now() + Duration::from_secs(100),
        })
    }
}

impl Account {
    pub fn list_issues(
        &self,
        store: &Store,
        query: &IssueList,
        limit: usize,
        agent: bool,
    ) -> io::Result<Value> {
        self.with_client(store, |c| self.fetch_issue_list(c, query, limit, agent))
    }
    pub(in crate::linear::shared_views) fn fetch_issue_list(
        &self,
        client: &Linear,
        query: &IssueList,
        limit: usize,
        agent: bool,
    ) -> io::Result<Value> {
        if limit == 0 {
            return Err(invalid("Expected positive issue list limit"));
        }
        let mcp = query.mcp.as_ref();
        let mut pages = 0;
        let mut rows = Vec::new();
        let mut bytes = 0;
        let mut after = json!(mcp.and_then(|m| m.cursor.as_deref()));
        let mut cursors: BTreeSet<String> = after.as_str().map(str::to_owned).into_iter().collect();
        let mut ids = BTreeSet::new();
        loop {
            if Instant::now() >= query.deadline || pages >= 200 {
                if mcp.is_some() && !rows.is_empty() {
                    return Ok(json!({"items":rows,"hasMore":true,"next":after}));
                }
                return Err(io::ErrorKind::TimedOut.into());
            }
            pages += 1;
            let first = (limit - rows.len()).min(if mcp.is_some() { 250 } else { 50 });
            let mut vars = json!({"filter":query.filter,"first":first,"after":after});
            if let Some(m) = mcp {
                vars["order"] = m.order.into();
                vars["archived"] = m.archived.into();
            }
            let data = client.request(DOCUMENT, query.op, vars)?;
            let org = self.organization(&data)?;
            let page = if query.op == "IssueDirectory" || mcp.is_some() {
                &data["rows"]
            } else {
                &data["viewer"]["rows"]
            };
            let nodes = page["nodes"]
                .as_array()
                .filter(|n| n.len() <= first)
                .ok_or_else(|| invalid("Invalid Linear issue list page"))?;
            for node in nodes {
                let row = if mcp.is_some() {
                    super::mcp::mcp_issue(node, org)?
                } else {
                    issue_row(node, org)?
                };
                if !ids.insert(node["id"].as_str().unwrap().to_owned()) {
                    return Err(invalid("Repeated Linear issue"));
                }
                let row = if agent { agent_issue(row, org) } else { row };
                bytes += row.to_string().len();
                if bytes > 3 * 1024 * 1024 {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                rows.push(row);
            }
            let more = page["pageInfo"]["hasNextPage"]
                .as_bool()
                .ok_or_else(|| invalid("Missing Linear pagination"))?;
            if !more || (mcp.is_none() && rows.len() == limit) {
                return Ok(json!({"items":rows,"hasMore":more}));
            }
            let cursor = page["pageInfo"]["endCursor"]
                .as_str()
                .filter(|c| !c.is_empty() && c.len() <= 2048 && !c.chars().any(char::is_control))
                .ok_or_else(|| invalid("Missing Linear continuation cursor"))?;
            if nodes.is_empty() || !cursors.insert(cursor.to_owned()) {
                return Err(invalid("Linear issue list did not advance"));
            }
            after = cursor.into();
            if rows.len() == limit {
                return Ok(json!({"items":rows,"hasMore":true,"next":after}));
            }
        }
    }
}
