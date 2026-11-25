//! Gitea repository, branch and PR data from the one HTTPS instance selected by the owner.
use super::{Layer, Pair, RepoId, Review, branch::BranchIdentity, positive, single::Hints};
use crate::{
    Project, Store,
    accounts::{self, Service},
    api, github, invalid,
};
use reqwest::{
    Method, Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::{Value, json};
use std::{io, sync::OnceLock};

#[derive(Debug)]
pub(super) struct HttpFailure(pub u16);
impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gitea returned HTTP {}", self.0)
    }
}
impl std::error::Error for HttpFailure {}
pub(super) struct Api {
    pub slug: String,
    web: Url,
    binding: (String, String, String),
    auth: HeaderValue,
    id: OnceLock<RepoId>,
}
pub(super) fn site(value: &str) -> io::Result<Url> {
    let raw = value
        .strip_prefix("https://")
        .ok_or_else(|| invalid("Select an HTTPS Gitea site"))?
        .trim_end_matches('/');
    let (host, root) = raw.split_once('/').unwrap_or((raw, ""));
    let mut web = api::https_authority(host)?;
    if !root.is_empty() && !root.split('/').all(safe_part) {
        return Err(invalid("Invalid Gitea installation path"));
    }
    web.set_path(root);
    Ok(web)
}
fn safe_part(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with(['-', '.'])
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}
fn slug(web: &Url, origin: &str) -> io::Result<String> {
    let path = api::checkout_remote_path(web, origin)
        .ok_or_else(|| invalid("Select a direct origin for the approved Gitea instance"))?
        .trim_end_matches('/');
    let root = web.path().trim_matches('/');
    let path = if root.is_empty() {
        path
    } else {
        path.strip_prefix(root)
            .and_then(|s| s.strip_prefix('/'))
            .ok_or_else(|| invalid("Gitea origin does not use the selected installation path"))?
    };
    let slug = path.strip_suffix(".git").unwrap_or(path);
    if slug.split('/').count() != 2 || !slug.split('/').all(safe_part) {
        return Err(invalid("Invalid Gitea owner and repository"));
    }
    Ok(slug.to_owned())
}
impl Api {
    pub fn pinned(store: &Store, p: &Project, origin: &str) -> io::Result<Self> {
        let (account, r) = accounts::primary_binding(Service::Gitea, store, p)?
            .ok_or_else(|| invalid("Select a Gitea account for this repository"))?;
        let env = r
            .site_env
            .ok_or_else(|| invalid("Gitea requires an explicitly selected HTTPS site"))?;
        let web = site(&accounts::required(&env)?)?;
        let slug = slug(&web, origin)?;
        let token = accounts::required(&r.token_env)?;
        if token.is_empty() || token.len() > 8192 || token.chars().any(char::is_whitespace) {
            return Err(invalid("Invalid Gitea token"));
        }
        let mut auth = HeaderValue::from_str(&format!("token {token}"))
            .map_err(|_| invalid("Invalid Gitea token"))?;
        auth.set_sensitive(true);
        Ok(Self {
            slug,
            web,
            auth,
            binding: (account, r.token_env, env),
            id: OnceLock::new(),
        })
    }
    pub fn authenticated(&self) -> bool {
        true
    }
    pub fn same_named_account(&self, b: &Self) -> bool {
        self.web == b.web && self.binding == b.binding && self.auth == b.auth
    }
    pub fn same(&self, b: &Self) -> bool {
        self.slug == b.slug && self.same_named_account(b)
    }
    fn request(&self, path: &[&str], q: &[(&str, &str)], body: Option<Value>) -> io::Result<Value> {
        let mut url = self.web.clone();
        {
            let mut s = url
                .path_segments_mut()
                .map_err(|_| invalid("Invalid Gitea URL"))?;
            s.pop_if_empty()
                .extend(["api", "v1", "repos"])
                .extend(self.slug.split('/'))
                .extend(path.iter().copied());
        }
        if !q.is_empty() {
            url.query_pairs_mut().extend_pairs(q.iter().copied());
        }
        let mut req = api::client()?
            .request(
                if body.is_some() {
                    Method::POST
                } else {
                    Method::GET
                },
                url,
            )
            .header("Accept", "application/json")
            .header(AUTHORIZATION, &self.auth);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().map_err(io::Error::other)?;
        if !res.status().is_success() {
            let code = res.status().as_u16();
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
        api::read_json(res)
    }
    pub fn project(&self) -> io::Result<(RepoId, Option<RepoId>, Option<String>)> {
        let v = self.request(&[], &[], None)?;
        let id = RepoId::Numeric(positive(&v["id"])?);
        if v["full_name"]
            .as_str()
            .is_none_or(|s| !s.eq_ignore_ascii_case(&self.slug))
            || self.id.get_or_init(|| id) != &id
        {
            return Err(invalid("Selected Gitea repository changed"));
        }
        let parent = if v["parent"].is_null() {
            None
        } else {
            Some(RepoId::Numeric(positive(&v["parent"]["id"])?))
        };
        Ok((id, parent, v["default_branch"].as_str().map(str::to_owned)))
    }
    pub fn check_tip(&self, name: &str, id: &str) -> io::Result<()> {
        let v = self.request(&["branches", name], &[], None)?;
        if v["name"] != name || v["commit"]["id"] != id {
            return Err(invalid("Published Gitea branch tip changed"));
        }
        Ok(())
    }
    pub fn detail(&self, n: u64) -> io::Result<Value> {
        self.request(&["pulls", &n.to_string()], &[], None)
    }
    pub fn belongs(&self, v: &Value, src: RepoId, dst: RepoId, head: &str) -> bool {
        fn side(v: &Value, id: RepoId) -> bool {
            let explicit = &v["repo_id"];
            let embedded = &v["repo"]["id"];
            if explicit.is_null() {
                embedded == &id
            } else {
                explicit == &id && (embedded.is_null() || embedded == &id)
            }
        }
        side(&v["head"], src)
            && side(&v["base"], dst)
            && (head == "HEAD" || v["head"]["ref"] == head)
    }
    pub fn list(&self, head: &str, open: bool, limit: usize) -> io::Result<Value> {
        let id = *self
            .id
            .get()
            .ok_or_else(|| invalid("Unbound Gitea repository"))?;
        Ok(Value::Array(self.rows(head, id, id, open, limit)?))
    }
    fn rows(
        &self,
        head: &str,
        src: RepoId,
        dst: RepoId,
        open: bool,
        limit: usize,
    ) -> io::Result<Vec<Value>> {
        let mut found = Vec::new();
        for i in 1..=5 {
            let v = self.request(
                &["pulls"],
                &[
                    ("state", if open { "open" } else { "all" }),
                    ("sort", "recentupdate"),
                    ("page", &i.to_string()),
                    ("limit", "50"),
                ],
                None,
            )?;
            let rows = v
                .as_array()
                .filter(|r| r.len() <= 50)
                .ok_or_else(|| invalid("Invalid Gitea PR list"))?;
            for row in rows {
                if self.belongs(row, src, dst, head) {
                    found.push(row.clone());
                    if found.len() >= limit {
                        return Ok(found);
                    }
                }
            }
            if rows.len() < 50 {
                return Ok(found);
            }
        }
        Err(invalid("Gitea branch lookup exceeded 250 entries"))
    }
    fn url(&self, v: &Value, n: u64) -> io::Result<String> {
        let url = format!(
            "{}/{}/pulls/{n}",
            self.web.as_str().trim_end_matches('/'),
            self.slug
        );
        if v["number"] != n
            || v["html_url"]
                .as_str()
                .is_none_or(|s| !s.trim_end_matches('/').eq_ignore_ascii_case(&url))
        {
            return Err(invalid("Unverified Gitea PR identity or URL"));
        }
        Ok(url)
    }
    pub fn create(&self, p: &Pair, l: &Layer) -> io::Result<Value> {
        self.project()?;
        let mut b = json!({"head":p.head,"base":p.base,"title":l.title.trim(),"body":l.body});
        if l.draft {
            b["draft"] = true.into();
        }
        self.request(&["pulls"], &[], Some(b))
    }
    pub fn receipt(&self, v: &Value, p: &Pair, id: RepoId) -> io::Result<Review> {
        if !self.belongs(v, id, id, &p.head)
            || v["state"] != "open"
            || v["merged"] == true
            || v["head"]["sha"] != p.head_oid
            || v["base"]["ref"] != p.base
            || v["base"]["sha"] != p.base_oid
        {
            return Err(invalid(
                "Gitea PR returned a different source, destination or revision",
            ));
        }
        let n = positive(&v["number"])?;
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
        let n = positive(&v["number"])?;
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
            && let Some(v) = self.rows(head, src, dst, false, 1)?.pop()
        {
            let n = positive(&v["number"])?;
            let row = self.detail(n)?;
            if row["number"] != n
                || !self.belongs(&row, src, dst, head)
                || v["state"] != row["state"]
            {
                return Err(invalid("Gitea PR changed during discovery"));
            }
            if row["state"] == "open"
                || h.linked == Some(n)
                || self.project()?.2.as_deref() != Some(head)
            {
                return Ok(Some(row));
            }
        }
        if let Some(n) = h.linked {
            match self.detail(n) {
                Ok(r) if r["number"] == n && self.belongs(&r, src, dst, head) => {
                    return Ok(Some(r));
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
            Some(v) => self.projected(&v, b, positive(&v["number"])?),
            None => Ok(Value::Null),
        }
    }
    pub fn projected(&self, v: &Value, b: &BranchIdentity<'_>, n: u64) -> io::Result<Value> {
        let super::provider::Forge::Gitea(source) = &b.source.0 else {
            return Err(invalid("Different Gitea source provider"));
        };
        let sha = v["head"]["sha"]
            .as_str()
            .filter(|s| github::checks::valid_check_head(s))
            .ok_or_else(|| invalid("Invalid Gitea PR head"))?;
        if !self.belongs(v, b.source_id, b.target_id, b.name) || b.name == "HEAD" && sha != b.oid {
            return Ok(Value::Null);
        }
        let url = self.url(v, n)?;
        let title = v["title"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
            .ok_or_else(|| invalid("Invalid Gitea PR title"))?;
        let state = match v["state"].as_str() {
            Some("closed" | "open") if v["merged"] == true => "merged",
            Some("closed") => "closed",
            Some("open") if v["draft"] == true => "draft",
            Some("open") => "open",
            _ => return Err(invalid("Unknown Gitea PR state")),
        };
        let merge = match v["mergeable"].as_bool() {
            Some(true) => "MERGEABLE",
            Some(false) => "CONFLICTING",
            None => "UNKNOWN",
        };
        b.check_time()?;
        let ci = source
            .request(&["commits", sha, "status"], &[], None)
            .unwrap_or(Value::Null);
        let status = rollup(&ci);
        b.check_time()?;
        let after = self.detail(n)?;
        for key in [
            "number",
            "html_url",
            "head",
            "base",
            "state",
            "updated_at",
            "draft",
            "merged",
            "title",
            "mergeable",
        ] {
            if after[key] != v[key] {
                return Err(invalid("Gitea PR changed during checks lookup"));
            }
        }
        Ok(
            json!({"provider":"gitea","number":n,"title":title,"state":state,"url":url,"updatedAt":v["updated_at"].as_str().unwrap_or(""),"headSha":sha,"mergeable":merge,"status":status}),
        )
    }
}
fn rollup(v: &Value) -> &'static str {
    fn state(v: &Value) -> &'static str {
        match v
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "success" => "success",
            "failure" | "error" | "warning" => "failure",
            "pending" => "pending",
            _ => "neutral",
        }
    }
    let combined = state(&v["state"]);
    if combined != "neutral" {
        return combined;
    }
    let mut pending = false;
    let mut all_success = true;
    let Some(statuses) = v["statuses"]
        .as_array()
        .filter(|s| !s.is_empty() && s.len() <= 1000)
    else {
        return "neutral";
    };
    for row in statuses {
        let s = state(row.get("status").unwrap_or(&row["state"]));
        if s == "failure" {
            return s;
        }
        pending |= s == "pending";
        all_success &= s == "success";
    }
    if pending {
        "pending"
    } else if all_success {
        "success"
    } else {
        "neutral"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn instance_including_port_and_subpath_is_selected_before_any_credential_is_used() {
        let web = site("https://code.example.invalid:8443/forge").unwrap();
        for raw in [
            "https://code.example.invalid:8443/forge/Team/Repo.git",
            "ssh://git@code.example.invalid:2222/forge/Team/Repo.git",
            "git@code.example.invalid:forge/Team/Repo.git",
        ] {
            assert_eq!(slug(&web, raw).unwrap(), "Team/Repo");
        }
        for raw in [
            "https://code.example.invalid/forge/Team/Repo",
            "https://code.example.invalid:8443/forge2/Team/Repo",
            "https://x@code.example.invalid:8443/forge/Team/Repo",
            "https://code.example.invalid:8443/forge/a/%2e%2e",
        ] {
            assert!(slug(&web, raw).is_err());
        }
        for url in [
            "http://code.invalid",
            "https://u:p@code.invalid/",
            "https://code.invalid/a/../b",
            "https://code.invalid/foo?other",
            "https://code.invalid/%2e",
        ] {
            assert!(site(url).is_err());
        }
    }
    #[test]
    fn rollup_prioritizes_combined_then_failure_then_pending() {
        assert_eq!(
            rollup(&json!({"state":"pending","statuses":[{"status":"error"}]})),
            "pending"
        );
        assert_eq!(
            rollup(
                &json!({"state":"unknown","statuses":[{"status":"pending"},{"state":"warning"}]})
            ),
            "failure"
        );
        assert_eq!(
            rollup(
                &json!({"state":"unknown","statuses":[{"status":"success"},{"state":"success"}]})
            ),
            "success"
        );
        assert_eq!(rollup(&Value::Null), "neutral");
    }
}
