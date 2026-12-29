//! GitLab API client bound to the selected account instance and worktree.
mod attachment;
mod field_updates;
mod instance;
mod manage;
pub mod quota;
pub mod selected_item;
mod stack_api;
pub use instance::instance_origin;
pub(crate) use stack_api::ReviewStackApi;
mod pipeline;
mod work_items;
use crate::{
    api, canonical_path, git,
    index::remote::{Online, reading, review_head},
    invalid,
};
pub use manage::Edit;
use reqwest::{
    Method, Url,
    blocking::{Client, Response},
    header::{ACCEPT, CONTENT_TYPE, HeaderValue},
};
use serde_json::{Value, json};
use std::{io, path::Path};

const BODY_LIMIT: usize = crate::github::MAX_REVIEW_BODY;
#[derive(Debug)]
pub(crate) struct HttpFailure(pub u16);
impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GitLab returned HTTP {}", self.0)
    }
}
impl std::error::Error for HttpFailure {}

#[derive(Clone)]
pub struct GitLab {
    client: Client,
    instance: Url,
    base: Url,
    project: String,
    token: Option<HeaderValue>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Resource {
    Issue,
    MergeRequest,
}
impl Resource {
    fn segment(self) -> &'static str {
        match self {
            Self::Issue => "issues",
            Self::MergeRequest => "merge_requests",
        }
    }
}
#[derive(Clone, Copy)]
pub struct Page {
    pub page: u32,
    pub limit: u32,
}
pub struct Position {
    pub base_sha: String,
    pub start_sha: String,
    pub head_sha: String,
    pub new_path: String,
    pub old_path: Option<String>,
    pub new_line: u32,
}

impl Position {
    fn fields(&self) -> io::Result<Value> {
        for value in [&self.base_sha, &self.start_sha, &self.head_sha] {
            sha(value)?;
        }
        let old = self.old_path.as_deref().unwrap_or(&self.new_path);
        if self.new_line == 0
            || [old, &self.new_path].iter().any(|s| {
                s.len() > 4096
                    || s.contains('\0')
                    || s.split('/').any(|part| matches!(part, "" | "." | ".."))
            })
        {
            return Err(invalid(
                "A positive new line and relative Git paths are required",
            ));
        }
        Ok(
            json!({"position_type":"text","base_sha":self.base_sha,"start_sha":self.start_sha,"head_sha":self.head_sha,"old_path":old,"new_path":self.new_path,"new_line":self.new_line}),
        )
    }
}

fn body(s: &str, empty: bool) -> io::Result<()> {
    if s.len() > BODY_LIMIT || s.contains('\0') || (!empty && s.trim().is_empty()) {
        return Err(invalid(
            "Provide nonempty UTF-8 text up to 64 KiB (issue descriptions may be empty)",
        ));
    }
    Ok(())
}
fn sha(s: &str) -> io::Result<()> {
    if s.len() != 40 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Provide a full 40-digit GitLab commit SHA"));
    }
    Ok(())
}
fn discussion_id(s: &str) -> io::Result<()> {
    if s.is_empty()
        || s.len() > 255
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid("Provide a GitLab discussion ID, not a URL"));
    }
    Ok(())
}
impl GitLab {
    pub fn for_worktree(path: &Path) -> io::Result<Self> {
        Self::for_selection(path, None, None)
    }

    pub fn for_selection(
        path: &Path,
        host: Option<&str>,
        project_ref: Option<&str>,
    ) -> io::Result<Self> {
        let (instance, token) = instance::credentials(path, host)?;
        let output = git::git(&canonical_path(path)?)
            .args(["remote", "get-url", "origin"])
            .output()?;
        let raw = std::str::from_utf8(&output.stdout)
            .ok()
            .filter(|_| output.status.success())
            .ok_or_else(|| {
                invalid("Git origin does not identify a project on the selected GitLab instance")
            })?;
        let mut api = Self::from_origin(instance, token, raw.trim_end_matches(['\r', '\n']))?;
        if let Some(reference) = project_ref {
            api.select_project(reference)?;
        }
        Ok(api)
    }

    fn from_origin(instance: Url, token: Option<HeaderValue>, raw: &str) -> io::Result<Self> {
        let project = instance::remote_project(&instance, raw).ok_or_else(|| {
            invalid("Git origin does not identify a project on the selected GitLab instance")
        })?;
        let mut base = instance
            .join("api/v4/projects/")
            .map_err(io::Error::other)?;
        base.path_segments_mut()
            .unwrap()
            .pop_if_empty()
            .push(&project);
        Ok(Self {
            client: api::client()?,
            instance,
            base,
            project,
            token,
        })
    }
    /// Resolve a project-local IID independently of the global API record id.
    pub fn iid(&self, resource: Resource, selector: &str) -> io::Result<u64> {
        let invalid_iid = || {
            invalid(
                "Expected a positive project IID or an issue/merge request URL for the selected GitLab project",
            )
        };
        let selector = selector.trim();
        let numeric = |s: &str| {
            if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
                s.parse::<u64>().ok().filter(|&n| n > 0)
            } else {
                None
            }
        };
        let mark = if resource == Resource::Issue {
            '#'
        } else {
            '!'
        };
        if let Some(n) = numeric(selector.strip_prefix(mark).unwrap_or(selector)) {
            return Ok(n);
        }
        let url = Url::parse(selector).map_err(|_| invalid_iid())?;
        if url.origin() != self.instance.origin()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid_iid());
        }
        let (project, target) = url
            .path()
            .trim_start_matches('/')
            .split_once("/-/")
            .ok_or_else(invalid_iid)?;
        let mut path = target.split('/');
        let kind = path.next().unwrap_or_default();
        if !project.eq_ignore_ascii_case(&self.project)
            || !(kind == resource.segment()
                || (kind == "work_items" && resource == Resource::Issue))
        {
            return Err(invalid_iid());
        }
        path.next().and_then(numeric).ok_or_else(invalid_iid)
    }
    fn url(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .unwrap()
            .extend(segments.iter().copied());
        url
    }
    fn request(&self, method: Method, url: Url, payload: Option<Value>) -> io::Result<Response> {
        if url.origin() != self.base.origin()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid("GitLab request would leave the selected instance"));
        }
        if method != Method::GET && self.token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Set GITLAB_TOKEN to write to GitLab",
            ));
        }
        let mut request = self
            .client
            .request(method, url)
            .header(ACCEPT, "application/json");
        if let Some(token) = &self.token {
            request = request.header("PRIVATE-TOKEN", token.clone());
        }
        if let Some(data) = payload {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(serde_json::to_vec(&data)?);
        }
        request.send().map_err(io::Error::other)
    }
    fn send(&self, method: Method, url: Url, payload: Option<Value>) -> io::Result<Response> {
        let response = self.request(method, url, payload)?;

        if !response.status().is_success() {
            let kind = match response.status().as_u16() {
                401 | 403 => io::ErrorKind::PermissionDenied,
                400 | 422 => io::ErrorKind::InvalidInput,
                404 => io::ErrorKind::NotFound,
                409 => io::ErrorKind::AlreadyExists,
                _ => io::ErrorKind::Other,
            };
            return Err(io::Error::new(
                kind,
                HttpFailure(response.status().as_u16()),
            ));
        }
        Ok(response)
    }
    fn object(
        &self,
        method: Method,
        segments: &[&str],
        payload: Option<Value>,
    ) -> io::Result<Value> {
        let data: Value = api::read_json(self.send(method, self.url(segments), payload)?)?;
        if !data.is_object() {
            return Err(invalid("Expected a GitLab API object"));
        }
        // An explicit project reference was resolved once and pinned to a numeric REST project.
        if let [resource, _iid] = segments
            && matches!(*resource, "issues" | "merge_requests")
            && let Some(expected) = self
                .base
                .path_segments()
                .and_then(|mut path| path.next_back())
                .and_then(|s| s.parse::<u64>().ok())
            && data["project_id"].as_u64() != Some(expected)
        {
            return Err(invalid(
                "GitLab returned an issue or merge request from a different project",
            ));
        }
        Ok(data)
    }
    fn page(&self, mut url: Url, page: Page) -> io::Result<Value> {
        if page.page == 0 || !(1..=100).contains(&page.limit) {
            return Err(invalid(
                "Use a positive page number and a limit between 1 and 100",
            ));
        }
        url.query_pairs_mut()
            .append_pair("page", &page.page.to_string())
            .append_pair("per_page", &page.limit.to_string());
        let response = self.send(Method::GET, url, None)?;
        let header = |key: &str| {
            response
                .headers()
                .get(key)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
        };
        let total = header("x-total");
        let pages = header("x-total-pages");
        let has_next_header = response.headers().contains_key("x-next-page");
        let next_header = header("x-next-page");
        let items: Vec<Value> = api::read_json(response)?;
        let next = if has_next_header {
            next_header.filter(|n| *n > u64::from(page.page))
        } else if pages.map_or(items.len() >= page.limit as usize, |p| {
            p > u64::from(page.page)
        }) {
            Some(u64::from(page.page) + 1)
        } else {
            None
        };
        Ok(
            json!({"items":items,"page":page.page,"perPage":page.limit,"nextPage":next,"totalCount":total,"totalPages":pages}),
        )
    }

    pub fn list(
        &self,
        resource: Resource,
        state: &str,
        search: Option<&str>,
        page: Page,
    ) -> io::Result<Value> {
        let mut url = self.url(&[resource.segment()]);
        let mut q = url.query_pairs_mut();
        q.append_pair("scope", "all")
            .append_pair("order_by", "updated_at")
            .append_pair("sort", "desc");
        match state {
            "all" => (),
            "opened" | "closed" => {
                q.append_pair("state", state);
            }
            "merged" if resource == Resource::MergeRequest => {
                q.append_pair("state", state);
            }
            _ => return Err(invalid("Invalid list state for this GitLab resource")),
        }
        if let Some(s) = search {
            if s.len() > 1024 {
                return Err(invalid("Search query exceeds 1024 bytes"));
            }
            q.append_pair("search", s);
        }
        drop(q);
        self.page(url, page)
    }
    pub fn show(&self, r: Resource, id: &str) -> io::Result<Value> {
        let iid = self.iid(r, id)?;
        let value = self.object(Method::GET, &[r.segment(), &iid.to_string()], None)?;
        if value["iid"].as_u64() != Some(iid) {
            return Err(invalid("GitLab returned a different project IID"));
        }
        Ok(value)
    }
    /// The number and head commit of a merge request, which must still be what was reviewed.
    fn merge_request_head(
        &self,
        url: &str,
        reviewed: Option<&str>,
    ) -> io::Result<(std::num::NonZeroU32, String)> {
        let item = self.show(Resource::MergeRequest, url)?;
        let number = item["iid"].as_u64().and_then(|n| u32::try_from(n).ok());
        let number = number.and_then(std::num::NonZeroU32::new);
        let (Some(number), Some(head)) = (number, item["sha"].as_str()) else {
            return Err(invalid(
                "GitLab did not name the commit of this merge request.",
            ));
        };
        if reviewed.is_some_and(|sha| !sha.eq_ignore_ascii_case(head)) {
            return Err(invalid(
                "The merge request changed. Refresh it in Tasks before creating a workspace.",
            ));
        }
        Ok((number, head.to_owned()))
    }
    /// Fetches the reviewed commit of a merge request of `origin`, from a fork too, and
    /// returns it. The remote must name the same project before and after. `online` can stop it.
    pub fn fetch_merge_request_head(
        profile: &Path,
        path: &Path,
        url: &str,
        reviewed: Option<&str>,
        online: &Online,
    ) -> io::Result<String> {
        let (at, address) = (path.to_owned(), url.to_owned());
        let expected = reviewed.map(str::to_owned);
        let (number, head) = reading(online, move || {
            Self::for_worktree(&at)?.merge_request_head(&address, expected.as_deref())
        })?;
        let (_, fetched) = review_head(profile, path, "origin", "mr", number, online)?;
        Self::for_worktree(path)?.iid(Resource::MergeRequest, url)?;
        if !fetched.eq_ignore_ascii_case(&head) {
            return Err(invalid(
                "The merge request changed during the fetch. Refresh it in Tasks.",
            ));
        }
        Ok(fetched)
    }
    pub fn create_merge_request(
        &self,
        head: &str,
        base: &str,
        title: &str,
        description: &str,
        draft: bool,
    ) -> io::Result<Value> {
        let title = title.trim();
        let title = if draft {
            format!("Draft: {title}")
        } else {
            title.to_owned()
        };
        if title.trim_start_matches("Draft: ").trim().is_empty()
            || title.chars().count() > 255
            || title.chars().any(char::is_control)
        {
            return Err(invalid(
                "Expected a merge request title of up to 255 characters",
            ));
        }
        body(description, true)?;
        let value=self.object(Method::POST,&["merge_requests"],Some(json!({"source_branch":head,"target_branch":base,"title":title,"description":description})))?;
        if value["iid"].as_u64().is_none()
            || value["source_branch"] != head
            || value["target_branch"] != base
        {
            return Err(invalid(
                "GitLab returned a different merge request. Check open merge requests before retrying.",
            ));
        }
        Ok(value)
    }
    pub fn create_issue(&self, title: &str, description: &str) -> io::Result<Value> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 255 || title.chars().any(char::is_control) {
            return Err(invalid(
                "Provide a single-line issue title of up to 255 characters",
            ));
        }
        body(description, true)?;
        let value = self.object(
            Method::POST,
            &["issues"],
            Some(json!({"title":title,"description":description})),
        )?;
        if value["iid"].as_u64().is_none_or(|iid| iid == 0) {
            return Err(invalid("GitLab issue response is missing its project IID"));
        }
        Ok(value)
    }
    pub fn comment(&self, r: Resource, id: &str, text: &str) -> io::Result<Value> {
        body(text, false)?;
        self.object(
            Method::POST,
            &[r.segment(), &self.iid(r, id)?.to_string(), "notes"],
            Some(json!({"body":text})),
        )
    }
    pub fn discussions(&self, r: Resource, id: &str, page: Page) -> io::Result<Value> {
        self.page(
            self.url(&[r.segment(), &self.iid(r, id)?.to_string(), "discussions"]),
            page,
        )
    }
    pub fn discuss(&self, id: &str, text: &str, position: Option<Position>) -> io::Result<Value> {
        body(text, false)?;
        let mut payload = json!({"body":text});
        if let Some(p) = position {
            payload["position"] = p.fields()?;
        }
        self.object(
            Method::POST,
            &[
                "merge_requests",
                &self.iid(Resource::MergeRequest, id)?.to_string(),
                "discussions",
            ],
            Some(payload),
        )
    }
    pub fn reply(&self, id: &str, discussion: &str, text: &str) -> io::Result<Value> {
        discussion_id(discussion)?;
        body(text, false)?;
        self.object(
            Method::POST,
            &[
                "merge_requests",
                &self.iid(Resource::MergeRequest, id)?.to_string(),
                "discussions",
                discussion,
                "notes",
            ],
            Some(json!({"body":text})),
        )
    }
    pub fn resolve(&self, id: &str, discussion: &str, resolved: bool) -> io::Result<Value> {
        discussion_id(discussion)?;
        self.object(
            Method::PUT,
            &[
                "merge_requests",
                &self.iid(Resource::MergeRequest, id)?.to_string(),
                "discussions",
                discussion,
            ],
            Some(json!({"resolved":resolved})),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        process::Command,
    };

    struct Received {
        method: String,
        url: Url,
        body: Value,
    }
    fn exchange(
        status: &str,
        headers: &str,
        response: Value,
        call: impl FnOnce(&GitLab) -> io::Result<Value>,
    ) -> (io::Result<Value>, Received) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = Url::parse(&format!(
            "http://{addr}/api/v4/projects/team%2Fsub%2Fproject"
        ))
        .unwrap();
        let api = GitLab {
            instance: instance_origin("gitlab.com").unwrap(),
            client: api::client().unwrap(),
            base,
            project: "team/sub/project".into(),
            token: Some(HeaderValue::from_static("fixture-only")),
        };
        std::thread::scope(|scope| {
            let incoming=scope.spawn(move || {
                let (mut conn,_)=listener.accept().unwrap();
                let mut reader=BufReader::new(&mut conn);
                let mut first=String::new();reader.read_line(&mut first).unwrap();
                let mut words=first.split_whitespace();
                let method=words.next().unwrap().to_owned();
                let url=Url::parse(&format!("http://{addr}{}",words.next().unwrap())).unwrap();
                let mut len=0usize;let mut token=false;
                loop{let mut line=String::new();reader.read_line(&mut line).unwrap();
                    if line=="\r\n"{break;}
                    let (k,v)=line.trim_end().split_once(':').unwrap();
                    if k.eq_ignore_ascii_case("content-length"){len=v.trim().parse().unwrap();}
                    if k.eq_ignore_ascii_case("private-token"){token=v.trim()=="fixture-only";}
                }
                assert!(token);
                let mut body=vec![0;len];reader.read_exact(&mut body).unwrap();
                let response=response.to_string();
                write!(conn,"HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n{}",response.len(),response).unwrap();
                Received{method,url,body:if body.is_empty(){Value::Null}else{serde_json::from_slice(&body).unwrap()}}
            });
            let result = call(&api);
            (result, incoming.join().unwrap())
        })
    }
    #[test]
    fn a_merge_request_head_must_be_the_commit_that_was_reviewed() {
        let sha = "a".repeat(40);
        let url = "https://gitlab.com/team/sub/project/-/merge_requests/7";
        let read = |value: Value, url: &str, reviewed: Option<&str>| {
            let (result, request) = exchange("200 OK", "", value, |api| {
                let (number, head) = api.merge_request_head(url, reviewed)?;
                Ok(json!([number.get(), head]))
            });
            assert_eq!(request.method, "GET");
            result
        };
        let item = json!({"iid":7,"sha":sha});
        for reviewed in [None, Some(&*sha)] {
            assert_eq!(read(item.clone(), url, reviewed).unwrap(), json!([7, sha]));
        }
        let error = read(item, url, Some(&"b".repeat(40))).unwrap_err();
        assert!(error.to_string().contains("changed"));
        assert!(read(json!({"iid":7,"sha":null}), url, None).is_err());
    }

    #[test]
    fn create_review_posts_to_the_selected_project_and_checks_the_returned_branches() {
        let value = json!({"iid":4,"source_branch":"topic","target_branch":"main"});
        let (result, request) = exchange("201 Created", "", value, |g| {
            g.create_merge_request("topic", "main", "Review this", "description", true)
        });
        assert_eq!(result.unwrap()["iid"], 4);
        assert_eq!(request.method, "POST");
        assert!(
            request
                .url
                .path()
                .ends_with("/projects/team%2Fsub%2Fproject/merge_requests")
        );
        assert_eq!(request.body["title"], "Draft: Review this");
        let (mismatch, _) = exchange(
            "201 Created",
            "",
            json!({"iid":4,"source_branch":"else","target_branch":"main"}),
            |g| g.create_merge_request("topic", "main", "title", "", false),
        );
        assert!(mismatch.is_err());
    }
    #[test]
    fn origin_and_iids_bind_to_the_selected_gitlab_project() {
        let tmp = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(tmp.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&[
            "remote",
            "add",
            "origin",
            "git@gitlab.com:team/sub/project.git",
        ]);
        let api = GitLab::for_worktree(tmp.path()).unwrap();
        assert_eq!(
            api.base.as_str(),
            "https://gitlab.com/api/v4/projects/team%2Fsub%2Fproject"
        );
        assert_eq!(api.iid(Resource::Issue, "#42").unwrap(), 42);
        assert_eq!(
            api.iid(
                Resource::MergeRequest,
                "https://gitlab.com/team/sub/project/-/merge_requests/42"
            )
            .unwrap(),
            42
        );
        assert_eq!(
            api.iid(
                Resource::Issue,
                "https://gitlab.com/team/sub/project/-/work_items/42#note_20"
            )
            .unwrap(),
            42
        );
        assert_eq!(
            api.iid(
                Resource::MergeRequest,
                "https://gitlab.com/team/sub/project/-/merge_requests/42/diffs?view=inline"
            )
            .unwrap(),
            42
        );
        for s in [
            "0",
            "-1",
            "!42",
            "../42",
            "https://gitlab.com/other/project/-/issues/42",
        ] {
            assert!(api.iid(Resource::Issue, s).is_err());
        }
        for s in [
            "https://gitlab.com.example/group/repo",
            "https://gitlab.com@sample.test/group/repo",
            "ssh://git@sample.test/group/repo",
            "https://gitlab.com/a/%2f",
            "https://gitlab.com/group/../z",
        ] {
            assert!(instance::remote_project(&instance_origin("gitlab.com").unwrap(), s).is_none());
        }
        git(&[
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/group/repo",
        ]);
        assert!(GitLab::for_worktree(tmp.path()).is_err());
    }
    #[test]
    fn pages_details_notes_and_commit_pinned_merge_use_native_rest_contracts() {
        use Resource::{Issue, MergeRequest};
        let page = Page { page: 2, limit: 1 };
        let (result, req) = exchange(
            "200 OK",
            "X-Next-Page: 3\r\nX-Total: 7\r\nX-Total-Pages: 7\r\n",
            json!([{"iid":6,"id":88}]),
            |api| api.list(Issue, "opened", Some("a & b"), page),
        );
        let result = result.unwrap();
        assert_eq!(result["nextPage"], 3);
        assert_eq!(result["totalCount"], 7);
        assert_eq!(result["items"][0]["iid"], 6);
        assert_eq!(req.method, "GET");
        assert_eq!(
            req.url.path(),
            "/api/v4/projects/team%2Fsub%2Fproject/issues"
        );
        let q = req
            .url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(q["page"], "2");
        assert_eq!(q["per_page"], "1");
        assert_eq!(q["state"], "opened");
        assert_eq!(q["search"], "a & b");
        let (result, req) = exchange("200 OK", "X-Next-Page: \r\n", json!([{"iid":7}]), |api| {
            api.list(MergeRequest, "all", None, page)
        });
        assert_eq!(result.unwrap()["nextPage"], Value::Null);
        assert!(req.url.path().ends_with("/merge_requests"));
        assert!(!req.url.as_str().contains("state="));
        for (kind, suffix) in [(Issue, "issues"), (MergeRequest, "merge_requests")] {
            let (result, req) = exchange("200 OK", "", json!({"iid":7,"id":990}), |api| {
                api.show(kind, "7")
            });
            assert_eq!(result.unwrap()["id"], 990);
            assert!(req.url.path().ends_with(&format!("/{suffix}/7")));
            let (result, req) = exchange("201 Created", "", json!({"id":51}), |api| {
                api.comment(kind, "7", "multiline\nbody")
            });
            assert_eq!(result.unwrap()["id"], 51);
            assert!(req.url.path().ends_with(&format!("/{suffix}/7/notes")));
            assert_eq!(req.body, json!({"body":"multiline\nbody"}));
        }
        let (result, req) = exchange(
            "201 Created",
            "",
            json!({"iid":7,"web_url":"fixture"}),
            |api| api.create_issue("  제목  ", "body\n"),
        );
        assert_eq!(result.unwrap()["iid"], 7);
        assert_eq!(req.method, "POST");
        assert_eq!(req.body, json!({"title":"제목","description":"body\n"}));
        let (result, _) = exchange(
            "200 OK",
            "",
            json!([{"id":"thread","notes":[{"id":99}]}]),
            |a| a.discussions(MergeRequest, "7", page),
        );
        assert_eq!(result.unwrap()["items"][0]["id"], "thread");
        let sha = "abcde01234".repeat(4);
        let pos = Position {
            base_sha: sha.clone(),
            start_sha: sha.clone(),
            head_sha: sha.clone(),
            new_path: "new.rs".into(),
            old_path: Some("old.rs".into()),
            new_line: 4,
        };
        let (result, req) = exchange(
            "201 Created",
            "",
            json!({"id":"thread","notes":[{"id":99}]}),
            |api| api.discuss("!7", "review", Some(pos)),
        );
        result.unwrap();
        assert!(req.url.path().ends_with("/merge_requests/7/discussions"));
        assert_eq!(req.body["position"]["old_path"], "old.rs");
        assert_eq!(req.body["position"]["head_sha"], sha);
        assert_eq!(req.body["position"]["new_line"], 4);
        let (result, req) = exchange("201 Created", "", json!({"id":100}), |a| {
            a.reply("7", "thread", "reply")
        });
        result.unwrap();
        assert!(
            req.url
                .path()
                .ends_with("/merge_requests/7/discussions/thread/notes")
        );
        assert_eq!(req.body, json!({"body":"reply"}));
        let (result, req) = exchange("200 OK", "", json!({"id":"thread"}), |a| {
            a.resolve("7", "thread", true)
        });
        result.unwrap();
        assert_eq!(req.method, "PUT");
        assert_eq!(req.body, json!({"resolved":true}));
        let (result, _) = exchange(
            "307 Redirect",
            "Location: /forbidden-target\r\n",
            json!({}),
            |a| a.reply("7", "thread", "test"),
        );
        assert!(result.unwrap_err().to_string().contains("307"));
    }
}
