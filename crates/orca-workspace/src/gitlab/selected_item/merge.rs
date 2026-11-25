//! Immediately merge one pinned source revision. GitLab may finish in a background worker.
use super::{Binding, GitLab, Method, Resource, Value, invalid, io, json, string};
use crate::github::checks::valid_check_head;
use std::time::{Duration, Instant};

#[derive(Default, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    #[default]
    Merge,
    Squash,
    Rebase,
}

pub type VerifyFork<'a> = dyn Fn(u64, &str, &str) -> io::Result<()> + 'a;

struct Merge<'a> {
    method: MergeMethod,
    expected: Option<&'a str>,
    verify_fork: Option<&'a VerifyFork<'a>>,
}
impl Binding {
    pub fn merge_mr(
        &self,
        project: u64,
        iid: u64,
        method: MergeMethod,
        expected: Option<&str>,
        guard: impl Fn() -> io::Result<()>,
        invalidate: impl FnOnce(),
    ) -> io::Result<()> {
        self.merge_with_fork(
            project,
            iid,
            (method, expected),
            &|_, _, _| {
                Err(invalid(
                    "Share this source fork and target project together before merging",
                ))
            },
            guard,
            invalidate,
        )
    }
    pub fn merge_with_fork(
        &self,
        project: u64,
        iid: u64,
        review: (MergeMethod, Option<&str>),
        verify_fork: &VerifyFork<'_>,
        guard: impl Fn() -> io::Result<()>,
        invalidate: impl FnOnce(),
    ) -> io::Result<()> {
        self.0
            .api
            .confirm_merge(
                project,
                iid,
                Merge {
                    method: review.0,
                    expected: review.1,
                    verify_fork: Some(verify_fork),
                },
                guard,
                invalidate,
            )
            .map(|_| ())
    }
    pub fn same_fork_account(&self, target: &Self) -> bool {
        self.0.same_named_account(&target.0)
    }
    pub fn verify_fork_revision(
        &self,
        project: u64,
        actor: u64,
        branch: &str,
        head: &str,
        guard: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        self.check_project_actor(project, actor, guard)?;
        if branch
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
        {
            return Err(invalid("Invalid GitLab source branch"));
        }
        let row = self
            .0
            .api
            .object(Method::GET, &["repository", "branches", branch], None)?;
        if row["name"] != branch
            || row["commit"]["id"]
                .as_str()
                .is_none_or(|oid| !oid.eq_ignore_ascii_case(head))
        {
            return Err(invalid(
                "The source fork branch no longer points to the reviewed commit",
            ));
        }
        guard()
    }
}
impl GitLab {
    /// Return the full verified merge request to existing owner callers.
    pub fn merge(&self, id: &str, head: &str, squash: bool) -> io::Result<Value> {
        if self.token.is_none() || !valid_check_head(head) {
            return Err(invalid(
                "Select an authenticated GitLab account and a full source commit SHA",
            ));
        }
        let iid = self.iid(Resource::MergeRequest, id)?;
        let project = self.project_id()?;
        let mut pinned = self.clone();
        pinned
            .base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        pinned.confirm_merge(
            project,
            iid,
            Merge {
                method: if squash {
                    MergeMethod::Squash
                } else {
                    MergeMethod::Merge
                },
                expected: Some(head),
                verify_fork: None,
            },
            || Ok(()),
            || {},
        )
    }
    fn confirm_merge(
        &self,
        project: u64,
        iid: u64,
        request: Merge<'_>,
        guard: impl Fn() -> io::Result<()>,
        invalidate: impl FnOnce(),
    ) -> io::Result<Value> {
        if matches!(request.method, MergeMethod::Rebase) {
            return Err(invalid(
                "Rebase requires a change to the source branch and is unavailable through this grant",
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        let check = || {
            guard()?;
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "GitLab merge confirmation expired",
                ));
            }
            Ok(())
        };
        let read = || self.checked_mr(project, iid, &check);
        let before = read()?;
        let head = before["sha"]
            .as_str()
            .ok_or_else(|| invalid("Missing source commit"))?;
        if request
            .expected
            .is_some_and(|s| !head.eq_ignore_ascii_case(s))
        {
            return Err(invalid(
                "The merge request source commit changed. Refresh before merging",
            ));
        }
        let source = before["source_project_id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("The merge request source project is unavailable"))?;
        let source_branch = string(&before["source_branch"], 1024)?;
        let fork = request.verify_fork.filter(|_| source != project);
        let keeps_fork = |row: &Value| {
            fork.is_none()
                || (row["should_remove_source_branch"] == false
                    && row["force_remove_source_branch"] == false)
        };
        let check_fork = |row: &Value| {
            if let Some(verify) = fork {
                if !keeps_fork(row) {
                    return Err(invalid(
                        "Cannot confirm the source fork branch will be preserved",
                    ));
                }
                verify(source, source_branch, head)?;
            }
            Ok(())
        };
        check_fork(&before)?;
        string(&before["target_branch"], 1024)?;
        let same = |v: &Value| {
            [
                "id",
                "iid",
                "project_id",
                "target_project_id",
                "source_project_id",
                "source_branch",
                "target_branch",
                "sha",
            ]
            .into_iter()
            .all(|k| before[k] == v[k])
        };
        let squash = matches!(request.method, MergeMethod::Squash);
        let confirmed = |v: &Value| {
            v["state"] == "merged"
                && (!squash
                    || v["squash_commit_sha"]
                        .as_str()
                        .is_some_and(valid_check_head))
        };
        let unconfirmed = || {
            io::Error::other(
                "GitLab did not confirm this merge request and source revision were merged as requested. Check mr show before retrying.",
            )
        };
        check()?;
        if confirmed(&before) {
            return Ok(before);
        }
        let eligible = |v: &Value| {
            v["state"] == "opened" && v["draft"] != true && v["work_in_progress"] != true
        };
        if !eligible(&before) {
            return Err(unconfirmed());
        }
        let now = read()?;
        if !same(&now) || !eligible(&now) {
            return Err(invalid("The merge request changed. Refresh before merging"));
        }
        check_fork(&now)?;
        check()?;
        let write = self.submit_merge(iid, head, squash, fork.is_some());
        let result = (|| {
            match write {
                Ok(receipt) => {
                    self.card(&receipt, project, Resource::MergeRequest, iid)
                        .map_err(|_| unconfirmed())?;
                    if !same(&receipt)
                        || !keeps_fork(&receipt)
                        || !matches!(
                            receipt["state"].as_str(),
                            Some("opened" | "locked" | "merged")
                        )
                    {
                        return Err(unconfirmed());
                    }
                }
                // A broken or incomplete response, including a gateway error, can follow a completed merge.
                Err(e) => {
                    if e.get_ref()
                        .and_then(|cause| cause.downcast_ref::<super::super::HttpFailure>())
                        .is_some_and(|status| status.0 < 500)
                    {
                        return Err(e);
                    }
                }
            }
            // Poll reads only. An accepted merge may still be opened or locked until its worker runs.
            for delay in [0, 250, 750, 1500, 2500] {
                std::thread::sleep(Duration::from_millis(delay));
                let after = read().map_err(|_| unconfirmed())?;
                check()?;
                if !same(&after) {
                    return Err(unconfirmed());
                }
                if confirmed(&after) {
                    check_fork(&after)?;
                    check()?;
                    return Ok(after);
                }
                if !matches!(after["state"].as_str(), Some("opened" | "locked"))
                    || after["merge_error"].as_str().is_some_and(|e| !e.is_empty())
                {
                    break;
                }
            }
            Err(unconfirmed())
        })();
        // Invalidate after polling, so a branch read during the background job cannot outlive confirmation.
        invalidate();
        result
    }
    fn submit_merge(
        &self,
        iid: u64,
        head: &str,
        squash: bool,
        keep_fork: bool,
    ) -> io::Result<Value> {
        let mut payload = json!({"sha":head});
        if keep_fork {
            payload["should_remove_source_branch"] = false.into();
        }
        if squash {
            payload["squash"] = true.into();
        }
        self.object(
            Method::PUT,
            &["merge_requests", &iid.to_string(), "merge"],
            Some(payload),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::{Url, header::HeaderValue};
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };

    #[test]
    fn background_squash_polls_the_numeric_target_and_never_resends_the_put() {
        run_merge_case(false, false);
    }
    #[test]
    fn a_provider_head_conflict_is_never_overridden_or_retried() {
        run_merge_case(true, false);
    }
    #[test]
    fn fork_squash_pins_the_source_before_submission_and_after_merge() {
        run_merge_case(false, true);
    }
    fn run_merge_case(conflict: bool, fork: bool) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let until = Instant::now() + Duration::from_secs(15);
        let addr = listener.local_addr().unwrap();
        let base = Url::parse(&format!("http://{addr}/api/v4/projects/team%2Frepo")).unwrap();
        let api = GitLab {
            instance: Url::parse("https://gitlab.com/").unwrap(),
            client: crate::api::client().unwrap(),
            base,
            project: "team/repo".into(),
            token: Some(HeaderValue::from_static("fixture")),
        };
        let head = "c".repeat(40);
        let paths = std::thread::scope(|scope| {
            let worker = scope.spawn(|| serve(listener, &head, until, conflict, fork));
            let result = if fork {
                let id = api.project_id().unwrap();
                let mut pinned = api.clone();
                pinned
                    .base
                    .path_segments_mut()
                    .unwrap()
                    .pop()
                    .push(&id.to_string());
                let checked = std::cell::Cell::new(0);
                let verify = |id, name: &str, actual: &str| {
                    assert_eq!((id, name, actual), (117, "feature", head.as_str()));
                    checked.set(checked.get() + 1);
                    Ok(())
                };
                let result = pinned.confirm_merge(
                    id,
                    7,
                    Merge {
                        method: MergeMethod::Squash,
                        expected: Some(&head),
                        verify_fork: Some(&verify),
                    },
                    || Ok(()),
                    || {},
                );
                assert_eq!(checked.get(), 3);
                result
            } else {
                api.merge("!7", &head, true)
            };
            if conflict {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            } else {
                assert_eq!(result.unwrap()["squash_commit_sha"], "b".repeat(40));
            }
            worker.join().unwrap()
        });
        assert_eq!(paths.iter().filter(|m| *m == "PUT").count(), 1);
    }

    fn serve(
        listener: TcpListener,
        head: &str,
        until: Instant,
        conflict: bool,
        fork: bool,
    ) -> Vec<String> {
        let mut records = Vec::new();
        // Resolve the project, preflight twice, submit once and then poll the queued job.
        let requests = if conflict { 6 } else { 10 };
        for step in 0..requests {
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("Missing request at step {step}: {e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut start = String::new();
            reader.read_line(&mut start).unwrap();
            let words: Vec<_> = start.split_whitespace().take(2).collect();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                if let Some((k, v)) = header.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut row = json!({
                "id":200, "iid":7, "project_id":19, "source_project_id":19, "target_project_id":19,
                "source_branch":"feature", "target_branch":"main", "sha":head, "title":"Review",
                "web_url":"https://gitlab.com/team/repo/-/merge_requests/7", "state":"opened"
            });
            let mut expected = json!({"sha":head, "squash":true});
            if fork {
                row["source_project_id"] = 117.into();
                row["should_remove_source_branch"] = false.into();
                row["force_remove_source_branch"] = false.into();
                expected["should_remove_source_branch"] = false.into();
            }
            let mut status = "200 OK";
            if words[0] == "PUT" {
                assert_eq!(words[1], "/api/v4/projects/19/merge_requests/7/merge");
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
                if conflict {
                    status = "409 Conflict";
                }
            } else if words[1].ends_with("merge_requests/7") {
                assert_eq!(words[1], "/api/v4/projects/19/merge_requests/7");
                if step == 9 {
                    row["state"] = "merged".into();
                    row["squash_commit_sha"] = "b".repeat(40).into();
                }
            } else {
                assert!(
                    words[1] == "/api/v4/projects/19"
                        || step == 0 && words[1] == "/api/v4/projects/team%2Frepo"
                );
                row = json!({"id":19,"path_with_namespace":"team/repo"});
            }
            records.push(words[0].to_owned());
            let json = row.to_string();
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                json.len()
            )
            .unwrap();
        }
        records
    }
}
