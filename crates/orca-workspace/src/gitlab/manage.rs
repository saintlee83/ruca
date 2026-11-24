//! Project edits use one PUT. Label deltas are applied by GitLab, while ID lists explicitly replace membership.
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
fn labels(values: &[String]) -> io::Result<BTreeSet<&str>> {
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
        if payload.as_object().unwrap().is_empty() {
            return Err(invalid("Select at least one GitLab field to update"));
        }
        let v = self
            .object(Method::PUT, &[r.segment(), &iid.to_string()], Some(payload))
            .map_err(uncertain)?;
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
        Ok(v)
    }
    pub fn labels(&self, page: Page) -> io::Result<Value> {
        self.page(self.url(&["labels"]), page)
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
        let response = self.send(Method::GET, self.account_url("user"), None)?;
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
        Ok(
            json!({"limit":header("ratelimit-limit"),"remaining":header("ratelimit-remaining"),"resetEpochSeconds":header("ratelimit-reset")}),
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
}
