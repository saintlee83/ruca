//! Bitbucket Cloud API 2.0. Bind the workspace and repository UUIDs before reading or writing PRs.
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
use std::{io, sync::OnceLock};
use uuid::Uuid;

#[derive(Debug)]
pub(super) struct HttpFailure(pub u16);
impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bitbucket returned HTTP {}", self.0)
    }
}
impl std::error::Error for HttpFailure {}

pub(super) struct Api {
    pub slug: String,
    account: Option<(String, String, Option<String>)>,
    auth: Option<HeaderValue>,
    ids: OnceLock<(Uuid, Uuid)>,
}
fn token(raw: &str, email: Option<&str>) -> io::Result<HeaderValue> {
    if raw.trim().is_empty() || raw.len() > 8192 || raw.chars().any(char::is_control) {
        return Err(invalid("Invalid Bitbucket credential"));
    }
    let header = match email {
        Some(e)
            if e.is_empty()
                || e.len() > 320
                || e.contains(':')
                || e.chars().any(char::is_whitespace) =>
        {
            return Err(invalid("Invalid Bitbucket API token email"));
        }
        Some(e) => format!("Basic {}", STANDARD.encode(format!("{e}:{raw}"))),
        None => format!("Bearer {raw}"),
    };
    let mut h = HeaderValue::from_str(&header)
        .map_err(|_| invalid("Invalid Bitbucket authorization header"))?;
    h.set_sensitive(true);
    Ok(h)
}
fn guid(v: &Value) -> io::Result<Uuid> {
    match RepoId::guid(v)? {
        RepoId::Uuid(id) => Ok(id),
        _ => unreachable!(),
    }
}
fn repo_slug(origin: &str) -> io::Result<String> {
    let root = Url::parse("https://bitbucket.org").unwrap();
    let path = api::checkout_remote_path(&root, origin)
        .or_else(|| {
            let root = Url::parse("https://ssh.bitbucket.org").unwrap();
            (origin.starts_with("git@") || origin.starts_with("ssh://git@"))
                .then(|| api::checkout_remote_path(&root, origin))
                .flatten()
        })
        .ok_or_else(|| invalid("Choose a direct Bitbucket Cloud origin"))?;
    let path = path.trim_end_matches('/');
    let slug = path.strip_suffix(".git").unwrap_or(path);
    if slug.split('/').count() != 2
        || !slug.split('/').all(|s| {
            !s.is_empty()
                && s.len() <= 128
                && !s.starts_with(['.', '-'])
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
    {
        return Err(invalid("Invalid Bitbucket repository slug"));
    }
    Ok(slug.to_ascii_lowercase())
}
impl Api {
    pub fn pinned(store: &Store, p: &Project, origin: &str) -> io::Result<Self> {
        let slug = repo_slug(origin)?;
        let named = accounts::primary_binding(Service::Bitbucket, store, p)?;
        let auth = if let Some((_, r)) = &named {
            Some(token(
                &accounts::required(&r.token_env)?,
                r.email_env
                    .as_deref()
                    .map(accounts::required)
                    .transpose()?
                    .as_deref(),
            )?)
        } else if let Ok(v) = std::env::var("RUCA_BITBUCKET_ACCESS_TOKEN") {
            Some(token(&v, None)?)
        } else if let Ok(v) = std::env::var("RUCA_BITBUCKET_API_TOKEN") {
            Some(token(
                &v,
                Some(&accounts::required("RUCA_BITBUCKET_EMAIL")?),
            )?)
        } else {
            None
        };
        Ok(Self {
            slug,
            auth,
            account: named.map(|(n, r)| (n, r.token_env, r.email_env)),
            ids: OnceLock::new(),
        })
    }
    pub fn authenticated(&self) -> bool {
        self.auth.is_some()
    }
    pub fn same(&self, b: &Self) -> bool {
        self.slug == b.slug && self.account == b.account && self.auth == b.auth
    }
    pub fn same_named_account(&self, b: &Self) -> bool {
        self.authenticated()
            && self.account.is_some()
            && self.account == b.account
            && self.auth == b.auth
    }
    fn request(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> io::Result<Value> {
        let mut url = Url::parse("https://api.bitbucket.org/2.0/repositories").unwrap();
        {
            let mut seg = url.path_segments_mut().unwrap();
            if let Some((workspace, repo)) = self.ids.get() {
                seg.push(&workspace.braced().to_string())
                    .push(&repo.braced().to_string());
            } else {
                seg.extend(self.slug.split('/'));
            }
            seg.extend(path.iter().copied());
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let auth = self.auth.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select a Bitbucket account for hosted reviews",
            )
        })?;
        let mut req = api::client()?
            .request(
                if body.is_some() {
                    Method::POST
                } else {
                    Method::GET
                },
                url,
            )
            .header("Accept", "application/json");
        req = req.header(AUTHORIZATION, auth);
        if let Some(body) = body {
            req = req.json(&body)
        }
        let res = req.send().map_err(io::Error::other)?;
        let status = res.status();
        if !status.is_success() {
            let kind = match status.as_u16() {
                401 | 403 => io::ErrorKind::PermissionDenied,
                404 => io::ErrorKind::NotFound,
                409 => io::ErrorKind::AlreadyExists,
                _ => io::ErrorKind::Other,
            };
            return Err(io::Error::new(kind, HttpFailure(status.as_u16())));
        }
        api::read_json(res)
    }
    pub fn project(&self) -> io::Result<(RepoId, Option<RepoId>, Option<String>)> {
        let row = self.request(&[], &[], None)?;
        if row["full_name"]
            .as_str()
            .is_none_or(|s| !s.eq_ignore_ascii_case(&self.slug))
        {
            return Err(invalid("Bitbucket project slug changed"));
        }
        let ids = (guid(&row["workspace"]["uuid"])?, guid(&row["uuid"])?);
        if self.ids.get_or_init(|| ids) != &ids {
            return Err(invalid("Bitbucket workspace or repository UUID changed"));
        }
        let parent = row
            .get("parent")
            .filter(|v| !v.is_null())
            .map(|v| RepoId::guid(&v["uuid"]))
            .transpose()?;
        Ok((
            RepoId::Uuid(ids.1),
            parent,
            row["mainbranch"]["name"].as_str().map(str::to_owned),
        ))
    }
    fn current_id(&self) -> io::Result<RepoId> {
        self.ids
            .get()
            .map(|v| RepoId::Uuid(v.1))
            .ok_or_else(|| invalid("Unbound Bitbucket project"))
    }
    fn hash(&self, v: &Value) -> io::Result<String> {
        let s = v
            .as_str()
            .filter(|s| (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| invalid("Invalid Bitbucket commit hash"))?;
        if github::checks::valid_check_head(s) {
            return Ok(s.to_ascii_lowercase());
        }
        let commit = self.request(&["commit", s], &[], None)?;
        let full = commit["hash"]
            .as_str()
            .filter(|h| {
                github::checks::valid_check_head(h)
                    && h.to_ascii_lowercase().starts_with(&s.to_ascii_lowercase())
            })
            .ok_or_else(|| invalid("Could not resolve abbreviated Bitbucket commit hash"))?;
        if commit.get("repository").is_some()
            && commit["repository"]["uuid"] != self.current_id()?
        {
            return Err(invalid("Commit belongs to another Bitbucket repository"));
        }
        Ok(full.to_ascii_lowercase())
    }
    pub fn check_tip(&self, name: &str, oid: &str) -> io::Result<()> {
        let row = self.request(&["refs", "branches", name], &[], None)?;
        if row["name"] != name
            || row["target"].get("repository").is_some()
                && row["target"]["repository"]["uuid"] != self.current_id()?
            || self.hash(&row["target"]["hash"])? != oid
        {
            return Err(invalid("Published Bitbucket branch tip changed"));
        }
        Ok(())
    }
    pub fn detail(&self, n: u64) -> io::Result<Value> {
        self.request(&["pullrequests", &n.to_string()], &[], None)
    }
    pub fn belongs(&self, v: &Value, src: RepoId, dst: RepoId, head: &str) -> bool {
        v["source"]["repository"]["uuid"] == src
            && v["destination"]["repository"]["uuid"] == dst
            && (head == "HEAD" || v["source"]["branch"]["name"] == head)
    }
    fn url(&self, v: &Value, n: u64) -> io::Result<String> {
        let want = format!("https://bitbucket.org/{}/pull-requests/{n}", self.slug);
        if v["id"] != n
            || v["links"]["html"]["href"]
                .as_str()
                .is_none_or(|s| !s.trim_end_matches('/').eq_ignore_ascii_case(&want))
        {
            return Err(invalid("Bitbucket returned a different pull request URL"));
        }
        Ok(want)
    }
    fn rows(
        &self,
        head: &str,
        src: RepoId,
        dst: RepoId,
        open: bool,
        limit: usize,
    ) -> io::Result<Vec<Value>> {
        let escaped = head.replace('\\', "\\\\").replace('"', "\\\"");

        let states = if open {
            &["OPEN"][..]
        } else {
            &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"][..]
        };
        let states_filter = states
            .iter()
            .map(|s| format!("state = \"{s}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        let filter = format!("source.branch.name = \"{escaped}\" AND ({states_filter})");
        let mut found = vec![];
        let mut seen = std::collections::HashSet::new();
        for page in 1..=10 {
            let page = page.to_string();
            let mut q = vec![
                ("q", filter.as_str()),
                ("sort", "-updated_on"),
                ("page", &page),
                ("pagelen", "30"),
            ];
            q.extend(states.iter().map(|s| ("state", *s)));
            let data = self.request(&["pullrequests"], &q, None)?;
            let rows = data["values"]
                .as_array()
                .filter(|v| v.len() <= 30)
                .ok_or_else(|| invalid("Invalid Bitbucket PR page"))?;
            for row in rows {
                let id = positive(&row["id"])?;
                if !seen.insert(id) {
                    return Err(invalid("Repeated Bitbucket PR number across pages"));
                }
                if self.belongs(row, src, dst, head) && (!open || row["state"] == "OPEN") {
                    found.push(row.clone());
                    if found.len() >= limit {
                        return Ok(found);
                    }
                }
            }
            if data["next"].is_null() {
                return Ok(found);
            }
            if rows.is_empty() || !data["next"].is_string() {
                return Err(invalid("Invalid Bitbucket pagination"));
            }
        }
        Err(invalid("Bitbucket branch lookup exceeded 300 entries"))
    }
    pub fn list(&self, head: &str, open: bool, limit: usize) -> io::Result<Value> {
        let id = self.current_id()?;
        Ok(Value::Array(self.rows(head, id, id, open, limit)?))
    }
    pub fn create(&self, p: &Pair, l: &Layer) -> io::Result<Value> {
        self.request(&["pullrequests"],&[],Some(json!({"title":l.title.trim(),"description":l.body,"source":{"branch":{"name":p.head}},"destination":{"branch":{"name":p.base}}})))
    }
    pub fn receipt(&self, v: &Value, p: &Pair, id: RepoId) -> io::Result<Review> {
        if !self.belongs(v, id, id, &p.head)
            || v["state"] != "OPEN"
            || v["destination"]["branch"]["name"] != p.base
            || self.hash(&v["source"]["commit"]["hash"])? != p.head_oid
            || self.hash(&v["destination"]["commit"]["hash"])? != p.base_oid
        {
            return Err(invalid(
                "Bitbucket returned a different PR source, destination or revision",
            ));
        }
        let n = positive(&v["id"])?;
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
        linked: bool,
    ) -> io::Result<Option<Review>> {
        if !self.belongs(v, id, id, &p.head) {
            return Ok(None);
        }
        if v["state"] != "OPEN"
            && (!linked
                || !matches!(
                    v["state"].as_str(),
                    Some("MERGED" | "DECLINED" | "SUPERSEDED")
                ))
        {
            return Ok(None);
        }
        let n = positive(&v["id"])?;
        Ok(Some(Review {
            number: n,
            url: self.url(v, n)?,
        }))
    }
    pub fn projected(&self, v: &Value, b: &BranchIdentity<'_>, n: u64) -> io::Result<Value> {
        let super::provider::Forge::Bitbucket(source) = &b.source.0 else {
            return Err(invalid("Different source provider"));
        };
        if !self.belongs(v, b.source_id, b.target_id, b.name) {
            return Err(invalid("Bitbucket PR identity changed"));
        }
        let url = self.url(v, n)?;
        let sha = source.hash(&v["source"]["commit"]["hash"])?;
        if b.name == "HEAD" && sha != b.oid {
            return Ok(Value::Null);
        }
        let text = |v: &Value, max: usize| {
            v.as_str()
                .filter(|v| !v.is_empty() && v.len() <= max && !v.chars().any(char::is_control))
                .map(str::to_owned)
                .ok_or_else(|| invalid("Invalid Bitbucket review metadata"))
        };
        let state = match v["state"].as_str() {
            Some("OPEN") => "open",
            Some("MERGED") => "merged",
            Some("DECLINED" | "SUPERSEDED") => "closed",
            _ => return Err(invalid("Unknown Bitbucket review state")),
        };
        b.check_time()?;
        let list = source
            .request(&["commit", &sha, "statuses"], &[("pagelen", "100")], None)
            .unwrap_or(Value::Null);
        let complete =
            list["values"].as_array().is_some_and(|s| s.len() <= 100) && list["next"].is_null();
        let statuses = list["values"]
            .as_array()
            .filter(|s| s.len() <= 100)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut passed = 0;
        let mut failed = 0;
        let mut cancelled = 0;
        let mut pending = 0;
        let mut neutral = 0;
        for row in statuses {
            match row["state"]
                .as_str()
                .map(|s| s.trim().to_ascii_uppercase())
                .as_deref()
            {
                Some("SUCCESSFUL") => passed += 1,
                Some("FAILED" | "ERROR") => failed += 1,
                Some("STOPPED") => {
                    failed += 1;
                    cancelled += 1
                }
                Some("INPROGRESS" | "PENDING") => pending += 1,
                _ => neutral += 1,
            }
        }
        let status = if failed > 0 {
            "failure"
        } else if pending > 0 {
            "pending"
        } else if passed > 0 && neutral == 0 {
            "success"
        } else {
            "neutral"
        };
        let mut out = json!({"provider":"bitbucket","number":n,"title":text(&v["title"],4096)?,"state":state,"url":url,"status":status,"updatedAt":text(&v["updated_on"],80)?,"mergeable":"UNKNOWN","headSha":sha});
        if complete {
            let mut s = json!({"state":if statuses.is_empty(){"none"}else{status},"total":statuses.len(),"passed":passed,"failed":failed,"pending":pending,"neutral":neutral});
            if cancelled > 0 {
                s["cancelled"] = cancelled.into();
            }
            out["checksSummary"] = s;
        }
        b.check_time()?;
        let latest = self.detail(n)?;
        if !self.belongs(&latest, b.source_id, b.target_id, b.name)
            || self.url(&latest, n)? != url
            || latest["state"] != v["state"]
            || latest["updated_on"] != v["updated_on"]
            || source.hash(&latest["source"]["commit"]["hash"])? != sha
        {
            return Err(invalid("Bitbucket PR changed during checks lookup"));
        }
        Ok(out)
    }
    fn selected(
        &self,
        head: &str,
        src: RepoId,
        dst: RepoId,
        hints: &Hints,
    ) -> io::Result<Option<Value>> {
        if let Some(n) = hints.linked {
            match self.detail(n) {
                Ok(row) if self.belongs(&row, src, dst, head) && row["id"] == n => {
                    return Ok(Some(row));
                }
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        if head == "HEAD" {
            return Ok(None);
        }
        let Some(row) = self.rows(head, src, dst, false, 1)?.pop() else {
            return Ok(None);
        };
        let n = positive(&row["id"])?;
        let detail = self.detail(n)?;
        if !self.belongs(&detail, src, dst, head)
            || detail["id"] != n
            || row["state"] != detail["state"]
        {
            return Err(invalid("Bitbucket PR changed during discovery"));
        }
        if detail["state"] == "MERGED"
            || detail["state"] != "OPEN" && self.project()?.2.as_deref() == Some(head)
        {
            return Ok(None);
        }
        Ok(Some(detail))
    }
    pub fn existing(&self, p: &Pair, id: RepoId, hints: &Hints) -> io::Result<Option<Review>> {
        match self.selected(&p.head, id, id, hints)? {
            Some(row) => self.summary(&row, p, id, true),
            None => Ok(None),
        }
    }
    pub fn branch(&self, b: &BranchIdentity<'_>, hints: &Hints) -> io::Result<Value> {
        let Some(row) = self.selected(b.name, b.source_id, b.target_id, hints)? else {
            return Ok(Value::Null);
        };
        b.check_time()?;
        self.projected(&row, b, positive(&row["id"])?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_cloud_remote_and_ssh_alias_can_select_bitbucket_credentials() {
        for raw in [
            "https://bitbucket.org/Acme/one.git",
            "git@bitbucket.org:Acme/one.git",
            "ssh://git@ssh.bitbucket.org:443/Acme/one.git",
        ] {
            assert_eq!(repo_slug(raw).unwrap(), "acme/one");
        }
        for raw in [
            "https://ssh.bitbucket.org/acme/one",
            "https://bitbucket.org.attacker.invalid/acme/one",
            "https://x@bitbucket.org/acme/one",
            "https://bitbucket.org/acme/../one",
            "https://bitbucket.org/acme/%2f",
            "git@bitbucket.org:acme/-private",
            "https://bitbucket.org/acme/one?scope",
        ] {
            assert!(repo_slug(raw).is_err(), "{raw}");
        }
    }
    #[test]
    fn account_auth_modes_and_repository_ids_preserve_the_full_identity() {
        assert_eq!(
            token("key", Some("name@example.invalid")).unwrap(),
            "Basic bmFtZUBleGFtcGxlLmludmFsaWQ6a2V5"
        );
        assert_eq!(token("key", None).unwrap(), "Bearer key");
        assert!(token("key", Some("name:x")).is_err());
        let a = json!("{916e0323-2767-4823-8ce1-8f1ad87afec0}");
        let b = json!("{916e0323-2767-4823-8ce1-8f1ad87afec1}");
        assert_ne!(RepoId::guid(&a).unwrap(), RepoId::guid(&b).unwrap());
        assert_ne!(a, RepoId::Numeric(47));
    }
}
