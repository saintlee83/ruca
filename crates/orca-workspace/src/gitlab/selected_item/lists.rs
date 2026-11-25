//! The task-page projections paginate issues and merge requests independently.
use super::{Binding, GitLab, Resource, Value, invalid, io, json};
use crate::gitlab::{HttpFailure, Page};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Issues,
    MergeRequests,
    WorkItems,
}
pub struct ListQuery {
    kind: ListKind,
    state: String,
    page: Page,
    query: Option<String>,
    involvement: Option<String>,
    assigned: bool,
}
const MAX_ID: u64 = 9_007_199_254_740_991;

impl ListKind {
    pub fn query(self, params: &Value) -> io::Result<ListQuery> {
        let fields = params
            .as_object()
            .ok_or_else(|| invalid("Expected GitLab list options"))?;
        let common = ["repo", "state", "page"];
        let specific: &[&str] = match self {
            Self::Issues => &["limit", "assignee"],
            Self::MergeRequests => &["perPage", "query", "involvement"],
            Self::WorkItems => &["perPage", "query"],
        };
        if fields
            .keys()
            .any(|k| !common.contains(&k.as_str()) && !specific.contains(&k.as_str()))
        {
            return Err(invalid("Unexpected GitLab list option"));
        }
        let integer = |name: &str, fallback: u32, max: u32| -> io::Result<u32> {
            match fields.get(name) {
                None => Ok(fallback),
                Some(n) => n
                    .as_f64()
                    .filter(|n| n.is_finite())
                    .map(|n| n.trunc().clamp(1., f64::from(max)) as u32)
                    .ok_or_else(|| invalid("Expected a numeric GitLab page or size")),
            }
        };
        let text = |key: &str| {
            fields
                .get(key)
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| invalid("Expected a GitLab text filter"))
                })
                .transpose()
        };
        let state = match params["state"].as_str() {
            Some("closed") => "closed",
            Some("all") => "all",
            Some("merged") if self != Self::Issues => "merged",
            _ if self == Self::Issues
                || !fields.contains_key("state")
                || params["state"] == "opened" =>
            {
                "opened"
            }
            _ => return Err(invalid("Invalid GitLab listing state")),
        };
        let involvement = text("involvement")?;
        if involvement.is_some_and(|s| !matches!(s, "authored" | "reviewing")) {
            return Err(invalid("Invalid GitLab involvement filter"));
        }
        let query = text("query")?
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 2048);
        Ok(ListQuery {
            kind: self,
            state: state.to_owned(),
            page: Page {
                page: integer("page", 1, 10_000)?,
                limit: integer(
                    if self == Self::Issues {
                        "limit"
                    } else {
                        "perPage"
                    },
                    20,
                    100,
                )?,
            },
            query: query.map(str::to_owned),
            involvement: involvement.map(str::to_owned),
            assigned: text("assignee")? == Some("@me"),
        })
    }
}

impl Binding {
    pub fn list_items(&self, id: u64, repo_id: &str, query: &ListQuery) -> io::Result<Value> {
        self.0.api.list_selected(id, repo_id, query)
    }
}

impl GitLab {
    pub fn owner_list_items(&mut self, repo_id: &str, query: &ListQuery) -> io::Result<Value> {
        let id = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&id.to_string());
        self.list_selected(id, repo_id, query)
    }
    fn list_selected(&self, id: u64, repo_id: &str, query: &ListQuery) -> io::Result<Value> {
        if self.project_id()? != id {
            return Err(invalid("Selected GitLab project changed"));
        }
        let mut page = if query.kind == ListKind::Issues {
            self.list_page(id, repo_id, query, Resource::Issue)
        } else {
            self.list_page(id, repo_id, query, Resource::MergeRequest)
        }
        .unwrap_or_else(PageResult::failure);
        if query.kind == ListKind::WorkItems && query.state != "merged" {
            let issues = self
                .list_page(id, repo_id, query, Resource::Issue)
                .unwrap_or_else(PageResult::failure);
            page.items.extend(issues.items);
            page.items
                .sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
            page.error = page.error.or(issues.error);
        }
        if self.project_id()? != id {
            return Err(invalid("Selected GitLab project changed"));
        }
        let mut result = json!({"items":page.items,"totalPages":page.pages});
        if query.kind != ListKind::Issues {
            result["totalCount"] = page.count.into();
            result["page"] = query.page.page.into();
            result["perPage"] = query.page.limit.into();
        }
        if let Some(e) = page.error {
            result["error"] = e;
        }
        if serde_json::to_vec(&result)?.len() > 800 * 1024 {
            return Err(invalid("GitLab list exceeds the response limit"));
        }
        Ok(result)
    }
    fn list_page(
        &self,
        id: u64,
        repo_id: &str,
        query: &ListQuery,
        resource: Resource,
    ) -> io::Result<PageResult> {
        let mut url = self.url(&[resource.segment()]);
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("order_by", "updated_at")
                .append_pair("sort", "desc");
            if query.state != "all" {
                q.append_pair("state", &query.state);
            }
            if resource == Resource::MergeRequest {
                q.append_pair("with_merge_status_recheck", "false");
                if let Some(involvement) = &query.involvement {
                    let viewer = self.test_connection()?["id"]
                        .as_u64()
                        .filter(|n| (1..=MAX_ID).contains(n))
                        .ok_or_else(|| invalid("Invalid GitLab viewer"))?;
                    q.append_pair(
                        if involvement == "authored" {
                            "author_id"
                        } else {
                            "reviewer_id"
                        },
                        &viewer.to_string(),
                    );
                }
            } else if query.assigned {
                q.append_pair("scope", "assigned_to_me");
            }
            if let Some(search) = &query.query {
                let iid = search
                    .strip_prefix('#')
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
                if let (Resource::Issue, Some(iid)) = (resource, iid) {
                    q.append_pair("iids[]", iid);
                } else {
                    q.append_pair("search", search);
                }
            }
        }
        let response = self.page(url, query.page)?;
        let raw = response["items"]
            .as_array()
            .ok_or_else(|| invalid("Expected GitLab list"))?;
        if raw.len() > query.page.limit as usize {
            return Err(invalid("GitLab page exceeds requested size"));
        }
        let mut items = Vec::with_capacity(raw.len());
        let mut iids = BTreeMap::new();
        let mut ids = BTreeMap::new();
        for v in raw {
            let iid = valid_id(&v["iid"])?;
            let gid = valid_id(&v["id"])?;
            let mut card = self.card(v, id, resource, iid)?;
            match (iids.insert(iid, gid), ids.insert(gid, iid)) {
                (None, None) => (),
                (Some(g), Some(i)) if g == gid && i == iid => continue,
                _ => return Err(invalid("GitLab returned conflicting item identities")),
            }
            if query.kind == ListKind::Issues {
                card["id"] = format!("gitlab-issue-{repo_id}-{iid}").into();
                card["repoId"] = repo_id.into();
                card.as_object_mut().unwrap().remove("projectRef");
            }
            items.push(card);
        }
        let count = response["totalCount"].as_u64().filter(|n| *n <= MAX_ID);
        let pages = response["totalPages"]
            .as_u64()
            .filter(|n| (1..=MAX_ID).contains(n))
            .or_else(|| count.map(|n| n.div_ceil(u64::from(query.page.limit)).max(1)))
            .unwrap_or(
                u64::from(query.page.page) + u64::from(raw.len() == query.page.limit as usize),
            );
        Ok(PageResult {
            items,
            count: count.unwrap_or(0),
            pages,
            error: None,
        })
    }
}
fn valid_id(v: &Value) -> io::Result<u64> {
    v.as_u64()
        .filter(|n| (1..=MAX_ID).contains(n))
        .ok_or_else(|| invalid("Invalid GitLab item identity"))
}
struct PageResult {
    items: Vec<Value>,
    count: u64,
    pages: u64,
    error: Option<Value>,
}
impl PageResult {
    fn failure(e: io::Error) -> Self {
        let source = e.get_ref();
        let http = source
            .and_then(|v| v.downcast_ref::<HttpFailure>())
            .map(|v| v.0);
        let network = source
            .and_then(|v| v.downcast_ref::<reqwest::Error>())
            .is_some_and(|e| e.is_timeout() || e.is_connect());
        let (kind, msg) = match http {
            Some(401 | 403) => (
                "permission_denied",
                "You don't have permission to read this GitLab project with the selected account.",
            ),
            Some(404) => ("not_found", "Project not found."),
            Some(400 | 422) => ("validation_error", "GitLab rejected the list request."),
            Some(429) => (
                "rate_limited",
                "GitLab rate limit hit. Try again in a few minutes.",
            ),
            _ if network => ("network_error", "Network error — check your connection."),
            _ => (
                "unknown",
                "Failed to load GitLab items for the selected project.",
            ),
        };
        Self {
            items: vec![],
            count: 0,
            pages: 0,
            error: Some(json!({"type":kind,"message":msg})),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_limits_and_filters_follow_the_selected_list() {
        let q = ListKind::Issues
            .query(&json!({"state":"merged","limit":1000,"page":0.8,"assignee":"another-login"}))
            .unwrap();
        assert_eq!(
            (q.state.as_str(), q.page.limit, q.page.page, q.assigned),
            ("opened", 100, 1, false)
        );
        assert!(ListKind::Issues.query(&json!({"query":"wide"})).is_err());
        assert!(
            ListKind::WorkItems
                .query(&json!({"involvement":"reviewing"}))
                .is_err()
        );
        let q = ListKind::MergeRequests
            .query(&json!({"page":10001,"perPage":2.9,"query":" #42 ","involvement":"authored"}))
            .unwrap();
        assert_eq!(
            (q.page.page, q.page.limit, q.query.as_deref()),
            (10000, 2, Some("#42"))
        );
        assert_eq!(q.involvement.as_deref(), Some("authored"));
        assert!(
            ListKind::MergeRequests
                .query(&json!({"perPage":"2"}))
                .is_err()
        );
    }
}
