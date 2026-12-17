use super::*;
use crate::api::read_json;
use std::collections::HashSet;
use std::time::Instant;

#[derive(Clone, Copy)]
pub struct Options {
    pub include_review_details: bool,
    pub mark_viewer_comments: bool,
}
fn vals(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
pub(super) fn user(v: &Value) -> Option<Value> {
    let name = v["username"].as_str().filter(|s| !s.is_empty())?;
    let mut out = json!({"username":name,"name":v["name"].as_str(),"avatarUrl":v["avatar_url"].as_str().unwrap_or("")});
    if v["id"].is_number() {
        out["id"] = v["id"].clone();
    }
    if v.get("state").is_some_and(|s| s.is_string() || s.is_null()) {
        out["state"] = v["state"].clone();
    }
    Some(out)
}
fn check(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "GitLab work-item read deadline expired",
        ))
    } else {
        Ok(())
    }
}
fn notes(discussions: &[Value], viewer: Option<&str>) -> io::Result<Vec<Value>> {
    let mut result = vec![];
    let mut ids = HashSet::new();
    for discussion in discussions {
        for v in vals(&discussion["notes"])
            .iter()
            .filter(|v| v["system"] != true)
        {
            let id = v["id"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("Missing GitLab note ID"))?;
            if !ids.insert(id) || ids.len() > 4096 {
                return Err(invalid("Too many or repeated GitLab notes"));
            }
            let author = v["author"]["username"].as_str().unwrap_or("unknown");
            let mut n = json!({"id":id,"author":author,"authorAvatarUrl":v["author"]["avatar_url"].as_str().unwrap_or(""),"body":v["body"].as_str().unwrap_or(""),"createdAt":v["created_at"].as_str().unwrap_or(""),"url":"","isBot":v["author"]["state"]=="bot"});
            if viewer.is_some_and(|name| name.eq_ignore_ascii_case(author)) {
                n["viewerDidAuthor"] = true.into();
            }
            if let Some(thread) = discussion["id"].as_str() {
                n["threadId"] = thread.into();
            }
            if v["resolvable"] == true {
                n["isResolved"] = json!(v["resolved"] == true);
            }
            if let Some(path) = v["position"]["new_path"].as_str() {
                n["path"] = path.into();
            }
            if let Some(line) = v["position"]["new_line"].as_u64() {
                n["line"] = line.into();
            }
            result.push(n);
        }
    }
    result.sort_by(|a, b| a["createdAt"].as_str().cmp(&b["createdAt"].as_str()));
    Ok(result)
}
fn file(v: &Value) -> Option<Value> {
    let path = v["new_path"]
        .as_str()
        .or(v["old_path"].as_str())
        .filter(|p| !p.is_empty())?;
    let patch = v["diff"].as_str().unwrap_or("");
    let (mut hunk, mut add, mut del) = (false, 0, 0);
    for line in patch.lines() {
        if line.starts_with("@@") {
            hunk = true;
        } else if hunk && line.starts_with('+') {
            add += 1;
        } else if hunk && line.starts_with('-') {
            del += 1;
        }
    }
    let mut out = json!({"path":path,"status":if v["new_file"]==true{"added"}else if v["deleted_file"]==true{"removed"}else if v["renamed_file"]==true{"renamed"}else{"modified"},"additions":add,"deletions":del,"isBinary":v["binary"]==true||v["too_large"]==true||patch.is_empty()});
    if let Some(old) = v["old_path"].as_str().filter(|s| *s != path) {
        out["oldPath"] = old.into();
    }
    if !patch.is_empty() {
        out["diff"] = patch.into();
    }
    Some(out)
}
fn approvals(approved: Option<Value>, state: Option<Value>) -> Option<Value> {
    if approved.is_none() && state.is_none() {
        return None;
    }
    let v = approved.unwrap_or(Value::Null);
    let state = state.unwrap_or(Value::Null);
    Some(
        json!({"approvalsRequired":v["approvals_required"].as_u64(),"approvalsLeft":v["approvals_left"].as_u64(),"approvedBy":vals(&v["approved_by"]).iter().filter_map(|u|user(&u["user"])).collect::<Vec<_>>(),"rules":vals(&state["rules"]).iter().map(|r|json!({"id":r["id"].as_u64().unwrap_or(0),"name":r["name"].as_str().unwrap_or("Approval rule"),"approvalsRequired":r["approvals_required"].as_u64().unwrap_or(0),"approved":r["approved"]==true})).collect::<Vec<_>>()}),
    )
}
impl GitLab {
    pub(super) fn item_pages(&self, path: &[&str], deadline: Instant) -> io::Result<Vec<Value>> {
        let mut items = vec![];
        let mut expected = None;
        let mut bytes = 0;
        for p in 1..=11usize {
            check(deadline)?;
            let mut url = self.url(path);
            url.query_pairs_mut()
                .append_pair("page", &p.to_string())
                .append_pair("per_page", "100");
            let response = self.send(Method::GET, url, None)?;
            let header = |s: &str| {
                response
                    .headers()
                    .get(s)
                    .map(|v| v.to_str().map_err(io::Error::other))
                    .transpose()
            };
            let total = header("x-total")?
                .filter(|v| !v.is_empty())
                .map(str::parse::<usize>)
                .transpose()
                .map_err(io::Error::other)?;
            if let Some(n) = total {
                if n > 1000 || expected.is_some_and(|v| v != n) {
                    return Err(invalid("GitLab page count exceeds or changes the snapshot"));
                }
                expected = Some(n);
            }
            let next = header("x-next-page")?
                .map(|s| {
                    if s.is_empty() {
                        Ok(false)
                    } else if s.parse::<usize>().ok() == Some(p + 1) {
                        Ok(true)
                    } else {
                        Err(invalid("Invalid GitLab next page"))
                    }
                })
                .transpose()?;
            let batch: Vec<Value> = read_json(response)?;
            let count = batch.len();
            bytes += serde_json::to_vec(&batch)?.len();
            if count > 100 || items.len() + count > 1000 || bytes > 4 * 1024 * 1024 {
                return Err(invalid("GitLab work-item response exceeds the page budget"));
            }
            items.extend(batch);
            let more = next.unwrap_or_else(|| expected.map_or(count == 100, |n| n > items.len()));
            if expected.is_some_and(|n| n < items.len() || more != (n > items.len()))
                || more && count == 0
            {
                return Err(invalid("Incomplete GitLab work-item pages"));
            }
            if !more {
                return Ok(items);
            }
        }
        Err(invalid("GitLab pagination exhausted"))
    }
    /// Read just the changed files for an MR. Unlike the optional preview in
    /// item details, this reports an inaccessible or incomplete diff as an error.
    pub fn mr_files(&self, selector: &str, expected: Option<&str>) -> io::Result<Value> {
        let iid = self.iid(Resource::MergeRequest, selector)?;
        let deadline = Instant::now() + std::time::Duration::from_secs(85);
        let project = self.project_id()?;
        let mut pinned = self.clone();
        pinned
            .base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        let read = || pinned.checked_mr(project, iid, &|| check(deadline));
        let first = read()?;
        if expected.is_some_and(|head| {
            first["sha"]
                .as_str()
                .is_none_or(|sha| !sha.eq_ignore_ascii_case(head))
        }) {
            return Err(invalid(
                "Merge request head changed. Refresh the GitLab list.",
            ));
        }
        let diffs = pinned.item_pages(&["merge_requests", &iid.to_string(), "diffs"], deadline)?;
        let mut paths = HashSet::new();
        let mut files = Vec::with_capacity(diffs.len());
        for diff in &diffs {
            let row = file(diff).ok_or_else(|| invalid("GitLab returned a diff without a path"))?;
            if !paths.insert(row["path"].as_str().unwrap().to_owned()) {
                return Err(invalid("GitLab repeated a changed file during pagination"));
            }
            files.push(row);
        }
        let latest = read()?;
        if ["id", "sha", "diff_refs"]
            .iter()
            .any(|key| latest[*key] != first[*key])
        {
            return Err(invalid(
                "Merge request changed while reading files. Refresh the GitLab list.",
            ));
        }
        Ok(json!({"headSha": first["sha"], "files": files}))
    }

    pub(super) fn item_details(
        &self,
        id: u64,
        r: Resource,
        iid: u64,
        o: Options,
        deadline: Instant,
    ) -> io::Result<Value> {
        if iid == 0 || iid > 9_007_199_254_740_991 || self.project_id()? != id {
            return Err(invalid("Selected GitLab project or IID changed"));
        }
        let num = iid.to_string();
        let key = r.segment();
        let read = || self.object(Method::GET, &[key, &num], None);
        let row = match read() {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if self.project_id()? != id {
                    return Err(invalid("GitLab project changed"));
                }
                return Ok(Value::Null);
            }
            Err(e) => return Err(e),
        };
        let mut item = self.card(&row, id, r, iid)?;
        item.as_object_mut().unwrap().remove("repoId");
        let viewer = if o.mark_viewer_comments {
            self.test_connection()
                .ok()
                .and_then(|v| v["username"].as_str().map(str::to_owned))
        } else {
            None
        };
        let comments = notes(
            &self.item_pages(&[key, &num, "discussions"], deadline)?,
            viewer.as_deref(),
        )?;
        let mut out = json!({"item":item,"comments":comments,"body":row["description"].as_str().unwrap_or("")});
        if r == Resource::Issue {
            out["assignees"] = json!(
                vals(&row["assignees"])
                    .iter()
                    .filter_map(|a| a["username"].as_str())
                    .collect::<Vec<_>>()
            );
        } else {
            for (k, v) in [
                ("headSha", &row["sha"]),
                ("baseSha", &row["diff_refs"]["base_sha"]),
                ("startSha", &row["diff_refs"]["start_sha"]),
            ] {
                if let Some(s) = v.as_str() {
                    if !crate::github::checks::valid_check_head(s) {
                        return Err(invalid("Invalid GitLab MR revision"));
                    }
                    out[k] = s.into();
                }
            }
            out["files"] = json!([]);
            out["reviewers"] = json!([]);
            if o.include_review_details {
                check(deadline)?;
                out["reviewers"] = json!(match self
                    .send(Method::GET, self.url(&[key, &num, "reviewers"]), None)
                    .and_then(read_json::<Vec<Value>>)
                {
                    Ok(v) => v
                        .iter()
                        .filter_map(|u| user(&u["user"]))
                        .collect::<Vec<_>>(),
                    Err(_) => vals(&row["reviewers"]).iter().filter_map(user).collect(),
                });
                check(deadline)?;
                let a = self
                    .object(Method::GET, &[key, &num, "approvals"], None)
                    .ok();
                check(deadline)?;
                let state = self
                    .object(Method::GET, &[key, &num, "approval_state"], None)
                    .ok();
                if let Some(a) = approvals(a, state) {
                    out["approvalState"] = a;
                }
                check(deadline)?;
                let mut url = self.url(&[key, &num, "diffs"]);
                url.query_pairs_mut().append_pair("per_page", "100");
                if let Ok(res) = self.send(Method::GET, url, None) {
                    let rows: Vec<Value> = read_json(res)?;
                    if rows.len() > 100 {
                        return Err(invalid("Invalid GitLab diff page"));
                    }
                    out["files"] = json!(rows.iter().filter_map(file).collect::<Vec<_>>());
                }
            }
            if let Some(p) = row
                .get("head_pipeline")
                .filter(|v| !v.is_null())
                .or_else(|| row.get("pipeline").filter(|v| !v.is_null()))
            {
                self.item_pipeline(&mut out, p, &row, id, deadline)?;
            }
        }
        check(deadline)?;
        let latest = read()?;
        self.card(&latest, id, r, iid)?;
        for k in [
            "id",
            "iid",
            "project_id",
            "updated_at",
            "title",
            "description",
            "state",
            "sha",
            "diff_refs",
            "head_pipeline",
            "pipeline",
            "source_project_id",
            "target_project_id",
            "labels",
            "assignees",
            "reviewers",
        ] {
            if latest[k] != row[k] {
                return Err(invalid("GitLab item changed during details lookup"));
            }
        }
        if self.project_id()? != id || serde_json::to_vec(&out)?.len() > 2 * 1024 * 1024 {
            return Err(invalid(
                "GitLab details changed or exceed the response limit",
            ));
        }
        Ok(out)
    }
}

fn times(v: &Value, out: &mut Value) {
    for (input, key) in [("started_at", "startedAt"), ("finished_at", "finishedAt")] {
        if let Some(s) = v[input]
            .as_str()
            .filter(|s| s.parse::<jiff::Timestamp>().is_ok())
        {
            out[key] = s.into();
        }
    }
}
fn verdict(p: &Value, mr: &Value) -> &'static str {
    match p["status"].as_str() {
        Some("success") => "success",
        Some("failed" | "action_required") => "failure",
        Some("manual")
            if mr["detailed_merge_status"] == "mergeable" && mr["has_conflicts"] != true =>
        {
            "neutral"
        }
        Some(
            "manual"
            | "created"
            | "pending"
            | "running"
            | "waiting_for_callback"
            | "waiting_for_resource"
            | "preparing"
            | "scheduled",
        ) => "pending",
        _ => "neutral",
    }
}
impl GitLab {
    fn item_pipeline(
        &self,
        out: &mut Value,
        p: &Value,
        mr: &Value,
        project: u64,
        deadline: Instant,
    ) -> io::Result<()> {
        let n = p["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("Unknown GitLab pipeline ID"))?;
        if p.get("project_id").is_some_and(|v| v != project)
            || p.get("sha")
                .and_then(Value::as_str)
                .is_some_and(|s| !crate::github::checks::valid_check_head(s))
        {
            return Err(invalid(
                "GitLab pipeline belongs to a different project or revision",
            ));
        }
        let mut value = json!({"id":n,"status":p["status"].as_str().unwrap_or(""),"checkStatus":verdict(p,mr),"webUrl":p["web_url"].as_str()});
        for key in ["sha", "ref"] {
            if let Some(s) = p[key].as_str() {
                value[key] = s.into();
            }
        }
        times(p, &mut value);
        out["pipeline"] = value;
        let fetch = |pid: u64, which: &str| {
            self.item_pages(&["pipelines", &pid.to_string(), which], deadline)
        };
        let mut jobs = vec![];
        let mut seen = HashSet::new();
        let mut names = HashSet::new();
        let mut append = |pid: u64, rows: Vec<Value>| -> io::Result<()> {
            for v in rows {
                let id = v["id"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| invalid("Missing GitLab job ID"))?;
                if v["pipeline"]["id"] != pid || v["pipeline"]["project_id"] != project {
                    return Err(invalid(
                        "GitLab job references a different pipeline or project",
                    ));
                }
                if !seen.insert(id) {
                    continue;
                }
                let name = v["name"].as_str().unwrap_or("");
                if !name.is_empty() {
                    names.insert(name.to_owned());
                }
                let mut job = json!({"id":id,"pipelineId":pid,"name":name,"stage":v["stage"].as_str().unwrap_or(""),"status":v["status"].as_str().unwrap_or(""),"webUrl":v["web_url"].as_str().unwrap_or(""),"duration":v["duration"].as_f64()});
                if let Some(s) = v["allow_failure"].as_bool() {
                    job["allowFailure"] = s.into();
                }
                times(&v, &mut job);
                jobs.push(job);
                if jobs.len() > 1000 {
                    return Err(invalid("Too many GitLab pipeline jobs"));
                }
            }
            Ok(())
        };
        let direct = fetch(n, "jobs")?;
        append(n, direct)?;
        let bridges = fetch(n, "bridges")?;
        let mut children = HashSet::new();
        for b in &bridges {
            if b["pipeline"]["id"] != n || b["pipeline"]["project_id"] != project {
                return Err(invalid(
                    "GitLab bridge references a different project or pipeline",
                ));
            }
            let child = &b["downstream_pipeline"];
            if child["project_id"] != project {
                continue;
            }
            let Some(next) = child["id"].as_u64().filter(|v| *v > 0 && *v != n) else {
                continue;
            };
            if children.insert(next) {
                if children.len() > 20 {
                    return Err(invalid("Too many child pipelines"));
                }
                append(next, fetch(next, "jobs")?)?;
            }
        }
        for b in bridges {
            let name = b["name"].as_str().unwrap_or("bridge");
            if names.contains(name) {
                continue;
            }
            let child = &b["downstream_pipeline"];
            let visible = child["project_id"] == project;
            let downstream = if visible {
                child["status"].as_str()
            } else {
                None
            };
            let mut job = json!({"id":0,"pipelineId":n,"name":name,"stage":b["stage"].as_str().unwrap_or(""),"status":downstream.or(b["status"].as_str()).unwrap_or(""),"webUrl":if visible{child["web_url"].as_str().or(b["web_url"].as_str())}else{b["web_url"].as_str()}.unwrap_or(""),"duration":b["duration"].as_f64()});
            if let Some(s) = b["allow_failure"].as_bool() {
                job["allowFailure"] = s.into();
            }
            if downstream.is_none() {
                times(&b, &mut job);
            }
            jobs.push(job);
        }
        out["pipelineJobs"] = jobs.into();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn files_read_every_page_at_the_same_merge_request_revision_and_propagate_errors() {
        use crate::github::service_test::serve_raw;
        let sha = "a".repeat(40);
        let project = json!({"id":8, "path_with_namespace":"team/demo"});
        let mr = json!({"id":400,"iid":7,"project_id":8,"target_project_id":8,
            "web_url":"https://gitlab.example/team/demo/-/merge_requests/7",
            "state":"opened","title":"Hello","sha":sha,"diff_refs":{"head_sha":sha}});
        let ok = |v: &Value| (200, vec![], serde_json::to_vec(v).unwrap());
        let fixture = |mut extra: Vec<crate::github::service_test::Reply>| {
            let mut steps = vec![ok(&project), ok(&project), ok(&mr)];
            steps.append(&mut extra);
            let (result, requests) = serve_raw(steps, |root| {
                let mut client = GitLab::from_origin(
                    crate::api::https_authority("gitlab.example").unwrap(),
                    None,
                    "git@gitlab.example:team/demo.git",
                )
                .unwrap();
                client.base = format!("{root}/api/v4/projects/team%2Fdemo")
                    .parse()
                    .unwrap();
                client.mr_files("!7", Some(&sha))
            });
            assert!(requests.iter().all(|r| r.method == "GET"));
            (result, requests)
        };
        let first = json!([{"old_path":"old.rs","new_path":"lib.rs","renamed_file":true,"diff":"@@ -1 +1 @@\n-old\n+new\n"}]);
        let (result, requests) = fixture(vec![
            (
                200,
                vec![("X-Next-Page".into(), "2".into())],
                serde_json::to_vec(&first).unwrap(),
            ),
            ok(&json!([{"new_path":"icon.png","binary":true}])),
            ok(&project),
            ok(&mr),
        ]);
        let data = result.unwrap();
        assert_eq!(
            requests[3].target,
            "/api/v4/projects/8/merge_requests/7/diffs?page=1&per_page=100"
        );
        assert_eq!(
            requests[4].target,
            "/api/v4/projects/8/merge_requests/7/diffs?page=2&per_page=100"
        );
        assert_eq!(data["headSha"], sha);
        assert_eq!(data["files"][0]["oldPath"], "old.rs");
        assert_eq!(data["files"][0]["additions"], 1);
        assert_eq!(data["files"][1]["isBinary"], true);
        assert_eq!(
            fixture(vec![(403, vec![], vec![])]).0.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let mut changed = mr.clone();
        changed["diff_refs"]["base_sha"] = "b".repeat(40).into();
        assert!(
            fixture(vec![ok(&first), ok(&project), ok(&changed)])
                .0
                .is_err()
        );
    }

    #[test]
    fn discussions_preserve_viewer_marks_threads_and_in_hunk_diff_counts() {
        let rows = [
            json!({"id":"t","notes":[{"id":1,"system":true},{"id":2,"author":{"username":"Ada"},"created_at":"2","resolvable":true,"resolved":true,"position":{"new_path":"old.rs","new_line":7}},{"id":3,"created_at":"1"}]}),
        ];
        let n = notes(&rows, Some("ada")).unwrap();
        assert_eq!(n.len(), 2);
        assert_eq!(n[0]["id"], 3);
        assert!(n[0].get("viewerDidAuthor").is_none());
        assert_eq!(n[1]["viewerDidAuthor"], true);
        assert_eq!(n[1]["isResolved"], true);
        assert_eq!(n[1]["threadId"], "t");
        assert_eq!(n[1]["line"], 7);
        let f=file(&json!({"old_path":"a","new_path":"b","renamed_file":true,"diff":"--- a\n+++ b\n@@ -1 +1 @@\n---content\n+++new\n"})).unwrap();
        assert_eq!(f["oldPath"], "a");
        assert_eq!(f["additions"], 1);
        assert_eq!(f["deletions"], 1);
    }
    #[test]
    fn issue_card_binds_global_and_local_ids_and_only_projects_selected_fields() {
        let url = crate::api::https_authority("git.example:443").unwrap();
        let api =
            GitLab::from_origin(url, None, "git@git.example:group/nested/project.git").unwrap();
        let mut r = json!({"id":400,"iid":7,"project_id":8,"web_url":"https://git.example/group/nested/project/-/issues/7","state":"opened","title":"sample","private_email":"never","labels":["a",{"name":"b"}]});
        let v = api.card(&r, 8, Resource::Issue, 7).unwrap();
        assert_eq!(v["id"], "gitlab-issue-400");
        assert_eq!(v["labels"], json!(["a", "b"]));
        assert!(v.get("private_email").is_none());
        r["project_id"] = 9.into();
        assert!(api.card(&r, 8, Resource::Issue, 7).is_err());
        r["project_id"] = 8.into();
        r["web_url"] = "https://git.example/another/project/-/issues/7".into();
        assert!(api.card(&r, 8, Resource::Issue, 7).is_err());
    }
}
