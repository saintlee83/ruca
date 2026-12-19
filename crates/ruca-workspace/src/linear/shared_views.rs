//! Read saved views for an explicitly named Linear account. Every page includes its viewer identity.
pub mod changes;
mod issues;
mod teams;
use super::{Linear, invalid, uuid};
use crate::{
    Store,
    accounts::{self, Service},
};
pub use issues::{
    CommentWrite, IssueList, IssueRead, IssueWriteTarget, McpList, TaskUpdate, newest_issues_first,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    time::{Duration, Instant},
};
pub use teams::TeamRead;

const DOCUMENT: &str = include_str!("shared_views.graphql");

pub struct Account {
    pub name: String,
    token_env: String,
    registration: uuid::Uuid,
    viewer: String,
    pub workspace: String,
    pub label: String,
    identity: std::sync::Mutex<Value>,
}

impl Account {
    pub fn capture(store: &Store, name: &str) -> io::Result<Self> {
        let (token_env, registration) = store.change_catalog(|c| {
            let token_env = c
                .accounts
                .get(&Service::Linear)
                .and_then(|a| a.names.get(name))
                .ok_or_else(|| invalid("Unknown named Linear account"))?
                .token_env
                .clone();
            let registration = *c
                .linear_grant_ids
                .entry(name.to_owned())
                .or_insert_with(uuid::Uuid::new_v4);
            Ok((token_env, registration))
        })?;
        let client = Linear::new(&accounts::required(&token_env)?)?;
        let identity = client.test_connection()?;
        let account = Self {
            registration,
            identity: std::sync::Mutex::new(public_identity(&identity)),
            name: name.into(),
            token_env,
            viewer: identity["id"].as_str().unwrap().into(),
            workspace: identity["organization"]["id"].as_str().unwrap().into(),
            label: identity["organization"]["name"]
                .as_str()
                .unwrap_or("")
                .into(),
        };
        account.check(store)?;
        Ok(account)
    }

    pub fn select<'a>(
        store: &Store,
        selected: Option<&str>,
        accounts: impl IntoIterator<Item = &'a Self>,
    ) -> io::Result<()> {
        let bindings = accounts
            .into_iter()
            .map(|a| (a.name.clone(), a.registration))
            .collect();
        store.select_linear_workspaces(selected, Some(&bindings))
    }
    pub fn check(&self, store: &Store) -> io::Result<()> {
        if store.catalog()?.linear_grant_ids.get(&self.name) != Some(&self.registration) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
    pub fn connection_status(&self, store: &Store, refresh: bool) -> io::Result<Value> {
        self.check(store)?;
        if refresh {
            let client = Linear::new(&accounts::required(&self.token_env)?)?;
            let fresh = client.test_connection()?;
            if fresh["id"] != self.viewer || fresh["organization"]["id"] != self.workspace {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.check(store)?;
            let row = public_identity(&fresh);
            *self
                .identity
                .lock()
                .map_err(|_| io::Error::other("Linear account metadata unavailable"))? =
                row.clone();
            return Ok(row);
        }
        Ok(self
            .identity
            .lock()
            .map_err(|_| io::Error::other("Linear account metadata unavailable"))?
            .clone())
    }
    pub fn read(&self, store: &Store, operation: Read<'_>) -> io::Result<Value> {
        self.with_client(store, |client| self.fetch(client, operation))
    }
    fn with_client<T>(
        &self,
        store: &Store,
        read: impl FnOnce(&Linear) -> io::Result<T>,
    ) -> io::Result<T> {
        self.check(store)?;
        let client = Linear::new(&accounts::required(&self.token_env)?)?;
        let result = read(&client)?;
        self.check(store)?;
        Ok(result)
    }
    fn organization<'a>(&self, data: &'a Value) -> io::Result<&'a Value> {
        let viewer = &data["viewer"];
        let org = &viewer["organization"];
        if viewer["id"] != self.viewer || org["id"] != self.workspace {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(org)
    }
    fn fetch(&self, client: &Linear, operation: Read<'_>) -> io::Result<Value> {
        let started = Instant::now();
        let mut bytes = 0;
        let mut items = vec![];
        let mut seen = BTreeSet::new();
        let mut cursors = BTreeSet::new();
        let mut after = Value::Null;
        let mut first_project = None;
        let (model, limit) = match operation {
            Read::List { model, limit } => (model, limit.min(50)),
            Read::View { model, .. } => (model, 1),
            Read::Issues { limit, .. } => ("issue", limit.min(216)),
            Read::Projects { limit, .. } => ("project", limit.min(50)),
            Read::ProjectCatalog { limit, .. } => ("project", limit),
            Read::ProjectDetail { .. } => ("project", 1),
            Read::ProjectIssues { limit, .. } => ("issue", limit.min(216)),
        };
        let model_name = match model {
            "issue" => "Issue",
            "project" => "Project",
            _ => return Err(invalid("Choose issue or project")),
        };
        if limit == 0 {
            return Err(invalid("Choose a positive view limit"));
        }
        let view_id = match operation {
            Read::View { id, .. } | Read::Issues { id, .. } | Read::Projects { id, .. } => Some(id),
            _ => None,
        };
        if view_id.is_some_and(|s| !uuid(s)) {
            return Err(invalid("Expected a Linear view UUID"));
        }
        let project_id = match operation {
            Read::ProjectDetail { id } | Read::ProjectIssues { id, .. } => Some(id),
            _ => None,
        };
        if project_id
            .is_some_and(|s| s.is_empty() || s.len() > 255 || s.chars().any(char::is_control))
        {
            return Err(invalid("Expected a Linear project ID"));
        }
        loop {
            if started.elapsed() > Duration::from_secs(100) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let first = (limit - items.len()).min(50);
            let (op, vars) = match operation {
                Read::List { .. } => (
                    "SharedViews",
                    json!({"filter":{"modelName":{"eq":model_name}},"first":first}),
                ),
                Read::View { id, .. } => ("SharedView", json!({"id":id})),
                Read::Projects { id, .. } => ("SharedProjects", json!({"id":id,"first":first})),
                Read::Issues { id, .. } => {
                    ("SharedIssues", json!({"id":id,"first":first,"after":after}))
                }
                Read::ProjectCatalog {
                    query: Some(term),
                    summary,
                    ..
                } => (
                    "SearchProjectCatalog",
                    json!({"term":term,"first":first,"after":after,"summary":summary}),
                ),
                Read::ProjectCatalog { summary, .. } => (
                    "ProjectCatalog",
                    json!({"first":first,"after":after,"summary":summary}),
                ),
                Read::ProjectDetail { id } => ("ProjectDetail", json!({"id":id})),
                Read::ProjectIssues { id, .. } => (
                    "ProjectIssueList",
                    json!({"id":id,"first":first,"after":after}),
                ),
            };
            let data = client.request(DOCUMENT, op, vars)?;
            let org = self.organization(&data)?;
            let view = &data["customView"];
            if let Some(id) = view_id {
                if view.is_null() && matches!(operation, Read::View { .. }) {
                    return Ok(Value::Null);
                }
                if view["id"] != id {
                    return Err(invalid("Linear returned a different view"));
                }
                if view["modelName"] != model_name {
                    return if matches!(operation, Read::View { .. }) {
                        Ok(Value::Null)
                    } else {
                        Err(invalid("Wrong view model"))
                    };
                }
            }
            if matches!(operation, Read::View { .. }) {
                return map_view(view, org, model);
            }
            let project = &data["project"];
            if let Some(id) = project_id {
                if data.get("project") == Some(&Value::Null)
                    && matches!(operation, Read::ProjectDetail { .. })
                {
                    return Ok(Value::Null);
                }
                let returned = project["id"]
                    .as_str()
                    .filter(|s| uuid(s))
                    .ok_or_else(|| invalid("Invalid Linear project ID"))?;
                if (returned != id && project["slugId"] != id)
                    || first_project.get_or_insert_with(|| returned.to_owned()) != returned
                {
                    return Err(invalid("Linear returned a different project"));
                }
            }
            if matches!(operation, Read::ProjectDetail { .. }) {
                return project_detail(project, org);
            }
            let page = match operation {
                Read::List { .. } => &data["customViews"],
                Read::Issues { .. } => &view["issues"],
                Read::Projects { .. } => &view["projects"],
                Read::ProjectCatalog { .. } => &data["projects"],
                Read::ProjectIssues { .. } => &project["issues"],
                Read::View { .. } | Read::ProjectDetail { .. } => unreachable!(),
            };
            let nodes = page["nodes"]
                .as_array()
                .filter(|nodes| nodes.len() <= first)
                .ok_or_else(|| invalid("Invalid Linear view page"))?;
            let more = page["pageInfo"]["hasNextPage"]
                .as_bool()
                .ok_or_else(|| invalid("Missing Linear page information"))?;
            for node in nodes {
                let key = node["id"]
                    .as_str()
                    .filter(|s| uuid(s))
                    .ok_or_else(|| invalid("Missing Linear item ID"))?;
                if !seen.insert(key.to_owned()) {
                    return Err(invalid("Linear repeated a view item"));
                }
                let mapped = match operation {
                    Read::List { .. } if node["modelName"] == model_name => {
                        map_view(node, org, model)?
                    }
                    Read::Issues { .. } | Read::ProjectIssues { .. } => map_issue(node, org)?,
                    Read::ProjectCatalog { summary: true, .. } => {
                        let mut project = map_project(node, org)?;
                        project.as_object_mut().unwrap().retain(|k, _| {
                            matches!(
                                k.as_str(),
                                "id" | "name" | "url" | "teams" | "workspaceId" | "workspaceName"
                            )
                        });
                        project
                    }
                    Read::Projects { .. } | Read::ProjectCatalog { .. } => map_project(node, org)?,
                    _ => return Err(invalid("Invalid Linear view model")),
                };
                bytes += mapped.to_string().len();
                if bytes > 3 * 1024 * 1024 {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                items.push(mapped);
            }
            if !more
                || matches!(operation, Read::List { .. } | Read::Projects { .. })
                || items.len() == limit
            {
                return Ok(json!({"items":items,"hasMore":more}));
            }
            let cursor = page["pageInfo"]["endCursor"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 2048)
                .ok_or_else(|| invalid("Invalid Linear view cursor"))?;
            if nodes.is_empty() || !cursors.insert(cursor.to_owned()) {
                return Err(invalid("Linear view pagination did not advance"));
            }
            after = json!(cursor);
        }
    }
}
fn public_identity(identity: &Value) -> Value {
    let org = &identity["organization"];
    let mut row = json!({"id":org["id"],"organizationId":org["id"],
        "organizationName":org["name"].as_str().unwrap_or(""),
        "displayName":identity["displayName"].as_str().unwrap_or(""),"email":null});
    if let Some(s) = org["urlKey"].as_str() {
        row["organizationUrlKey"] = s.into();
    }
    row
}
#[derive(Clone, Copy)]
pub enum Read<'a> {
    List {
        model: &'a str,
        limit: usize,
    },
    View {
        id: &'a str,
        model: &'a str,
    },
    Issues {
        id: &'a str,
        limit: usize,
    },
    Projects {
        id: &'a str,
        limit: usize,
    },
    ProjectCatalog {
        query: Option<&'a str>,
        limit: usize,
        summary: bool,
    },
    ProjectDetail {
        id: &'a str,
    },
    ProjectIssues {
        id: &'a str,
        limit: usize,
    },
}
fn fields(source: &Value, keys: &[&str]) -> Value {
    let mut row = json!({});
    for &k in keys {
        if let Some(value) = source
            .get(k)
            .filter(|v| v.is_string() || v.is_boolean() || v.is_number())
        {
            row[k] = value.clone();
        }
    }
    row
}
fn base(node: &Value, org: &Value, keys: &[&str]) -> io::Result<Value> {
    if node["id"].as_str().is_none_or(|id| !uuid(id)) {
        return Err(invalid("Invalid Linear item ID"));
    }
    let mut row = fields(node, keys);
    row["workspaceId"] = org["id"].clone();
    row["workspaceName"] = json!(org["name"].as_str().unwrap_or(""));
    Ok(row)
}
const MEMBER: &[&str] = &["id", "displayName", "avatarUrl"];
const TEAM: &[&str] = &["id", "key", "name"];
fn nested(row: &mut Value, node: &Value, key: &str, keys: &[&str]) {
    if node[key].is_object() {
        row[key] = fields(&node[key], keys);
    }
}
fn map_view(node: &Value, org: &Value, model: &str) -> io::Result<Value> {
    let mut row = base(
        node,
        org,
        &[
            "id",
            "name",
            "description",
            "icon",
            "shared",
            "color",
            "createdAt",
            "updatedAt",
        ],
    )?;
    if !row["name"].is_string() {
        return Err(invalid("Missing Linear view name"));
    }
    row["model"] = model.into();
    if let (Some(key), Some(slug)) = (org["urlKey"].as_str(), node["slugId"].as_str())
        && [key, slug].iter().all(|s| {
            !s.is_empty()
                && s.len() <= 256
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        row["url"] = format!("https://linear.app/{key}/view/{slug}").into();
    }
    nested(&mut row, node, "owner", MEMBER);
    nested(&mut row, node, "creator", MEMBER);
    nested(&mut row, node, "team", TEAM);
    Ok(row)
}
fn map_issue(node: &Value, org: &Value) -> io::Result<Value> {
    let mut row = base(
        node,
        org,
        &[
            "id",
            "identifier",
            "title",
            "branchName",
            "description",
            "url",
            "priority",
            "updatedAt",
            "estimate",
        ],
    )?;
    if ["identifier", "title", "url", "updatedAt"]
        .iter()
        .any(|k| !row[k].is_string())
        || !row["priority"].is_number()
    {
        return Err(invalid("Incomplete Linear issue"));
    }
    if row["estimate"].is_null() {
        row["estimate"] = Value::Null;
    }
    nested(&mut row, node, "assignee", MEMBER);
    row["state"] = fields(&node["state"], &["name", "type", "color"]);
    row["team"] = fields(&node["team"], TEAM);
    let labels = node["labels"]["nodes"]
        .as_array()
        .ok_or_else(|| invalid("Missing Linear issue labels"))?;
    row["labels"] = json!(
        labels
            .iter()
            .filter_map(|l| l["name"].as_str())
            .collect::<Vec<_>>()
    );
    let ids = if let Some(ids) = node["labelIds"].as_array() {
        ids.iter().filter_map(Value::as_str).collect::<Vec<_>>()
    } else {
        labels.iter().filter_map(|l| l["id"].as_str()).collect()
    };
    row["labelIds"] = json!(ids);
    Ok(row)
}
fn map_project(node: &Value, org: &Value) -> io::Result<Value> {
    let mut row = base(
        node,
        org,
        &[
            "id",
            "slugId",
            "name",
            "url",
            "color",
            "icon",
            "description",
            "content",
            "health",
            "priority",
            "priorityLabel",
            "startDate",
            "targetDate",
            "createdAt",
            "updatedAt",
            "completedAt",
            "canceledAt",
            "startedAt",
            "progress",
            "scope",
        ],
    )?;
    if !row["name"].is_string() {
        return Err(invalid("Missing Linear project name"));
    }
    nested(&mut row, node, "status", &["id", "name", "type", "color"]);
    nested(&mut row, node, "lead", MEMBER);
    for (field, keys) in [
        ("teams", TEAM),
        ("members", MEMBER),
        ("labels", &["id", "name", "color"][..]),
    ] {
        if let Some(nodes) = node[field]["nodes"].as_array() {
            row[field] = json!(nodes.iter().map(|n| fields(n, keys)).collect::<Vec<_>>());
        }
    }
    for (field, history) in [
        ("issueCount", "issueCountHistory"),
        ("completedIssueCount", "completedIssueCountHistory"),
    ] {
        if let Some(n) = node[history]
            .as_array()
            .and_then(|a| a.last())
            .filter(|v| v.is_number())
        {
            row[field] = n.clone();
        }
    }
    Ok(row)
}

fn project_detail(node: &Value, org: &Value) -> io::Result<Value> {
    let mut row = map_project(node, org)?;
    if let Some(nodes) = node["projectMilestones"]["nodes"].as_array() {
        row["milestones"] = json!(
            nodes
                .iter()
                .map(|v| fields(v, &["id", "name", "status", "targetDate", "progress"]))
                .collect::<Vec<_>>()
        );
    }
    if let Some(nodes) = node["externalLinks"]["nodes"].as_array() {
        let links: Vec<_> = nodes
            .iter()
            .filter_map(|v| {
                let url = v["url"].as_str().filter(|url| !url.is_empty())?;
                let title = v["label"].as_str().filter(|s| !s.is_empty()).unwrap_or(url);
                Some(json!({"id": v["id"].as_str()?, "title":title, "url":url, "type":"link"}))
            })
            .collect();
        row["resources"] = json!(links);
    }
    let update = &node["lastUpdate"];
    if update["id"].is_string() {
        let mut last = fields(
            update,
            &["id", "body", "health", "url", "createdAt", "updatedAt"],
        );
        nested(&mut last, update, "user", MEMBER);
        row["latestUpdate"] = last;
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Request, serve};
    const ORG: &str = "00000000-0000-4000-8000-000000000001";
    const VIEWER: &str = "00000000-0000-4000-8000-000000000002";
    const VIEW: &str = "00000000-0000-4000-8000-000000000003";
    const ITEM: &str = "00000000-0000-4000-8000-000000000004";
    fn viewer() -> Value {
        json!({"id":VIEWER,"organization":{"id":ORG,"name":"Test org","urlKey":"team"}})
    }
    fn fetch(operation: Read<'_>, data: Vec<Value>) -> (io::Result<Value>, Vec<Request>) {
        responses(data, |a, c| a.fetch(c, operation))
    }
    fn responses<T>(
        data: Vec<Value>,
        read: impl FnOnce(&Account, &Linear) -> io::Result<T>,
    ) -> (io::Result<T>, Vec<Request>) {
        serve(
            data.into_iter()
                .map(|d| (200, json!({"data":d}).to_string()))
                .collect(),
            |origin| {
                let mut client = Linear::new("fixture-only").unwrap();
                client.endpoint = format!("{origin}/graphql");
                let account = Account {
                    name: "qa".into(),
                    token_env: "UNUSED".into(),
                    registration: uuid::Uuid::new_v4(),
                    viewer: VIEWER.into(),
                    workspace: ORG.into(),
                    label: "Test org".into(),
                    identity: std::sync::Mutex::new(Value::Null),
                };
                read(&account, &client)
            },
        )
    }
    #[test]
    fn team_directory_checks_each_identity_and_team_and_orders_states_across_pages() {
        let page = |id, pos, more| {
            json!({"viewer":viewer(),"team":{"id":VIEW,"rows":{
            "nodes":[{"id":id,"name":"Open","color":"red","type":"started","position":pos,"private":"hidden"}],
            "pageInfo":{"hasNextPage":more,"endCursor":"second"}}}})
        };
        let first = page(ITEM, 1.5, true);
        let second = page(VIEWER, 1.0, false);
        let read = |a: &Account, c: &Linear| a.fetch_teams(c, TeamRead::States(VIEW));
        let (rows, requests) = responses(vec![first.clone(), second.clone()], read);
        let rows = rows.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], VIEWER);
        assert!(rows[0].get("private").is_none());
        assert_eq!(requests[1].payload["variables"]["after"], "second");
        let mut swapped = second.clone();
        swapped["viewer"]["organization"]["id"] = ITEM.into();
        assert_eq!(
            responses(vec![first.clone(), swapped], read)
                .0
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let mut swapped = second;
        swapped["team"]["id"] = ITEM.into();
        assert!(responses(vec![first, swapped], read).0.is_err());
    }
    #[test]
    fn mcp_issues_bind_cursor_to_workspace_and_send_only_typed_provider_filters() {
        let cursor = McpList::encode_cursor(ORG, "opaque").unwrap();
        assert!(McpList::parse(&json!({"cursor":cursor,"workspaceId":ITEM})).is_err());
        assert!(McpList::parse(&json!({"cursor":"raw"})).is_err());
        assert!(McpList::parse(&json!({"cursor":"bad","workspaceId":"all"})).is_err());
        assert!(
            McpList::parse(&json!({"cursor":"orca.linear.v1.not-json","workspaceId":ORG})).is_err()
        );
        assert!(McpList::parse(&json!({"priority":6})).is_err());
        let q=McpList::parse(&json!({"cursor":cursor,"team":"OPS","assignee":"me","project":"null","label":"api","state":"open","priority":2,
            "orderBy":"createdAt","includeArchived":true,"limit":1})).unwrap();
        assert_eq!(q.workspace.as_deref(), Some(ORG));
        let node = json!({"id":ITEM,"title":"QA","identifier":"OPS-2","url":"https://linear.test/a","priority":2,"updatedAt":"2026-03-01T12:00:00Z",
             "createdAt":"2026-01-01T12:00:00Z","description":"text","labels":{"nodes":[{"id":VIEW,"color":"blue","name":"API","secret":"private"}]},"cycle":{"id":VIEW,"name":"Q1"}});
        let page = json!({"viewer":viewer(),"rows":{"nodes":[node],"pageInfo":{"hasNextPage":true,"endCursor":"more"}}});
        let (result, req) = responses(vec![page], |a, c| a.fetch_issue_list(c, &q.query, 1, false));
        let vars = &req[0].payload["variables"];
        assert_eq!(
            vars["filter"]["team"],
            json!({"or":[{"name":{"eqIgnoreCase":"OPS"}},{"key":{"eqIgnoreCase":"OPS"}}]})
        );
        assert_eq!(vars["filter"]["assignee"], json!({"isMe":{"eq":true}}));
        assert_eq!(vars["filter"]["project"], json!({"null":true}));
        assert_eq!(vars["after"], "opaque");
        assert_eq!(vars["order"], "createdAt");
        assert_eq!(vars["archived"], true);
        let result = result.unwrap();
        assert_eq!(result["next"], "more");
        assert_eq!(result["items"][0]["priorityLabel"], "high");
        assert_eq!(result["items"][0]["cycle"]["name"], "Q1");
        assert_eq!(result["items"][0]["labels"][0]["color"], "blue");
        assert!(!result.to_string().contains("private"));
    }
    #[test]
    fn issue_list_filters_apply_before_paging_and_each_page_keeps_the_same_viewer() {
        let facets = json!({"stateIds":[VIEW,VIEW],"priorities":[2],"labelIds":[ITEM],"assignee":{"kind":"unassigned"}});
        let query = IssueList::new("assigned", None, Some(&facets)).unwrap();
        assert!(query.scoped);
        let page = |id, more| {
            let mut user = viewer();
            user["rows"] = json!({"nodes":[{"id":id,"identifier":"X-1","title":"x","priority":1,"url":"https://linear.test/x","updatedAt":"2026-03-02T12:00:00Z","labels":{"nodes":[]}}],
                "pageInfo":{"hasNextPage":more,"endCursor":"next"}});
            json!({"viewer":user})
        };
        let read = |a: &Account, c: &Linear| a.fetch_issue_list(c, &query, usize::MAX, true);
        let (result, req) = responses(vec![page(ITEM, true), page(ORG, false)], read);
        assert_eq!(result.unwrap()["items"].as_array().unwrap().len(), 2);
        assert_eq!(req[0].payload["operationName"], "AssignedIssueDirectory");
        assert_eq!(
            req[0].payload["variables"]["filter"],
            json!({"state":{"id":{"in":[VIEW]},"type":{"nin":["completed","canceled"]}},"priority":{"in":[2]},"labels":{"some":{"id":{"in":[ITEM]}}},"assignee":{"null":true}})
        );
        assert_eq!(req[1].payload["variables"]["after"], "next");
        let mut swapped = page(ORG, false);
        swapped["viewer"]["id"] = ITEM.into();
        assert_eq!(
            responses(vec![page(ITEM, true), swapped], read)
                .0
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(
            responses(vec![page(ITEM, true), page(ITEM, false)], read)
                .0
                .is_err()
        );
        assert!(IssueList::new("all", None, Some(&json!({"stateIds":[]}))).is_err());
        let mut invalid = facets;
        invalid["priorities"] = json!([5]);
        assert!(IssueList::new("open", None, Some(&invalid)).is_err());
    }
    #[test]
    fn issue_queries_pin_returned_ids_and_project_only_requested_fields() {
        let issue = json!({"id":ITEM,"identifier":"LAB-1","title":"Test","url":"https://linear.app/test","priority":2,"updatedAt":"2026-04-01T08:00:00Z",
            "labels":{"nodes":[]},"dueDate":"2026-04-02","description":"long detail","project":{"id":VIEW,"name":"Ship","private":"never"},
            "children":{"nodes":[{"id":ORG,"identifier":"LAB-2","title":"Child","url":"https://linear.app/child","private":"never"}]}});
        let get = |id| move |a: &Account, c: &Linear| a.fetch_issues(c, IssueRead::Show(id));
        let data = json!({"viewer":viewer(),"issue":issue});
        let (row, _) = responses(vec![data.clone()], get("lab-1"));
        let row = row.unwrap();
        assert_eq!(row["subIssues"][0]["title"], "Child");
        assert_eq!(row["project"]["name"], "Ship");
        assert!(!row.to_string().contains("never"));
        assert!(responses(vec![data], get("LAB-2")).0.is_err());
        let op = IssueRead::Search {
            term: "Ship",
            first: 2,
            agent: true,
        };
        let data = json!({"viewer":viewer(),"searchIssues":{"nodes":[issue],"totalCount":30}});
        let (page, req) = responses(vec![data.clone()], |a, c| a.fetch_issues(c, op));
        let value = page.unwrap();
        assert_eq!(
            req[0].payload["variables"],
            json!({"term":"Ship","first":2,"agent":true})
        );
        assert_eq!(value["total"], 30);
        let row = &value["items"][0];
        assert_eq!(row["priorityLabel"], "high");
        assert_eq!(row["workspace"]["id"], ORG);
        assert!(row.get("description").is_none() && row.get("subIssues").is_none());
        let mut wrong = data;
        wrong["viewer"]["id"] = ORG.into();
        assert_eq!(
            responses(vec![wrong], |a, c| a.fetch_issues(c, op))
                .0
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let mut rows = [
            json!({"id":1,"updatedAt":"2026-04-01T12:00:00+05:00"}),
            json!({"id":2,"updatedAt":"2026-04-01T08:00:00Z"}),
        ];
        newest_issues_first(&mut rows, "updatedAt");
        assert_eq!(rows[0]["id"], 2);
    }
    #[test]
    fn project_catalog_search_details_and_issue_pages_check_org_and_project() {
        let project = json!({"id":VIEW,"slugId":"ship","name":"Ship","private":"never",
            "projectMilestones":{"nodes":[{"id":ITEM,"name":"Milestone","private":"never"}]},
            "externalLinks":{"nodes":[{"id":ITEM,"url":"https://ruca.test","label":"Spec"},{"id":ORG}]},
            "lastUpdate":{"id":ITEM,"body":"Done","user":{"displayName":"Owner","email":"never"}}});
        let list = json!({"viewer":viewer(),"projects":{"nodes":[project],"pageInfo":{"hasNextPage":true,"endCursor":"two"}}});
        let op = Read::ProjectCatalog {
            query: Some("Ship"),
            summary: false,
            limit: 15,
        };
        let last =
            json!({"viewer":viewer(),"projects":{"nodes":[],"pageInfo":{"hasNextPage":false}}});
        let (result, req) = fetch(op, vec![list.clone(), last.clone()]);
        let row = &result.unwrap()["items"][0];
        assert_eq!(row["workspaceId"], ORG);
        assert!(row.get("milestones").is_none());
        assert_eq!(req[0].payload["operationName"], "SearchProjectCatalog");
        let compact = Read::ProjectCatalog {
            query: None,
            limit: usize::MAX,
            summary: true,
        };
        let mut first = list.clone();
        first["projects"]["nodes"][0]["description"] = "private project details".into();
        let (all, reqs) = fetch(compact, vec![first, last.clone()]);
        let row = &all.unwrap()["items"][0];
        assert_eq!(row["name"], "Ship");
        assert!(row.get("description").is_none());
        assert_eq!(
            reqs[1].payload["variables"],
            json!({"first":50,"after":"two","summary":true})
        );
        assert_eq!(
            req[1].payload["variables"],
            json!({"first":14,"term":"Ship","after":"two","summary":false})
        );
        let mut wrong = last;
        wrong["viewer"]["organization"]["id"] = ITEM.into();
        assert_eq!(
            fetch(op, vec![list, wrong]).0.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let show = Read::ProjectDetail { id: "ship" };
        let row = fetch(show, vec![json!({"viewer":viewer(),"project":project})])
            .0
            .unwrap();
        assert_eq!(row["milestones"][0]["name"], "Milestone");
        assert_eq!(
            row["resources"],
            json!([{"type":"link","title":"Spec","url":"https://ruca.test","id":ITEM}])
        );
        assert_eq!(row["latestUpdate"]["user"]["displayName"], "Owner");
        assert!(!row.to_string().contains("never"));
        assert_eq!(
            fetch(show, vec![json!({"viewer":viewer(),"project":null})])
                .0
                .unwrap(),
            Value::Null
        );
        let page = |pid, more| {
            json!({"viewer":viewer(),"project":{"id":pid,"slugId":"ship","issues":{
            "nodes":[{"id":ITEM,"identifier":"P-1","title":"One","url":"https://linear.test/P-1","updatedAt":"now","priority":0,"labels":{"nodes":[]}}],"pageInfo":{"hasNextPage":more,"endCursor":"two"}}}})
        };
        let issues = Read::ProjectIssues {
            id: "ship",
            limit: 80,
        };
        let (result, req) = fetch(issues, vec![page(VIEW, true), page(ORG, false)]);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("different project")
        );
        assert_eq!(req[0].payload["variables"]["first"], 50);
    }
    #[test]
    fn saved_view_reads_bind_every_page_to_the_account_and_project_only_public_fields() {
        let view = json!({"id":VIEW,"name":"Open work","slugId":"the-view","modelName":"Issue",
            "owner":{"id":VIEWER,"displayName":"Tester","email":"private"},"private":"omitted"});
        let list = json!({"viewer":viewer(),"customViews":{"nodes":[view],"pageInfo":{"hasNextPage":true}}});
        let (result, req) = fetch(
            Read::List {
                model: "issue",
                limit: 73,
            },
            vec![list],
        );
        let result = result.unwrap();
        assert_eq!(
            req[0].payload["variables"],
            json!({"filter":{"modelName":{"eq":"Issue"}},"first":50})
        );
        assert_eq!(
            result["items"][0]["url"],
            "https://linear.app/team/view/the-view"
        );
        assert_eq!(result["items"][0]["workspaceId"], ORG);
        assert_eq!(result["hasMore"], true);
        assert!(!result.to_string().contains("private"));
        let (result, _) = fetch(
            Read::View {
                id: VIEW,
                model: "project",
            },
            vec![json!({"viewer":viewer(),"customView":view})],
        );
        assert_eq!(result.unwrap(), Value::Null);
        let (result, _) = fetch(
            Read::View {
                id: VIEW,
                model: "issue",
            },
            vec![json!({"viewer":viewer(),"customView":null})],
        );
        assert_eq!(result.unwrap(), Value::Null);
        let (result, _) = fetch(
            Read::View {
                id: ITEM,
                model: "issue",
            },
            vec![json!({"viewer":viewer(),"customView":view})],
        );
        assert!(result.is_err());
    }
    #[test]
    fn issue_pages_verify_cursor_and_viewer_before_returning_any_results() {
        let issue = json!({"id":ITEM,"identifier":"QA-1","title":"Issue","updatedAt":"now","url":"https://linear.app/team/issue/QA-1",
            "priority":1,"state":{"name":"Open","type":"started","color":"red"},"team":{"id":ORG,"key":"QA","name":"QA"},
            "labels":{"nodes":[{"id":VIEW,"name":"label"}]}});
        let page = |viewer: Value, rows: Value, more: bool| json!({"viewer":viewer,"customView":{"id":VIEW,"modelName":"Issue","issues":{"nodes":rows,"pageInfo":{"hasNextPage":more,"endCursor":"next"}}}});
        let first = page(viewer(), json!([issue]), true);
        let (result, req) = fetch(
            Read::Issues {
                id: VIEW,
                limit: 216,
            },
            vec![first.clone(), page(viewer(), json!([]), false)],
        );
        let item = &result.unwrap()["items"][0];
        assert_eq!(item["labels"], json!(["label"]));
        assert_eq!(item["labelIds"], json!([VIEW]));
        assert_eq!(req[0].payload["variables"]["first"], 50);
        assert_eq!(req[1].payload["variables"]["after"], "next");
        let mut other = viewer();
        other["organization"]["id"] = ITEM.into();
        let (result, _) = fetch(
            Read::Issues {
                id: VIEW,
                limit: 216,
            },
            vec![first.clone(), page(other, json!([]), false)],
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        let (result, _) = fetch(
            Read::Issues {
                id: VIEW,
                limit: 216,
            },
            vec![first.clone(), first],
        );
        assert!(result.is_err());
        let project = json!({"id":ITEM,"name":"Project","issueCountHistory":[4,8],"members":{"nodes":[{"id":VIEWER,"displayName":"T","secret":"omitted"}]}});
        let (result, _) = fetch(
            Read::Projects { id: VIEW, limit: 1 },
            vec![
                json!({"viewer":viewer(),"customView":{"id":VIEW,"modelName":"Project","projects":{"nodes":[project],"pageInfo":{"hasNextPage":false}}}}),
            ],
        );
        let row = &result.unwrap()["items"][0];
        assert_eq!(row["issueCount"], 8);
        assert_eq!(row["members"][0]["displayName"], "T");
        assert!(!row.to_string().contains("secret"));
    }
}
