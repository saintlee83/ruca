//! Azure DevOps Services and explicitly selected HTTPS Server collections.
use super::{Layer, Pair, RepoId, Review, branch::BranchIdentity, positive, single::Hints};
use crate::{
    Project, Store,
    accounts::{self, Service},
    api, github, invalid,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Method, Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::{Value, json};
use std::{
    io,
    sync::{Mutex, OnceLock},
};
use uuid::Uuid;

#[derive(Debug)]
pub(super) struct HttpFailure(pub u16);
impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Azure DevOps returned HTTP {}", self.0)
    }
}
impl std::error::Error for HttpFailure {}
pub(super) struct Api {
    pub slug: String,
    site: Url,
    project_name: String,
    repository: String,
    web: String,
    binding: (String, String, String),
    auth: HeaderValue,
    ids: OnceLock<(Uuid, Uuid)>,
    version: Mutex<(usize, bool)>,
}
fn part(v: &str) -> io::Result<String> {
    let b = v.as_bytes();
    for (i, c) in b.iter().enumerate() {
        if *c == b'%'
            && !b
                .get(i + 1..i + 3)
                .is_some_and(|v| v.iter().all(u8::is_ascii_hexdigit))
        {
            return Err(invalid("Malformed Azure URL encoding"));
        }
    }
    let s = percent_encoding::percent_decode_str(v)
        .decode_utf8()
        .map_err(|_| invalid("Invalid Azure project path"))?;
    if s.is_empty()
        || s.trim() != s
        || s.len() > 255
        || s == "."
        || s == ".."
        || s.chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '%'))
    {
        return Err(invalid("Invalid Azure project path segment"));
    }
    Ok(s.into_owned())
}
fn parts(s: &str) -> io::Result<Vec<String>> {
    s.trim_end_matches('/').split('/').map(part).collect()
}
fn append(url: &Url, segments: &[&str]) -> Url {
    let mut u = url.clone();
    u.path_segments_mut()
        .unwrap()
        .pop_if_empty()
        .extend(segments.iter().copied());
    u
}
fn selected(value: &str) -> io::Result<Url> {
    let raw = value
        .strip_prefix("https://")
        .ok_or_else(|| invalid("Select an HTTPS Azure organization or collection"))?
        .trim_end_matches('/');
    let (h, path) = raw.split_once('/').unwrap_or((raw, ""));
    let root = api::https_authority(h)?;
    let prefix = if path.is_empty() {
        vec![]
    } else {
        parts(path)?
    };
    if root.host_str() == Some("dev.azure.com") && (prefix.len() != 1 || !org(&prefix[0])) {
        return Err(invalid("Choose one Azure DevOps organization"));
    }
    Ok(append(
        &root,
        &prefix.iter().map(String::as_str).collect::<Vec<_>>(),
    ))
}
fn org(v: &str) -> bool {
    (1..=50).contains(&v.len())
        && v.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && v.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
fn checkout(site: &Url, raw: &str) -> io::Result<(String, String)> {
    let host = site.host_str().unwrap_or("");
    let path = site.path().trim_matches('/');
    let prefix = if path.is_empty() {
        vec![]
    } else {
        parts(path)?
    };
    if let Some(rest) = raw
        .strip_prefix("git@ssh.dev.azure.com:v3/")
        .or_else(|| raw.strip_prefix("ssh://git@ssh.dev.azure.com/v3/"))
        .or_else(|| raw.strip_prefix("git@vs-ssh.visualstudio.com:v3/"))
        .or_else(|| raw.strip_prefix("ssh://git@vs-ssh.visualstudio.com/v3/"))
    {
        let mut seg = parts(rest.strip_suffix(".git").unwrap_or(rest))?;
        if seg.len() != 3
            || !org(&seg[0])
            || site.port().is_some()
            || !(host == "dev.azure.com"
                && prefix.len() == 1
                && seg[0].eq_ignore_ascii_case(&prefix[0])
                && raw.contains("@ssh.dev.azure.com")
                || host == format!("{}.visualstudio.com", seg[0].to_ascii_lowercase())
                    && prefix.is_empty()
                    && raw.contains("@vs-ssh.visualstudio.com"))
        {
            return Err(invalid(
                "SSH remote differs from the selected Azure organization",
            ));
        }
        let repo = seg.pop().unwrap();
        return Ok((seg.pop().unwrap(), repo));
    }
    let mut cleaned = raw.to_owned();
    if let Some(http) = raw.strip_prefix("https://")
        && let Some((authority, rest)) = http.split_once('/')
        && let Some((user, dest)) = authority.split_once('@')
    {
        if !org(user)
            || !(dest.eq_ignore_ascii_case("dev.azure.com")
                && prefix.first().is_some_and(|s| s.eq_ignore_ascii_case(user))
                || dest.eq_ignore_ascii_case(&format!("{user}.visualstudio.com")))
        {
            return Err(invalid("Unexpected Azure clone URL user information"));
        }
        cleaned = format!("https://{dest}/{rest}");
    }
    let path = api::checkout_remote_path(site, &cleaned).ok_or_else(|| {
        invalid("Choose a direct Azure origin under the selected HTTPS collection")
    })?;
    let seg = parts(path.strip_suffix(".git").unwrap_or(path))?;
    if seg.len() != prefix.len() + 3
        || !seg.starts_with(&prefix)
        || !seg[seg.len() - 2].eq_ignore_ascii_case("_git")
    {
        return Err(invalid(
            "Azure checkout and selected organization or collection differ",
        ));
    }
    Ok((seg[seg.len() - 3].clone(), seg[seg.len() - 1].clone()))
}
fn guid(v: &Value) -> io::Result<Uuid> {
    match RepoId::guid(v)? {
        RepoId::Uuid(id) => Ok(id),
        _ => unreachable!(),
    }
}
struct Response {
    data: Value,
    more: bool,
}
impl Api {
    pub fn pinned(store: &Store, p: &Project, origin: &str) -> io::Result<Self> {
        let (n, r) = accounts::primary_binding(Service::AzureDevOps, store, p)?
            .ok_or_else(|| invalid("Select an Azure DevOps account for the repository"))?;
        let env = r
            .site_env
            .ok_or_else(|| invalid("Select the Azure organization or collection"))?;
        let site = selected(&accounts::required(&env)?)?;
        let (project_name, repository) = checkout(&site, origin)?;
        let token = accounts::required(&r.token_env)?;
        if token.is_empty() || token.len() > 8192 || token.chars().any(char::is_whitespace) {
            return Err(invalid("Invalid Azure DevOps token"));
        }
        let raw = if r.azure_bearer {
            format!("Bearer {token}")
        } else {
            format!("Basic {}", STANDARD.encode(format!(":{token}")))
        };
        let mut auth = HeaderValue::from_str(&raw)
            .map_err(|_| invalid("Invalid Azure DevOps authorization"))?;
        auth.set_sensitive(true);
        let web = append(&site, &[&project_name, "_git", &repository]).to_string();
        Ok(Self {
            slug: format!("{project_name}/{repository}"),
            site,
            project_name,
            repository,
            web,
            binding: (n, r.token_env, env),
            auth,
            ids: OnceLock::new(),
            version: Mutex::new((0, false)),
        })
    }
    pub fn authenticated(&self) -> bool {
        true
    }
    pub fn same_named_account(&self, b: &Self) -> bool {
        self.site == b.site && self.auth == b.auth && self.binding == b.binding
    }
    pub fn same(&self, b: &Self) -> bool {
        self.slug == b.slug && self.same_named_account(b)
    }
    fn request(
        &self,
        path: &[&str],
        q: &[(&str, &str)],
        body: Option<Value>,
    ) -> io::Result<Response> {
        const VERSIONS: [&str; 3] = ["7.1", "6.1", "5.1"];
        let (project, repository) = self
            .ids
            .get()
            .map(|(p, r)| (p.to_string(), r.to_string()))
            .unwrap_or_else(|| (self.project_name.clone(), self.repository.clone()));
        let root = append(
            &self.site,
            &[&project, "_apis", "git", "repositories", &repository],
        );
        for _ in 0..4 {
            let (i, preview) = *self
                .version
                .lock()
                .map_err(|_| invalid("Azure version negotiation interrupted"))?;
            let mut u = append(&root, path);
            {
                let mut pairs = u.query_pairs_mut();
                pairs.extend_pairs(q.iter().copied());
                pairs.append_pair(
                    "api-version",
                    &format!("{}{}", VERSIONS[i], if preview { "-preview" } else { "" }),
                );
            }
            let mut req = api::client()?
                .request(
                    if body.is_some() {
                        Method::POST
                    } else {
                        Method::GET
                    },
                    u,
                )
                .header(AUTHORIZATION, &self.auth)
                .header("Accept", "application/json");
            if let Some(b) = &body {
                req = req.json(b);
            }
            let res = req.send().map_err(io::Error::other)?;
            let code = res.status().as_u16();
            if res.status().is_success() {
                let more = res
                    .headers()
                    .get("x-ms-continuationtoken")
                    .is_some_and(|v| !v.as_bytes().is_empty());
                return Ok(Response {
                    data: api::read_json(res)?,
                    more,
                });
            }
            if body.is_none() && code == 400 {
                let v = api::read_json::<Value>(res).unwrap_or(Value::Null);
                let mut ver = self
                    .version
                    .lock()
                    .map_err(|_| invalid("Azure version negotiation interrupted"))?;
                match v["typeKey"].as_str() {
                    Some("VssInvalidPreviewVersionException") if !preview => {
                        ver.1 = true;
                        continue;
                    }
                    Some("VssVersionOutOfRangeException") if i + 1 < VERSIONS.len() => {
                        ver.0 = ver.0.max(i + 1);
                        continue;
                    }
                    _ => (),
                }
            }
            return Err(io::Error::new(
                match code {
                    401 | 403 => io::ErrorKind::PermissionDenied,
                    404 => io::ErrorKind::NotFound,
                    409 => io::ErrorKind::AlreadyExists,
                    _ => io::ErrorKind::Other,
                },
                HttpFailure(code),
            ));
        }
        Err(invalid(
            "Could not negotiate a supported Azure DevOps API version",
        ))
    }
    pub fn project(&self) -> io::Result<(RepoId, Option<RepoId>, Option<String>)> {
        let v = self.request(&[], &[("includeParent", "true")], None)?.data;
        let ids = (guid(&v["project"]["id"])?, guid(&v["id"])?);
        if v["project"]["name"]
            .as_str()
            .is_none_or(|s| !s.eq_ignore_ascii_case(&self.project_name))
            || v["name"]
                .as_str()
                .is_none_or(|s| !s.eq_ignore_ascii_case(&self.repository))
            || self.ids.get_or_init(|| ids) != &ids
        {
            return Err(invalid("Selected Azure project or repository changed"));
        }
        let parent = v
            .get("parentRepository")
            .filter(|v| !v.is_null())
            .map(|v| RepoId::guid(&v["id"]))
            .transpose()?;
        Ok((
            RepoId::Uuid(ids.1),
            parent,
            v["defaultBranch"]
                .as_str()
                .and_then(|s| s.strip_prefix("refs/heads/"))
                .map(str::to_owned),
        ))
    }
    pub fn check_tip(&self, name: &str, id: &str) -> io::Result<()> {
        let filter = format!("heads/{name}");
        let expected = format!("refs/{filter}");
        let r = self.request(&["refs"], &[("filter", &filter), ("$top", "100")], None)?;
        let rows = r.data["value"]
            .as_array()
            .filter(|v| v.len() <= 100)
            .ok_or_else(|| invalid("Invalid Azure refs response"))?;
        let mut matched = rows.iter().filter(|v| v["name"] == expected);
        if !matched.next().is_some_and(|v| v["objectId"] == id) || matched.next().is_some() {
            return Err(invalid(
                "Azure branch tip differs from the approved checkout",
            ));
        }
        Ok(())
    }
    pub fn detail(&self, n: u64) -> io::Result<Value> {
        self.request(&["pullRequests", &n.to_string()], &[], None)
            .map(|v| v.data)
    }
    pub fn belongs(&self, v: &Value, src: RepoId, dst: RepoId, head: &str) -> bool {
        let Some((project, _)) = self.ids.get() else {
            return false;
        };
        if v["repository"]["id"] != dst
            || v["repository"]["project"]["id"] != RepoId::Uuid(*project)
        {
            return false;
        }
        let fork = &v["forkSource"];
        let source = if fork.is_null() {
            &v["repository"]["id"]
        } else {
            &fork["repository"]["id"]
        };
        source == &src && (head == "HEAD" || v["sourceRefName"] == format!("refs/heads/{head}"))
    }
    fn rows(&self, head: &str, src: RepoId, dst: RepoId) -> io::Result<Vec<Value>> {
        let r = self.request(
            &["pullRequests"],
            &[
                (
                    "searchCriteria.sourceRefName",
                    &format!("refs/heads/{head}"),
                ),
                ("searchCriteria.status", "all"),
                ("$top", "10"),
            ],
            None,
        )?;
        let mut rows = r.data["value"]
            .as_array()
            .filter(|v| v.len() <= 10)
            .ok_or_else(|| invalid("Invalid Azure PR list"))?
            .iter()
            .filter(|v| self.belongs(v, src, dst, head))
            .cloned()
            .collect::<Vec<_>>();
        rows.sort_by_key(|v| {
            let date = v["closedDate"]
                .as_str()
                .or_else(|| v["creationDate"].as_str())
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                .map(|t| t.as_millisecond())
                .unwrap_or(0);
            (
                v["status"] == "abandoned",
                std::cmp::Reverse(date),
                v["status"] != "active",
            )
        });
        Ok(rows)
    }
    pub fn list(&self, head: &str, open: bool, limit: usize) -> io::Result<Value> {
        let id = RepoId::Uuid(
            self.ids
                .get()
                .ok_or_else(|| invalid("Unbound Azure repository"))?
                .1,
        );
        Ok(Value::Array(
            self.rows(head, id, id)?
                .into_iter()
                .filter(|v| !open || v["status"] == "active")
                .take(limit)
                .collect(),
        ))
    }
    fn url(&self, v: &Value, n: u64) -> io::Result<String> {
        let url = format!("{}/pullrequest/{n}", self.web);
        if v["pullRequestId"] != n
            || v["_links"]["web"]["href"]
                .as_str()
                .is_some_and(|s| !s.trim_end_matches('/').eq_ignore_ascii_case(&url))
        {
            return Err(invalid("Invalid Azure PR identity or web URL"));
        }
        Ok(url)
    }
    pub fn create(&self, p: &Pair, l: &Layer) -> io::Result<Value> {
        let mut b = json!({"sourceRefName":format!("refs/heads/{}",p.head),"targetRefName":format!("refs/heads/{}",p.base),"title":l.title.trim(),"description":l.body});
        if l.draft {
            b["isDraft"] = true.into();
        }
        self.request(&["pullRequests"], &[], Some(b))
            .map(|v| v.data)
    }
    pub fn receipt(&self, v: &Value, p: &Pair, id: RepoId) -> io::Result<Review> {
        if !self.belongs(v, id, id, &p.head)
            || v["status"] != "active"
            || v["targetRefName"] != format!("refs/heads/{}", p.base)
            || v["lastMergeSourceCommit"]["commitId"] != p.head_oid
            || v["lastMergeTargetCommit"]["commitId"] != p.base_oid
        {
            return Err(invalid(
                "Azure PR returned different source, target or revision",
            ));
        }
        let n = positive(&v["pullRequestId"])?;
        Ok(Review {
            number: n,
            url: self.url(v, n)?,
        })
    }
    pub fn summary(
        &self,
        v: &Value,
        p: &Pair,
        id: RepoId,
        _linked: bool,
    ) -> io::Result<Option<Review>> {
        if !self.belongs(v, id, id, &p.head) {
            return Ok(None);
        }
        let n = positive(&v["pullRequestId"])?;
        Ok(Some(Review {
            number: n,
            url: self.url(v, n)?,
        }))
    }
    fn selected(
        &self,
        head: &str,
        src: RepoId,
        dst: RepoId,
        h: &Hints,
    ) -> io::Result<Option<Value>> {
        if head != "HEAD"
            && let Some(v) = self.rows(head, src, dst)?.into_iter().next()
        {
            let n = positive(&v["pullRequestId"])?;
            let row = self.detail(n)?;
            if row["pullRequestId"] != n
                || !self.belongs(&row, src, dst, head)
                || row["status"] != v["status"]
            {
                return Err(invalid("Azure PR changed during discovery"));
            }
            if row["status"] == "active"
                || h.linked == Some(n)
                || self.project()?.2.as_deref() != Some(head)
            {
                return Ok(Some(row));
            }
        }
        if let Some(n) = h.linked {
            match self.detail(n) {
                Ok(v) if v["pullRequestId"] == n && self.belongs(&v, src, dst, head) => {
                    return Ok(Some(v));
                }
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }
    pub fn existing(&self, p: &Pair, id: RepoId, h: &Hints) -> io::Result<Option<Review>> {
        match self.selected(&p.head, id, id, h)? {
            Some(v) => self.summary(&v, p, id, true),
            None => Ok(None),
        }
    }
    pub fn branch(&self, b: &BranchIdentity<'_>, h: &Hints) -> io::Result<Value> {
        match self.selected(b.name, b.source_id, b.target_id, h)? {
            Some(v) => self.projected(&v, b, positive(&v["pullRequestId"])?),
            None => Ok(Value::Null),
        }
    }
    fn statuses(&self, path: &[&str]) -> (Vec<Value>, bool) {
        let Ok(v) = self.request(path, &[], None) else {
            return (vec![], false);
        };
        let Some(rows) = v
            .data
            .as_array()
            .or_else(|| v.data["value"].as_array())
            .filter(|r| r.len() <= 1000)
        else {
            return (vec![], false);
        };
        (rows.clone(), !v.more)
    }
    pub fn projected(&self, v: &Value, b: &BranchIdentity<'_>, n: u64) -> io::Result<Value> {
        let super::provider::Forge::Azure(source) = &b.source.0 else {
            return Err(invalid("Different Azure source provider"));
        };
        let sha = v["lastMergeSourceCommit"]["commitId"]
            .as_str()
            .filter(|h| github::checks::valid_check_head(h))
            .ok_or_else(|| invalid("Azure PR head unavailable"))?;
        if !self.belongs(v, b.source_id, b.target_id, b.name) || b.name == "HEAD" && sha != b.oid {
            return Ok(Value::Null);
        }
        let title = v["title"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control))
            .ok_or_else(|| invalid("Invalid Azure PR title"))?;
        let state = match v["status"].as_str() {
            Some("completed") => "merged",
            Some("abandoned") => "closed",
            Some("active") if v["isDraft"] == true => "draft",
            Some("active") => "open",
            _ => return Err(invalid("Unknown Azure PR state")),
        };
        let merge = match v["mergeStatus"].as_str() {
            Some("succeeded") => "MERGEABLE",
            Some("conflicts") => "CONFLICTING",
            _ => "UNKNOWN",
        };
        b.check_time()?;
        let (pr, complete) = self.statuses(&["pullRequests", &n.to_string(), "statuses"]);
        let (statuses, complete) = if pr.is_empty() {
            let (items, done) = source.statuses(&["commits", sha, "statuses"]);
            (items, complete && done)
        } else {
            (pr, complete)
        };
        let sum = checks(&statuses);
        let mut out = json!({"provider":"azure-devops","number":n,"title":title,"url":self.url(v,n)?,"state":state,"updatedAt":v["closedDate"].as_str().or_else(||v["creationDate"].as_str()).unwrap_or(""),"status":if statuses.is_empty(){"neutral"}else{sum["state"].as_str().unwrap()},"mergeable":merge,"headSha":sha});
        if complete {
            out["checksSummary"] = sum;
        }
        b.check_time()?;
        let latest = self.detail(n)?;
        for k in [
            "pullRequestId",
            "repository",
            "forkSource",
            "sourceRefName",
            "lastMergeSourceCommit",
            "title",
            "status",
            "isDraft",
            "mergeStatus",
            "closedDate",
            "creationDate",
            "_links",
        ] {
            if latest[k] != v[k] {
                return Err(invalid("Azure PR changed during status lookup"));
            }
        }
        Ok(out)
    }
}
fn checks(rows: &[Value]) -> Value {
    let (mut passed, mut failed, mut cancelled, mut pending, mut neutral) = (0, 0, 0, 0, 0);
    for r in rows {
        match r["state"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "succeeded" | "success" => passed += 1,
            "failed" | "error" | "rejected" => failed += 1,
            "canceled" | "cancelled" => {
                cancelled += 1;
                failed += 1
            }
            "inprogress" | "in_progress" | "pending" | "queued" | "running" => pending += 1,
            _ => neutral += 1,
        }
    }
    let state = if rows.is_empty() {
        "none"
    } else if failed > 0 {
        "failure"
    } else if pending > 0 {
        "pending"
    } else if neutral == 0 {
        "success"
    } else {
        "neutral"
    };
    let mut sum = json!({"state":state,"total":rows.len(),"passed":passed,"failed":failed,"pending":pending,"neutral":neutral});
    if cancelled > 0 {
        sum["cancelled"] = cancelled.into();
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn common_cloud_clone_urls_are_bound_to_the_selected_organization() {
        let root = selected("https://dev.azure.com/fixture-org").unwrap();
        for url in [
            "https://fixture-org@dev.azure.com/fixture-org/Dev%20Team/_git/Main%20Repo",
            "ssh://git@ssh.dev.azure.com/v3/fixture-org/Dev%20Team/Main%20Repo",
            "git@ssh.dev.azure.com:v3/fixture-org/Dev%20Team/Main%20Repo",
        ] {
            assert_eq!(
                checkout(&root, url).unwrap(),
                ("Dev Team".into(), "Main Repo".into())
            );
        }
        for url in [
            "https://other@dev.azure.com/fixture-org/dev/_git/repo",
            "https://dev.azure.com/other/dev/_git/repo",
            "https://dev.azure.com/fixture-org/%2e%2e/_git/repo",
            "git@vs-ssh.visualstudio.com:v3/fixture-org/dev/repo",
            "https://dev.azure.com/fixture-org/a/_git/%2fextra",
        ] {
            assert!(checkout(&root, url).is_err(), "{url}");
        }
        let legacy = selected("https://fixture-org.visualstudio.com").unwrap();
        assert_eq!(
            checkout(
                &legacy,
                "git@vs-ssh.visualstudio.com:v3/fixture-org/Team/Repo"
            )
            .unwrap()
            .0,
            "Team"
        );
    }
    #[test]
    fn server_collections_ports_and_project_paths_are_exact() {
        let site = selected("https://az.example.invalid:8443/tfs/DefaultCollection").unwrap();
        assert_eq!(
            checkout(
                &site,
                "https://az.example.invalid:8443/tfs/DefaultCollection/팀/_git/Repo"
            )
            .unwrap()
            .0,
            "팀"
        );
        for url in [
            "https://az.example.invalid/tfs/DefaultCollection/A/_git/B",
            "https://az.example.invalid:8443/tfs/DefaultCollection2/A/_git/B",
            "https://az.example.invalid:8443/tfs/DefaultCollection/A/_git/B/extra",
        ] {
            assert!(checkout(&site, url).is_err());
        }
    }
    #[test]
    fn azure_statuses_report_cancellations_separately_and_unknowns_as_neutral() {
        let s = checks(&[
            json!({"state":"CANCELED"}),
            json!({"state":"running"}),
            json!({"state":"succeeded"}),
            json!({"state":"notApplicable"}),
        ]);
        assert_eq!(
            s,
            json!({"state":"failure","total":4,"failed":1,"cancelled":1,"pending":1,"passed":1,"neutral":1})
        );
    }
}
