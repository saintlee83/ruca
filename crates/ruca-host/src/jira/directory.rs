use super::{BUSY, DENIED, Fault, Grant, INVALID, UNAVAILABLE, Value, get, get_status, json};
use ruca_workspace::jira::favourite_filter_list;
use std::collections::BTreeSet;
use tokio::time::{Duration, Instant, timeout_at};

#[derive(clap::Args, Default, Clone)]
pub(crate) struct SiteReads {
    /// Share one exact image up to 2 MiB on a separately approved issue.
    #[arg(long,requires="share_jira_issue",num_args=2,value_names=["ISSUE_KEY","ATTACHMENT_ID"],action=clap::ArgAction::Append)]
    pub(super) share_jira_image: Vec<String>,
    /// Read the selected Jira account's favourite filters, including their JQL.
    #[arg(long, requires = "share_jira_site")]
    pub(super) share_jira_favourites: bool,
    /// Read Jira member display names, IDs and any visible account emails.
    #[arg(long, requires = "share_jira_site")]
    pub(super) share_jira_users: bool,
    /// Share create fields, issue types and board columns of one Jira project. May be repeated.
    #[arg(long, requires = "share_jira_site", value_name = "KEY=ID", value_parser = super::project::parse_grant)]
    pub(super) share_jira_project_metadata: Vec<(String, String)>,
    /// Share connection status and live identity checks for this exact Jira account ID.
    #[arg(long, requires = "share_jira_site", value_name = "ACCOUNT_ID", value_parser = super::connection::account_id)]
    pub(super) share_jira_connection: Option<String>,
    /// Read the Jira project catalog and available issue priorities.
    #[arg(long, requires = "share_jira_site")]
    pub(super) share_jira_projects: bool,
    /// Allow posting a comment as this Jira account to the exact issue key and numeric ID.
    #[arg(long, requires="share_jira_site", num_args=2, value_names=["ACCOUNT_ID", "ISSUE_KEY=ID"], action=clap::ArgAction::Append)]
    pub(super) allow_jira_comment: Vec<String>,
    /// Allow creating issues of one type in an approved project as this Jira viewer.
    #[arg(long, requires="share_jira_site", num_args=3, value_names=["ACCOUNT_ID","PROJECT_KEY=ID","ISSUE_TYPE_ID"], action=clap::ArgAction::Append)]
    pub(super) create_jira_issue: Vec<String>,
    /// Permit editing the title, labels and priority of exactly this issue.
    #[arg(long, requires="share_jira_site", num_args=2, value_names=["ACCOUNT_ID","ISSUE_KEY=ID"], action=clap::ArgAction::Append)]
    pub(super) edit_jira_fields: Vec<String>,
    /// Allow assigning or unassigning this one issue as the named Jira viewer.
    #[arg(long, requires="share_jira_site", num_args=2, value_names=["ACCOUNT_ID","ISSUE_KEY=ID"], action=clap::ArgAction::Append)]
    pub(super) assign_jira_issue: Vec<String>,
    /// Permit one transition and destination status, optionally with named transition-screen fields.
    #[arg(long, requires="share_jira_site", num_args=3, value_names=["ACCOUNT_ID","ISSUE_KEY=ID","TRANSITION_ID=STATUS_ID[:FIELD,...]"], action=clap::ArgAction::Append)]
    pub(super) transition_jira_issue: Vec<String>,
}
impl SiteReads {
    pub(super) fn enabled(&self) -> bool {
        self.share_jira_favourites
            || self.share_jira_users
            || self.share_jira_projects
            || self.share_jira_connection.is_some()
            || !self.share_jira_project_metadata.is_empty()
            || !self.allow_jira_comment.is_empty()
            || !self.create_jira_issue.is_empty()
            || !self.edit_jira_fields.is_empty()
            || !self.assign_jira_issue.is_empty()
            || !self.transition_jira_issue.is_empty()
    }
}

impl Grant {
    pub(crate) async fn site_read(&self, method: &str, params: Value) -> Result<Value, Fault> {
        let keys: &[&str] = match method {
            "jira.listFavouriteFilters" if self.reads.share_jira_favourites => &["siteId"],
            "jira.searchUsers" if self.reads.share_jira_users => &["query", "siteId"],
            "jira.listAssignableUsers" if self.reads.share_jira_users => {
                &["key", "query", "siteId", "strict"]
            }
            "jira.listProjects" | "jira.listPriorities" if self.reads.share_jira_projects => {
                &["siteId", "strict"]
            }
            _ => return Err(DENIED),
        };
        let favourites = method == "jira.listFavouriteFilters";
        let projects = method == "jira.listProjects";
        if !(params.is_null()
            || params
                .as_object()
                .is_some_and(|p| p.keys().all(|k| keys.contains(&k.as_str()))))
        {
            return Err(INVALID);
        }
        let selected = params
            .get("siteId")
            .map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 128)
                    .ok_or(INVALID)
            })
            .transpose()?;
        if favourites && selected.is_none() {
            return Err(INVALID);
        }
        if selected.is_some_and(|s| {
            s != self.site && Some(s) != self.cloud.as_deref() && !(projects && s == "all")
        }) {
            return Err(DENIED);
        }
        let strict = params
            .get("strict")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false)
            || favourites;
        let query = params
            .get("query")
            .map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
                    .ok_or(INVALID)
            })
            .transpose()?
            .unwrap_or("");
        let _slot = self.capacity.try_acquire().map_err(|_| BUSY)?;
        let deadline = Instant::now() + Duration::from_secs(if favourites { 25 } else { 90 });
        match method {
            "jira.listProjects" => self.projects(strict, deadline).await,
            "jira.listFavouriteFilters" => {
                let data = self
                    .directory_page("filter/favourite", &[("expand", "jql")], true, deadline)
                    .await?;
                favourite_filter_list(&data, selected.ok_or(INVALID)?).map_err(|_| UNAVAILABLE)
            }
            "jira.listPriorities" => {
                let data = self
                    .directory_page("priority", &[], strict, deadline)
                    .await?;
                let rows = data
                    .as_array()
                    .ok_or(UNAVAILABLE)?
                    .iter()
                    .filter_map(priority)
                    .collect();
                super::issue_reads::bounded(Value::Array(rows))
            }
            _ => {
                let mut args = vec![("maxResults", "50")];
                let query_key = if self.is_server() {
                    "username"
                } else {
                    "query"
                };
                let key;
                let route = if method == "jira.listAssignableUsers" {
                    let raw = params["key"].as_str().ok_or(INVALID)?;
                    let (approved, template) = self.issue(raw, selected)?;
                    key = approved;
                    let mut request = template.try_clone().ok_or(UNAVAILABLE)?;
                    request
                        .url_mut()
                        .query_pairs_mut()
                        .append_pair("fields", "key");
                    let actual = get(&self.client, request).await?;
                    if actual["key"] != key {
                        return Err(DENIED);
                    }
                    args.push(("issueKey", &key));
                    if !query.is_empty() {
                        args.push((query_key, query));
                    }
                    "user/assignable/search"
                } else {
                    let filter = if self.is_server() && query.is_empty() {
                        "."
                    } else {
                        query
                    };
                    args.push((query_key, filter));
                    "user/search"
                };
                let data = self.directory_page(route, &args, strict, deadline).await?;
                let nodes = data
                    .as_array()
                    .filter(|a| a.len() <= 50)
                    .ok_or(UNAVAILABLE)?;
                super::issue_reads::bounded(Value::Array(
                    nodes
                        .iter()
                        .filter_map(|r| user(r, self.is_server()))
                        .collect(),
                ))
            }
        }
    }

    pub(super) async fn directory_page(
        &self,
        route: &str,
        args: &[(&str, &str)],
        strict: bool,
        deadline: Instant,
    ) -> Result<Value, Fault> {
        let mut request = self.site_request.try_clone().ok_or(UNAVAILABLE)?;
        let url = request.url_mut();
        *url = ruca_workspace::jira::rest_url(url.as_str(), route).map_err(|_| UNAVAILABLE)?;
        if !args.is_empty() {
            url.query_pairs_mut().extend_pairs(args);
        }
        match timeout_at(deadline, get_status(&self.client, request))
            .await
            .map_err(|_| UNAVAILABLE)??
        {
            Ok(value) => Ok(value),
            Err(401) => Err(UNAVAILABLE),
            Err(_) if !strict => Ok(json!([])),
            Err(_) => Err(UNAVAILABLE),
        }
    }

    async fn projects(&self, strict: bool, deadline: Instant) -> Result<Value, Fault> {
        let mut rows = Vec::new();
        let mut ids = BTreeSet::new();
        let mut start = 0_u64;
        let mut bytes = 0;
        let site_id = self.cloud.as_deref().unwrap_or(&self.site);
        let server = self.is_server();
        for _ in 0..100 {
            let page = if server {
                self.directory_page("project", &[], strict, deadline)
                    .await?
            } else {
                self.directory_page(
                    "project/search",
                    &[("maxResults", "100"), ("startAt", &start.to_string())],
                    strict,
                    deadline,
                )
                .await?
            };
            if !strict && page == json!([]) {
                return Ok(page);
            }
            let nodes = if server {
                page.as_array()
            } else {
                page["values"].as_array()
            }
            .filter(|a| a.len() <= if server { 10_000 } else { 100 })
            .ok_or(UNAVAILABLE)?;
            if page["startAt"].as_u64().is_some_and(|n| n != start) {
                return Err(UNAVAILABLE);
            }
            for node in nodes {
                let id = node["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(UNAVAILABLE)?;
                if !ids.insert(id.to_owned()) {
                    return Err(UNAVAILABLE);
                }
                let key = node["key"].as_str().ok_or(UNAVAILABLE)?;
                let row = json!({"id":id,"key":key,"name":node["name"].as_str().unwrap_or(key),"siteId":site_id,"siteName":self.site.trim_start_matches("https://")});
                bytes += row.to_string().len() + 1;
                if bytes >= 3 * 1024 * 1024 {
                    return Err(("too_large", "Jira projects exceed reply limit"));
                }
                rows.push(row);
            }
            let next = start + nodes.len() as u64;
            if server
                || page["isLast"].as_bool().unwrap_or_else(|| {
                    page["total"]
                        .as_u64()
                        .map_or(nodes.len() < 100, |total| next >= total)
                })
            {
                rows.sort_by_cached_key(|row| {
                    row["name"].as_str().unwrap_or_default().to_lowercase()
                });
                return Ok(rows.into());
            }
            if nodes.is_empty() {
                return Err(UNAVAILABLE);
            }
            start = next;
        }
        Err(("too_large", "Jira project directory exceeds 100 pages"))
    }
}

pub(super) fn user(raw: &Value, server: bool) -> Option<Value> {
    let id = if server {
        raw["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(raw["key"].as_str())
    } else {
        raw["accountId"].as_str()
    }
    .filter(|s| !s.is_empty())?;
    let mut out =
        json!({"accountId":id,"displayName":raw["displayName"].as_str().unwrap_or("Unknown")});
    if let Some(mail) = raw["emailAddress"].as_str() {
        out["email"] = mail.into();
    }
    if let Some(url) = ["48x48", "32x32", "24x24"]
        .iter()
        .find_map(|key| raw["avatarUrls"][key].as_str().filter(|s| !s.is_empty()))
    {
        out["avatarUrl"] = url.into();
    }
    Some(out)
}
fn priority(raw: &Value) -> Option<Value> {
    let id = raw["id"].as_str().filter(|s| !s.is_empty())?;
    let mut out = json!({"id":id,"name":raw["name"].as_str().unwrap_or("Priority")});
    if let Some(url) = raw["iconUrl"].as_str().filter(|s| !s.is_empty()) {
        out["iconUrl"] = url.into();
    }
    Some(out)
}
