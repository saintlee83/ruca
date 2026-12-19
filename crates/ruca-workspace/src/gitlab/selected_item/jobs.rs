//! Keep account to-dos and CI operations inside the pinned numeric GitLab project.
use super::{Binding, GitLab, Method, Value, invalid, io, json, string};
use crate::gitlab::{Page, sha};

const MAX_ID: u64 = 9_007_199_254_740_991;
fn id(v: &Value) -> io::Result<u64> {
    v.as_u64()
        .filter(|v| (1..=MAX_ID).contains(v))
        .ok_or_else(|| invalid("Invalid GitLab identifier"))
}

impl Binding {
    pub fn project_todos(&self, project: u64, done: bool, page: Page) -> io::Result<Value> {
        self.0.api.project_todos(project, done, page)
    }

    pub fn trace_page(
        &self,
        project: u64,
        job: u64,
        offset: usize,
        excerpt: bool,
    ) -> io::Result<Value> {
        self.0.api.trace_page(project, job, offset, excerpt)
    }

    pub fn retry_candidate(&self, project: u64, job: u64, pipeline: u64) -> io::Result<Job> {
        let api = &self.0.api;
        let original = api.bound_job(project, job)?;
        if original.pipeline != pipeline {
            return Err(invalid("GitLab job is in another pipeline"));
        }
        Ok(original)
    }
    pub fn submit_retry(&self, original: &Job) -> io::Result<u64> {
        self.0.api.submit_retry(original)
    }
    pub fn confirm_retry(&self, original: &Job, replacement: u64) -> io::Result<Value> {
        self.0.api.confirm_retry(original, replacement)
    }
}

pub struct Job {
    project: u64,
    job: u64,
    pipeline: u64,
    sha: String,
    name: String,
    status: String,
}
impl Job {
    pub fn retryable(&self) -> bool {
        matches!(self.status.as_str(), "failed" | "canceled")
    }
    pub fn fingerprint_fields(&self) -> (&str, &str) {
        (&self.sha, &self.name)
    }
}
impl GitLab {
    fn project_todos(&self, project: u64, done: bool, page: Page) -> io::Result<Value> {
        if self.project_id()? != project {
            return Err(invalid("GitLab project changed"));
        }
        let mut url = self.account_url("todos");
        let state = if done { "done" } else { "pending" };
        url.query_pairs_mut()
            .append_pair("project_id", &project.to_string())
            .append_pair("state", state);
        let data = self.page(url, page)?;
        let mut todos = Vec::new();
        let rows = data["items"]
            .as_array()
            .ok_or_else(|| invalid("Invalid GitLab to-do page"))?;
        if rows.len() > page.limit as usize {
            return Err(invalid("Too many GitLab to-dos"));
        }
        for row in rows {
            let target = &row["target"];
            if id(&row["project"]["id"])? != project
                || row["state"] != state
                || row["project"]["path_with_namespace"]
                    .as_str()
                    .is_none_or(|s| !s.eq_ignore_ascii_case(&self.project))
            {
                return Err(invalid(
                    "GitLab returned a to-do outside the selected project",
                ));
            }
            let kind = string(&row["target_type"], 64)?;
            if !matches!(kind, "Issue" | "MergeRequest") {
                continue;
            }
            // GET /todos carries the identity inside target. A redundant
            // ID, when provided, must agree with the selected target.
            let target_id = id(&target["id"])?;
            if id(&target["project_id"])? != project
                || row
                    .get("target_id")
                    .map(id)
                    .transpose()?
                    .is_some_and(|v| v != target_id)
            {
                return Err(invalid("GitLab returned a different to-do target"));
            }
            todos.push(json!({"id":id(&row["id"])?,"action":string(&row["action_name"],128)?,
                "state":state,"targetType":kind,"iid":id(&target["iid"])?,"title":string(&target["title"],2048)?}));
        }
        Ok(json!({"todos":todos,"page":page.page,"nextPage":data["nextPage"]}))
    }
    fn bound_job(&self, project: u64, job: u64) -> io::Result<Job> {
        let row = self.object(Method::GET, &["jobs", &job.to_string()], None)?;
        let pipeline = &row["pipeline"];
        let commit = string(&row["commit"]["id"], 40)?;
        sha(commit)?;
        if id(&row["id"])? != job
            || id(&pipeline["project_id"])? != project
            || pipeline["sha"] != commit
        {
            return Err(invalid("GitLab job, pipeline or commit identity changed"));
        }
        Ok(Job {
            project,
            job,
            pipeline: id(&pipeline["id"])?,
            sha: commit.into(),
            name: string(&row["name"], 1024)?.into(),
            status: string(&row["status"], 64)?.into(),
        })
    }
    fn trace_page(
        &self,
        project: u64,
        job: u64,
        offset: usize,
        excerpt: bool,
    ) -> io::Result<Value> {
        if self.project_id()? != project {
            return Err(invalid("GitLab project changed"));
        }
        let selected = self.bound_job(project, job)?;
        let data = self.job_trace(job)?;
        let trace = data["trace"]
            .as_str()
            .ok_or_else(|| invalid("Missing job trace"))?;
        let start = if excerpt {
            trace.ceil_char_boundary(trace.len().saturating_sub(16 * 1024))
        } else {
            offset
        };
        if !trace.is_char_boundary(start) {
            return Err(invalid("Expected a trace byte boundary"));
        }
        let end = trace.floor_char_boundary(start.saturating_add(256 * 1024));
        Ok(
            json!({"jobId":job,"pipelineId":selected.pipeline,"trace":&trace[start..end],
            "offset":start,"nextOffset":end,"more":end<trace.len(),"truncated":start!=0||end<trace.len()}),
        )
    }
    fn submit_retry(&self, original: &Job) -> io::Result<u64> {
        if !original.retryable() {
            return Err(invalid("Select a failed or canceled job"));
        }
        let replacement = self.object(
            Method::POST,
            &["jobs", &original.job.to_string(), "retry"],
            None,
        )?;
        let next = id(&replacement["id"])?;
        if next == original.job {
            return Err(invalid("Expected a replacement job"));
        }
        Ok(next)
    }
    fn confirm_retry(&self, original: &Job, replacement: u64) -> io::Result<Value> {
        let confirmed = self.bound_job(original.project, replacement)?;
        if confirmed.job == original.job
            || confirmed.pipeline != original.pipeline
            || confirmed.sha != original.sha
            || confirmed.name != original.name
        {
            return Err(invalid(
                "GitLab replacement does not match the reviewed job",
            ));
        }
        Ok(
            json!({"ok":true,"previousJobId":original.job,"id":confirmed.job,"pipelineId":confirmed.pipeline,
            "name":confirmed.name,"commit":confirmed.sha,"status":confirmed.status}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api, github::service_test::serve};
    fn local(base: &str) -> GitLab {
        GitLab {
            instance: crate::gitlab::instance_origin("gitlab.com").unwrap(),
            client: api::client().unwrap(),
            base: reqwest::Url::parse(&format!("{base}/api/v4/projects/13")).unwrap(),
            project: "team/tools".into(),
            token: Some(reqwest::header::HeaderValue::from_static("fixture")),
        }
    }
    fn project() -> Value {
        json!({"path_with_namespace":"team/tools","id":13})
    }
    fn job(n: u64, project: u64) -> Value {
        let sha = "a".repeat(40);
        json!({"id":n,"name":"unit-tests","status":"failed","pipeline":{"id":88,"project_id":project,"sha":sha},"commit":{"id":sha},"runner":{"token":"PRIVATE"}})
    }
    #[test]
    fn project_scoped_todos_validate_nested_targets_and_exclude_unrelated_fields() {
        let issue = json!({"id":3,"project":project(),"state":"pending","target_type":"Issue","action_name":"assigned",
            "target":{"id":88,"iid":9,"title":"Example","project_id":13,"description":"PRIVATE"},"author":{"email":"PRIVATE"}});
        let mr = json!({"id":4,"project":project(),"state":"pending","target_type":"MergeRequest","action_name":"marked",
            "target":{"id":31,"iid":7,"title":"Review","project_id":13}});
        let list = |rows: Value| {
            let (result, requests) = serve(
                vec![(200, project().to_string()), (200, rows.to_string())],
                |base| local(base).project_todos(13, false, Page { page: 1, limit: 10 }),
            );
            assert_eq!(
                requests[1].target,
                "/api/v4/todos?project_id=13&state=pending&page=1&per_page=10"
            );
            result
        };
        let results = list(json!([issue, mr])).unwrap();
        assert_eq!(results["todos"].as_array().unwrap().len(), 2);
        assert_eq!(results["todos"][0]["iid"], 9);
        assert_eq!(results["todos"][1]["targetType"], "MergeRequest");
        assert_eq!(results["todos"][1]["iid"], 7);
        assert!(!results.to_string().contains("PRIVATE"));
        for (field, value) in [("project_id", 99), ("id", 0), ("iid", 0)] {
            let mut invalid = issue.clone();
            invalid["target"][field] = json!(value);
            assert!(list(json!([mr, invalid])).is_err());
        }
        let mut extra = issue;
        extra["target_id"] = json!(88);
        assert!(list(json!([extra])).is_ok());
        extra["target_id"] = json!(89);
        assert!(list(json!([extra])).is_err());
    }
    #[test]
    fn trace_is_bounded_and_foreign_jobs_do_not_reach_the_trace_endpoint() {
        let (r, req) = serve(
            vec![
                (200, project().to_string()),
                (200, job(7, 13).to_string()),
                (200, "완료".repeat(30000)),
            ],
            |base| local(base).trace_page(13, 7, 0, true),
        );
        let value = r.unwrap();
        assert_eq!(value["truncated"], true);
        assert_eq!(value["nextOffset"], 180000);
        assert!(value["trace"].as_str().unwrap().len() <= 16 * 1024);
        assert_eq!(req[2].target, "/api/v4/projects/13/jobs/7/trace");
        let (r, req) = serve(
            vec![(200, project().to_string()), (200, job(7, 14).to_string())],
            |base| local(base).trace_page(13, 7, 0, false),
        );
        assert!(r.is_err());
        assert_eq!(req.len(), 2);
    }
    #[test]
    fn a_retry_rechecks_the_replacement_and_projects_only_public_fields() {
        for good in [true, false] {
            let mut next = job(8, 13);
            if !good {
                next["pipeline"]["id"] = json!(99)
            }
            let (r, q) = serve(
                vec![
                    (200, job(7, 13).to_string()),
                    (201, next.to_string()),
                    (200, next.to_string()),
                ],
                |base| {
                    let api = local(base);
                    let selected = api.bound_job(13, 7)?;
                    let next = api.submit_retry(&selected)?;
                    api.confirm_retry(&selected, next)
                },
            );
            assert_eq!(q[1].method, "POST");
            assert_eq!(q[1].target, "/api/v4/projects/13/jobs/7/retry");
            if good {
                let value = r.unwrap();
                assert_eq!(value["id"], 8);
                assert!(!value.to_string().contains("PRIVATE"));
            } else {
                assert!(r.is_err())
            }
        }
    }
}
