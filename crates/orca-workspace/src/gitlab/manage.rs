//! Project field edits, account catalogs and jobs for the selected GitLab project.
use super::*;
use std::{collections::BTreeSet, io::Read};

#[derive(Default)]
pub struct Edit {
    pub title: Option<String>,
    pub description: Option<String>,
    pub close: Option<bool>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub assignees: Option<Vec<u64>>,
    pub reviewers: Option<Vec<u64>>,
    pub add_assignees: Vec<String>,
    pub remove_assignees: Vec<String>,
    pub ready_for_review: bool,
}
fn ids(values: &[u64]) -> io::Result<BTreeSet<u64>> {
    let set: BTreeSet<_> = values.iter().copied().collect();
    if set.contains(&0) || set.len() != values.len() || set.len() > 100 {
        return Err(invalid(
            "Provide up to 100 distinct positive GitLab user IDs",
        ));
    }
    Ok(set)
}
pub(super) fn labels(values: &[String]) -> io::Result<BTreeSet<&str>> {
    let set: BTreeSet<_> = values.iter().map(String::as_str).collect();
    if set.len() != values.len()
        || set.len() > 100
        || set.iter().any(|s| {
            s.is_empty()
                || s.trim() != *s
                || s.len() > 255
                || s.contains(',')
                || s.chars().any(char::is_control)
        })
    {
        return Err(invalid(
            "Use distinct nonempty GitLab label names without commas or controls",
        ));
    }
    Ok(set)
}
fn uncertain(err: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "GitLab mutation was not confirmed. Inspect the remote state before retrying. {err}"
    ))
}
impl GitLab {
    pub fn edit(&self, r: Resource, selector: &str, input: &Edit) -> io::Result<Value> {
        let iid = self.iid(r, selector)?;
        let mut payload = json!({});
        if let Some(s) = &input.title {
            if s.trim().is_empty() || s.chars().count() > 255 || s.chars().any(char::is_control) {
                return Err(invalid(
                    "Use a nonempty single-line title of at most 255 characters",
                ));
            }
            payload["title"] = s.trim().into();
        }
        if let Some(s) = &input.description {
            body(s, true)?;
            payload["description"] = s.as_str().into();
        }
        if let Some(close) = input.close {
            payload["state_event"] = if close { "close" } else { "reopen" }.into();
        }
        let add = labels(&input.add_labels)?;
        let remove = labels(&input.remove_labels)?;
        if !add.is_disjoint(&remove) {
            return Err(invalid("Cannot add and remove the same label"));
        }
        if !add.is_empty() {
            payload["add_labels"] = input.add_labels.join(",").into();
        }
        if !remove.is_empty() {
            payload["remove_labels"] = input.remove_labels.join(",").into();
        }
        if r == Resource::Issue && input.reviewers.is_some() {
            return Err(invalid("Reviewers apply to merge requests"));
        }
        for (field, values) in [
            ("assignee_ids", &input.assignees),
            ("reviewer_ids", &input.reviewers),
        ] {
            if let Some(v) = values {
                ids(v)?;
                payload[field] = json!(v);
            }
        }
        let add_users = super::field_updates::usernames(&input.add_assignees)?;
        let remove_users = super::field_updates::usernames(&input.remove_assignees)?;
        let change_users = !add_users.is_empty() || !remove_users.is_empty();
        if change_users
            && (r != Resource::Issue
                || input.assignees.is_some()
                || !add_users.is_disjoint(&remove_users))
        {
            return Err(invalid(
                "Use distinct issue assignee additions and removals separately from whole-list replacement",
            ));
        }
        if input.ready_for_review && r != Resource::MergeRequest {
            return Err(invalid(
                "Only a merge request can be marked ready for review",
            ));
        }
        if input.ready_for_review
            && input.title.as_ref().is_some_and(|title| {
                let title = title.trim().to_ascii_lowercase();
                ["draft:", "[draft]", "(draft)"]
                    .iter()
                    .any(|prefix| title.starts_with(prefix))
            })
        {
            return Err(invalid("Choose a ready title without a draft prefix"));
        }
        let fields = !payload.as_object().unwrap().is_empty();
        if !fields && !change_users && !input.ready_for_review {
            return Err(invalid("Select at least one GitLab field to update"));
        }
        let path = [r.segment(), &iid.to_string()];
        if fields {
            let v = self
                .object(Method::PUT, &path, Some(payload))
                .map_err(uncertain)?;
            Self::verify_fields(&v, iid, input, &add, &remove)?;
            if !change_users && !input.ready_for_review {
                return Ok(v);
            }
        }
        if !remove_users.is_empty() {
            self.change_usernames(iid, "REMOVE", &remove_users)
                .map_err(|e| uncertain(format!("Issue assignee removal: {e}")))?;
        }
        if !add_users.is_empty() {
            self.change_usernames(iid, "APPEND", &add_users)
                .map_err(|e| uncertain(format!("Issue assignee addition: {e}")))?;
        }
        if input.ready_for_review {
            self.mark_ready(iid)
                .map_err(|e| uncertain(format!("Merge request readiness: {e}")))?;
        }
        let v = self
            .object(Method::GET, &path, None)
            .map_err(|e| uncertain(format!("Final issue or merge request lookup: {e}")))?;
        Self::verify_fields(&v, iid, input, &add, &remove)?;
        if change_users {
            let actual = v["assignees"]
                .as_array()
                .and_then(|users| {
                    users
                        .iter()
                        .map(|u| u["username"].as_str().map(str::to_ascii_lowercase))
                        .collect::<Option<BTreeSet<_>>>()
                })
                .ok_or_else(|| uncertain("GitLab omitted the issue's current assignees"))?;
            if !add_users.is_subset(&actual) || !remove_users.is_disjoint(&actual) {
                return Err(uncertain(
                    "GitLab did not return the requested assignment changes",
                ));
            }
        }
        if input.ready_for_review && v["draft"].as_bool() != Some(false) {
            return Err(uncertain(
                "GitLab did not confirm the merge request is ready",
            ));
        }
        Ok(v)
    }

    fn verify_fields(
        v: &Value,
        iid: u64,
        input: &Edit,
        add: &BTreeSet<&str>,
        remove: &BTreeSet<&str>,
    ) -> io::Result<()> {
        let mismatch = || uncertain("GitLab did not return the requested fields for this IID");
        if v["iid"].as_u64() != Some(iid)
            || input
                .title
                .as_ref()
                .is_some_and(|s| v["title"].as_str() != Some(s.trim()))
            || input.description.as_ref().is_some_and(|s| {
                v["description"].as_str() != Some(s)
                    && !(s.is_empty() && v.get("description") == Some(&Value::Null))
            })
            || input
                .close
                .is_some_and(|c| v["state"] != if c { "closed" } else { "opened" })
        {
            return Err(mismatch());
        }
        if !add.is_empty() || !remove.is_empty() {
            let actual = v["labels"]
                .as_array()
                .and_then(|a| a.iter().map(Value::as_str).collect::<Option<BTreeSet<_>>>())
                .ok_or_else(mismatch)?;
            if !add.is_subset(&actual) || !remove.is_disjoint(&actual) {
                return Err(mismatch());
            }
        }
        for (field, expected) in [
            ("assignees", &input.assignees),
            ("reviewers", &input.reviewers),
        ] {
            if let Some(want) = expected {
                let actual = v[field]
                    .as_array()
                    .and_then(|a| {
                        a.iter()
                            .map(|v| v["id"].as_u64())
                            .collect::<Option<BTreeSet<_>>>()
                    })
                    .ok_or_else(mismatch)?;
                if actual != ids(want)? {
                    return Err(mismatch());
                }
            }
        }
        Ok(())
    }
    pub fn labels(&self, page: Page) -> io::Result<Value> {
        self.page(self.url(&["labels"]), page)
    }
    pub fn assignable_users(&self, page: Page) -> io::Result<Value> {
        let mut result = self.page(self.url(&["users"]), page)?;
        for user in result["items"]
            .as_array_mut()
            .ok_or_else(|| invalid("Invalid GitLab users page"))?
        {
            let id = user["id"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("Missing GitLab user ID"))?;
            let username = user["username"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| invalid("Missing GitLab username"))?;
            *user = json!({"id":id,"username":username,"name":user["name"],"avatarUrl":user["avatar_url"].as_str().unwrap_or(""),"state":user["state"]});
        }
        Ok(result)
    }
    pub fn label_names(&self) -> io::Result<Value> {
        let mut names = Vec::new();
        for label in self.catalog_pages(Self::labels)? {
            let name = label["name"]
                .as_str()
                .ok_or_else(|| invalid("GitLab label has no name"))?;
            names.push(Value::String(name.to_owned()));
        }
        Ok(Value::Array(names))
    }

    pub fn all_assignable_users(&self) -> io::Result<Value> {
        Ok(Value::Array(self.catalog_pages(Self::assignable_users)?))
    }

    fn catalog_pages(&self, fetch: fn(&Self, Page) -> io::Result<Value>) -> io::Result<Vec<Value>> {
        let mut page = 1;
        let mut all = Vec::new();
        for _ in 0..100 {
            let result = fetch(self, Page { page, limit: 100 })?;
            let next = result["nextPage"].as_u64();
            let Value::Object(mut object) = result else {
                return Err(invalid("Invalid GitLab catalog response"));
            };
            let Some(Value::Array(mut items)) = object.remove("items") else {
                return Err(invalid("Missing GitLab catalog entries"));
            };
            if items.len() > 100 {
                return Err(invalid("GitLab exceeded the requested page size"));
            }
            all.append(&mut items);
            let Some(next) = next else {
                return Ok(all);
            };
            page = next
                .try_into()
                .map_err(|_| invalid("GitLab returned an invalid page number"))?;
        }
        Err(invalid(
            "GitLab catalog exceeds 100 pages. Read individual pages instead",
        ))
    }

    pub fn members(&self, page: Page) -> io::Result<Value> {
        self.page(self.url(&["members", "all"]), page)
    }
    fn account_url(&self, resource: &str) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut().unwrap().pop().pop().push(resource);
        url
    }
    /// Account-wide like GitLab's own To-Do List; worktree selects the credential.
    pub fn todos(&self, done: bool, page: Page) -> io::Result<Value> {
        let mut url = self.account_url("todos");
        url.query_pairs_mut()
            .append_pair("state", if done { "done" } else { "pending" });
        self.page(url, page)
    }
    pub fn test_connection(&self) -> io::Result<Value> {
        if self.token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Configure a token for the selected GitLab account",
            ));
        }
        let v: Value = api::read_json(self.send(Method::GET, self.account_url("user"), None)?)?;
        if v["id"].as_u64().is_none_or(|n| n == 0)
            || v["username"].as_str().is_none_or(str::is_empty)
        {
            return Err(invalid("GitLab did not identify the authenticated user"));
        }
        Ok(
            json!({"authenticated":true,"id":v["id"],"username":v["username"],"project":self.project}),
        )
    }
    pub fn rate_limit(&self) -> io::Result<Value> {
        let response = self.request(Method::GET, self.account_url("user"), None)?;
        Self::quota_snapshot(&self.instance, response)
    }

    /// The quota belongs to the selected account's instance and can be read outside a Git repository.
    pub fn account_rate_limit(path: &Path, host: Option<&str>) -> io::Result<Value> {
        let (instance, token) = super::instance::credentials(path, host)?;
        let mut request = api::client()?
            .get(instance.join("api/v4/user").map_err(io::Error::other)?)
            .header(ACCEPT, "application/json");
        if let Some(token) = token {
            request = request.header("PRIVATE-TOKEN", token);
        }
        let response = request.send().map_err(io::Error::other)?;
        Self::quota_snapshot(&instance, response)
    }

    fn quota_snapshot(instance: &Url, response: Response) -> io::Result<Value> {
        if !response.status().is_success()
            && response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS
        {
            return Err(io::Error::other(format!(
                "GitLab returned HTTP {}",
                response.status().as_u16()
            )));
        }
        let header = |name: &str| -> Option<u64> {
            response
                .headers()
                .get(name)
                .or_else(|| response.headers().get(format!("x-{name}")))?
                .to_str()
                .ok()?
                .parse()
                .ok()
        };
        let limit = header("ratelimit-limit");
        let remaining = header("ratelimit-remaining");
        let reset = header("ratelimit-reset");
        let rest = limit.zip(remaining).map(|(limit, remaining)| {
            json!({
                "limit":limit,"remaining":remaining,"resetAt":reset.and_then(|s|s.checked_mul(1000))
            })
        });
        if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS && rest.is_none() {
            return Err(io::Error::other(
                "GitLab returned HTTP 429 without a quota bucket",
            ));
        }
        let fetched_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis() as u64;
        Ok(
            json!({"host":instance.as_str().trim_start_matches("https://").trim_end_matches('/'),"fetchedAt":fetched_at,"rest":rest,"limit":limit,"remaining":remaining,"resetEpochSeconds":reset}),
        )
    }
    /// Read at most 8 MiB of UTF-8 job output from the project's trace endpoint.
    pub fn job_trace(&self, id: u64) -> io::Result<Value> {
        if id == 0 {
            return Err(invalid("Use a positive GitLab job ID"));
        }
        let mut bytes = Vec::new();
        self.send(
            Method::GET,
            self.url(&["jobs", &id.to_string(), "trace"]),
            None,
        )?
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(invalid("GitLab job trace exceeds 8 MiB"));
        }
        let trace =
            String::from_utf8(bytes).map_err(|_| invalid("GitLab job trace is not UTF-8"))?;
        Ok(json!({"jobId":id,"trace":trace}))
    }
    /// Retry a single project job once and verify the replacement's pipeline, commit and job name.
    pub fn retry_job(&self, id: u64, expected: Option<u64>) -> io::Result<Value> {
        if id == 0 || expected == Some(0) {
            return Err(invalid("Use positive GitLab job and pipeline IDs"));
        }
        let original = self.object(Method::GET, &["jobs", &id.to_string()], None)?;
        let pipeline = original["pipeline"]["id"]
            .as_u64()
            .filter(|i| *i > 0)
            .ok_or_else(|| invalid("Missing GitLab job pipeline"))?;
        let commit = original["commit"]["id"]
            .as_str()
            .ok_or_else(|| invalid("Missing GitLab job commit"))?;
        sha(commit)?;
        if original["id"].as_u64() != Some(id)
            || original["name"].as_str().is_none_or(str::is_empty)
            || expected.is_some_and(|p| p != pipeline)
        {
            return Err(invalid("GitLab job or pipeline differs from the selection"));
        }
        let result = self
            .object(Method::POST, &["jobs", &id.to_string(), "retry"], None)
            .map_err(uncertain)?;
        let new_id = result["id"]
            .as_u64()
            .filter(|n| *n > 0 && *n != id)
            .ok_or_else(|| uncertain("Missing replacement job ID"))?;
        let confirmed = self
            .object(Method::GET, &["jobs", &new_id.to_string()], None)
            .map_err(uncertain)?;
        if confirmed["id"] != new_id
            || confirmed["pipeline"]["id"] != pipeline
            || confirmed["commit"]["id"] != commit
            || confirmed["name"] != original["name"]
        {
            return Err(uncertain("Replacement job identity changed"));
        }
        Ok(
            json!({"previousJobId":id,"id":new_id,"pipelineId":pipeline,"commit":commit,"name":confirmed["name"],"status":confirmed["status"]}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    fn local(base: &str) -> GitLab {
        GitLab {
            instance: crate::gitlab::instance_origin("gitlab.com").unwrap(),
            client: api::client().unwrap(),
            base: Url::parse(&format!("{base}/api/v4/projects/group%2Fproject")).unwrap(),
            project: "group/project".into(),
            token: Some(HeaderValue::from_static("test-only")),
        }
    }
    #[test]
    fn combined_items_retain_per_source_counts_failures_and_distinct_iids() {
        let project = json!({"id":19,"path_with_namespace":"group/project"});
        let row = |iid, project| json!({"iid":iid,"id":1923,"project_id":project,"title":"t","updated_at":format!("2026-01-{iid:02}"),"state":"opened"});
        let page = Page { page: 1, limit: 5 };
        let (r, q) = serve(
            vec![
                (200, project.to_string()),
                (200, json!([row(1, 19)]).to_string()),
                (200, json!([row(2, 19)]).to_string()),
            ],
            |base| local(base).work_items("opened", Some("rust"), page, false),
        );
        let r = r.unwrap();
        assert_eq!(r["counts"]["total"], 2);
        assert_eq!(r["items"][0]["kind"], "mr");
        assert!(q[1].target.contains("/issues?scope=all"));
        assert!(q[2].target.contains("/merge_requests?scope=all"));
        let (r, _) = serve(
            vec![
                (200, project.to_string()),
                (403, "{}".into()),
                (200, "[]".into()),
            ],
            |base| local(base).work_items("opened", None, page, false),
        );
        let r = r.unwrap();
        assert_eq!(r["complete"], false);
        assert!(r["errors"]["issue"].is_string());
        assert_eq!(r["counts"]["mr"], 0);
        assert!(r["counts"]["total"].is_null());
        let (r, q) = serve(
            vec![
                (200, project.to_string()),
                (200, json!([row(4, 19)]).to_string()),
            ],
            |base| local(base).work_items("merged", Some("!4"), page, false),
        );
        assert_eq!(r.unwrap()["counts"]["issue"], 0);
        assert_eq!(q.len(), 2);
        assert!(q[1].target.contains("iids%5B%5D=4"));
        let (r, q) = serve(
            vec![(200, project.to_string()), (200, row(4, 20).to_string())],
            |base| local(base).work_item("#4"),
        );
        assert!(r.is_err());
        assert_eq!(q[1].target, "/api/v4/projects/group%2Fproject/issues/4");
    }
    #[test]
    fn connection_reports_only_the_local_account_test_identity() {
        let (result, req) = serve(
            vec![(
                200,
                json!({"id":7,"username":"qa","private_email":"hidden@example.test"}).to_string(),
            )],
            |origin| local(origin).test_connection(),
        );
        assert_eq!(
            result.unwrap(),
            json!({"authenticated":true,"id":7,"username":"qa","project":"group/project"})
        );
        assert_eq!(req[0].target, "/api/v4/user");
    }
    #[test]
    fn verified_project_mutations_and_explicit_clears() {
        let input = Edit {
            title: Some("MR".into()),
            description: Some(String::new()),
            close: Some(false),
            add_labels: vec!["needs review".into()],
            remove_labels: vec!["hold".into()],
            assignees: Some(vec![5]),
            reviewers: Some(vec![]),
            ..Edit::default()
        };
        let reply = json!({"iid":3,"title":"MR","description":null,"state":"opened","assignees":[{"id":5}],"reviewers":[],"labels":["needs review","preserved"]});
        let (r, q) = serve(vec![(200, reply.to_string())], |base| {
            local(base).edit(Resource::MergeRequest, "!3", &input)
        });
        assert_eq!(r.unwrap(), reply);
        assert_eq!(q[0].method, "PUT");
        assert_eq!(
            q[0].target,
            "/api/v4/projects/group%2Fproject/merge_requests/3"
        );
        assert!(q[0].headers.contains("private-token: test-only"));
        assert_eq!(
            q[0].payload,
            json!({"title":"MR","description":"","state_event":"reopen","add_labels":"needs review","remove_labels":"hold","assignee_ids":[5],"reviewer_ids":[]})
        );
        let (r, _) = serve(
            vec![(200, json!({"iid":3,"assignees":[{"id":99}]}).to_string())],
            |base| {
                local(base).edit(
                    Resource::Issue,
                    "#3",
                    &Edit {
                        assignees: Some(vec![]),
                        ..Default::default()
                    },
                )
            },
        );
        assert!(r.unwrap_err().to_string().contains("not confirmed"));
    }
    #[test]
    fn project_catalogs_account_todos_and_plain_trace_use_fixed_endpoints() {
        let (r, q) = serve(
            vec![
                (200, "[]".into()),
                (200, "[]".into()),
                (200, "[]".into()),
                (200, "line 1\nline 2\n".into()),
            ],
            |base| -> io::Result<Value> {
                let api = local(base);
                let page = Page { page: 2, limit: 20 };
                api.labels(page)?;
                api.members(page)?;
                api.todos(false, page)?;
                api.job_trace(8)
            },
        );
        assert_eq!(r.unwrap()["trace"], "line 1\nline 2\n");
        let paths: Vec<_> = q.iter().map(|r| r.target.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/api/v4/projects/group%2Fproject/labels?page=2&per_page=20",
                "/api/v4/projects/group%2Fproject/members/all?page=2&per_page=20",
                "/api/v4/todos?state=pending&page=2&per_page=20",
                "/api/v4/projects/group%2Fproject/jobs/8/trace"
            ]
        );
    }
    #[test]
    fn retry_checks_the_old_and_new_job_and_never_reposts_on_failure() {
        let job = |id, p| json!({"id":id,"pipeline":{"id":p},"commit":{"id":"a".repeat(40)},"name":"unit","status":"pending"});
        for pipeline in [7, 8] {
            let (r, q) = serve(
                vec![
                    (200, job(10, 7).to_string()),
                    (201, json!({"id":11}).to_string()),
                    (200, job(11, pipeline).to_string()),
                ],
                |base| local(base).retry_job(10, Some(7)),
            );
            assert_eq!(q.iter().filter(|r| r.method == "POST").count(), 1);
            assert!(q[1].target.ends_with("/jobs/10/retry"));
            assert!(q[2].target.ends_with("/jobs/11"));
            assert_eq!(r.is_ok(), pipeline == 7);
        }
        let (r, q) = serve(vec![(200, job(10, 7).to_string())], |base| {
            local(base).retry_job(10, Some(22))
        });
        assert!(r.is_err() && q.len() == 1);
    }

    fn graphql_receipt(resource: &str, iid: u64) -> Value {
        json!({"data":{"update":{"errors":[],"item":{"iid":iid.to_string(),"webUrl":format!("https://gitlab.com/group/project/-/{resource}/{iid}")}}}})
    }

    #[test]
    fn issue_username_deltas_and_labels_keep_unrelated_concurrent_assignments() {
        let rest = json!({"iid":7,"title":"Notes","description":"","state":"closed","labels":["triage","keep"]});
        let graph = graphql_receipt("issues", 7);
        let mut after = rest.clone();
        after["assignees"] = json!([{"username":"ALICE"},{"username":"concurrent-owner"}]);
        let (answer, requests) = serve(
            vec![
                (200, rest.to_string()),
                (200, graph.to_string()),
                (200, graph.to_string()),
                (200, after.to_string()),
            ],
            |base| {
                local(base).edit(
                    Resource::Issue,
                    "#7",
                    &Edit {
                        title: Some("Notes".into()),
                        description: Some(String::new()),
                        close: Some(true),
                        add_labels: vec!["triage".into()],
                        remove_labels: vec!["old".into()],
                        add_assignees: vec!["@Alice".into(), "alice".into()],
                        remove_assignees: vec!["former".into()],
                        ..Edit::default()
                    },
                )
            },
        );
        assert_eq!(answer.unwrap(), after);
        assert_eq!(requests[0].method, "PUT");
        assert_eq!(
            requests[0].payload,
            json!({"title":"Notes","description":"","state_event":"close","add_labels":"triage","remove_labels":"old"})
        );
        for (req, mode, users) in [
            (&requests[1], "REMOVE", json!(["former"])),
            (&requests[2], "APPEND", json!(["alice"])),
        ] {
            assert_eq!(
                (req.method.as_str(), req.target.as_str()),
                ("POST", "/api/graphql")
            );
            assert!(req.headers.contains("authorization: bearer test-only"));
            assert!(!req.headers.contains("private-token"));
            assert!(
                req.payload["query"]
                    .as_str()
                    .unwrap()
                    .contains("issueSetAssignees")
            );
            assert_eq!(
                req.payload["variables"]["input"],
                json!({"projectPath":"group/project","iid":"7","operationMode":mode,"assigneeUsernames":users})
            );
        }
        assert_eq!(requests[3].method, "GET");
        assert_eq!(
            requests[3].target,
            "/api/v4/projects/group%2Fproject/issues/7"
        );
    }

    #[test]
    fn ready_merge_request_confirms_project_iid_and_final_draft_flag() {
        let graph = graphql_receipt("merge_requests", 8);
        let input = Edit {
            ready_for_review: true,
            ..Edit::default()
        };
        let (answer, requests) = serve(
            vec![
                (200, graph.to_string()),
                (200, json!({"iid":8,"draft":false}).to_string()),
            ],
            |base| local(base).edit(Resource::MergeRequest, "!8", &input),
        );
        assert_eq!(answer.unwrap()["draft"], false);
        assert_eq!(
            requests[0].payload["variables"]["input"],
            json!({"projectPath":"group/project","iid":"8","draft":false})
        );
        assert!(
            requests[0].payload["query"]
                .as_str()
                .unwrap()
                .contains("mergeRequestSetDraft")
        );
        assert_eq!(
            requests[1].target,
            "/api/v4/projects/group%2Fproject/merge_requests/8"
        );
        for reply in [
            json!({"errors":[{"message":"private-token-fixture"}]}),
            graphql_receipt("issues", 8),
            graphql_receipt("merge_requests", 2),
            json!({"data":{"update":{"errors":[],"item":{"iid":"8","webUrl":"8"}}}}),
            json!({"data":{"update":{"errors":[],"item":{"iid":"8","webUrl":"https://gitlab.com/other/project/-/merge_requests/8"}}}}),
            json!({"data":{"update":{"errors":["hidden-service-text"],"item":null}}}),
        ] {
            let (error, q) = serve(vec![(200, reply.to_string())], |base| {
                local(base).edit(Resource::MergeRequest, "8", &input)
            });
            let message = error.unwrap_err().to_string();
            assert!(
                message.contains("not confirmed")
                    && !message.contains("private-token-fixture")
                    && !message.contains("hidden-service-text")
            );
            assert_eq!(q.len(), 1);
        }
        let (error, _) = serve(
            vec![
                (200, graph.to_string()),
                (200, json!({"iid":8,"draft":true}).to_string()),
            ],
            |base| local(base).edit(Resource::MergeRequest, "8", &input),
        );
        assert!(error.is_err());
    }

    #[test]
    fn invalid_or_partial_edits_do_not_write_a_replacement_or_retry() {
        let (r, q) = serve(vec![], |base| {
            local(base).edit(
                Resource::MergeRequest,
                "1",
                &Edit {
                    title: Some("[Draft] notes".into()),
                    ready_for_review: true,
                    ..Edit::default()
                },
            )
        });
        assert!(r.is_err() && q.is_empty());
        for input in [
            Edit {
                assignees: Some(vec![]),
                add_assignees: vec!["x".into()],
                ..Edit::default()
            },
            Edit {
                add_assignees: vec!["@Alice".into()],
                remove_assignees: vec!["alice".into()],
                ..Edit::default()
            },
            Edit {
                add_assignees: vec!["alice,bob".into()],
                ..Edit::default()
            },
            Edit {
                ready_for_review: true,
                ..Edit::default()
            },
        ] {
            let (r, q) = serve(vec![], |base| {
                local(base).edit(Resource::Issue, "1", &input)
            });
            assert!(r.is_err() && q.is_empty());
        }
        let (r, q) = serve(
            vec![
                (200, graphql_receipt("issues", 1).to_string()),
                (403, "{}".into()),
            ],
            |base| {
                local(base).edit(
                    Resource::Issue,
                    "1",
                    &Edit {
                        remove_assignees: vec!["old".into()],
                        add_assignees: vec!["new".into()],
                        ..Edit::default()
                    },
                )
            },
        );
        assert!(r.unwrap_err().to_string().contains("not confirmed"));
        assert_eq!(q.len(), 2);
        let (r, q) = serve(
            vec![
                (200, graphql_receipt("issues", 1).to_string()),
                (
                    200,
                    json!({"iid":1,"assignees":[{"username":"old"}]}).to_string(),
                ),
            ],
            |base| {
                local(base).edit(
                    Resource::Issue,
                    "1",
                    &Edit {
                        remove_assignees: vec!["old".into()],
                        ..Edit::default()
                    },
                )
            },
        );
        assert!(r.is_err());
        assert_eq!(q.len(), 2);
    }

    #[test]
    fn catalog_pages_and_rate_limit_snapshots_match_provider_fields() {
        use crate::github::service_test::serve_raw;
        let (r, q) = serve_raw(
            vec![
                (
                    200,
                    vec![("X-Next-Page".into(), "2".into())],
                    br#"[{"name":"bug"}]"#.to_vec(),
                ),
                (200, vec![], br#"[{"name":"in review"}]"#.to_vec()),
            ],
            |base| local(base).label_names(),
        );
        assert_eq!(r.unwrap(), json!(["bug", "in review"]));
        assert!(
            q[0].target.ends_with("/labels?page=1&per_page=100")
                && q[1].target.ends_with("/labels?page=2&per_page=100")
        );
        let (r,q)=serve(vec![(200,json!([{"id":7,"username":"alice","name":"Alice","avatar_url":"avatar","state":"active","email":"private@example.invalid"}]).to_string())],|base|local(base).all_assignable_users());
        assert_eq!(
            r.unwrap(),
            json!([{"id":7,"username":"alice","name":"Alice","avatarUrl":"avatar","state":"active"}])
        );
        assert!(q[0].target.ends_with("/users?page=1&per_page=100"));
        for status in [200, 429] {
            let (r, q) = serve_raw(
                vec![(
                    status,
                    vec![
                        ("RateLimit-Limit".into(), "600".into()),
                        ("RateLimit-Remaining".into(), "0".into()),
                        ("RateLimit-Reset".into(), "1700000100".into()),
                    ],
                    vec![],
                )],
                |base| local(base).rate_limit(),
            );
            let r = r.unwrap();
            assert_eq!(
                r["rest"],
                json!({"limit":600,"remaining":0,"resetAt":1700000100000_u64})
            );
            assert_eq!(r["resetEpochSeconds"], 1700000100);
            assert_eq!(r["host"], "gitlab.com");
            assert!(r["fetchedAt"].as_u64().unwrap() > 0);
            assert_eq!(q[0].target, "/api/v4/user");
        }
        let (r, _) = serve(vec![(200, "{}".into())], |base| local(base).rate_limit());
        assert!(r.unwrap()["rest"].is_null());
    }
}
