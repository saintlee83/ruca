//! Project only the selected target's details for a branch belonging to the approved source.
use super::RepoId;
use super::{positive, provider::Forge, scoped::Grant, single::Hints};
use crate::{github, invalid};
use serde_json::{Value, json};
use std::io;

pub struct BranchIdentity<'a> {
    pub source: &'a Grant,
    pub source_id: RepoId,
    pub target_id: RepoId,
    pub name: &'a str,
    pub oid: &'a str,
    pub deadline: std::time::Instant,
}

impl BranchIdentity<'_> {
    pub(super) fn check_time(&self) -> io::Result<()> {
        if std::time::Instant::now() >= self.deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Hosted branch lookup deadline expired",
            ))
        } else {
            Ok(())
        }
    }
}
impl Grant {
    pub fn same_named_account(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Forge::Azure(a), Forge::Azure(b)) => a.same_named_account(b),
            (Forge::Gitea(a), Forge::Gitea(b)) => a.same_named_account(b),
            (Forge::Bitbucket(a), Forge::Bitbucket(b)) => a.same_named_account(b),
            (Forge::Github(a), Forge::Github(b)) => a.same_named_account(b),
            (Forge::Gitlab(a), Forge::Gitlab(b)) => a.same_named_account(b),
            _ => false,
        }
    }
    pub fn direct_parent(&self, expected: RepoId) -> io::Result<Option<RepoId>> {
        self.project_meta(expected).map(|m| m.0)
    }
    fn project_meta(&self, expected: RepoId) -> io::Result<(Option<RepoId>, Option<String>)> {
        let (meta, key, slug) = match &self.0 {
            Forge::Azure(a) => {
                let (id, parent, default) = a.project()?;
                if id != expected {
                    return Err(invalid("Selected Azure repository changed"));
                }
                return Ok((parent, default));
            }
            Forge::Gitea(a) => {
                let (id, parent, default) = a.project()?;
                if id != expected {
                    return Err(invalid("Selected Gitea repository changed"));
                }
                return Ok((parent, default));
            }
            Forge::Bitbucket(a) => {
                let (id, parent, default) = a.project()?;
                if id != expected {
                    return Err(invalid("Selected Bitbucket repository changed"));
                }
                return Ok((parent, default));
            }
            Forge::Github(a) => (a.json(&[], &[], None)?, "parent", "full_name"),
            Forge::Gitlab(a) => (
                a.get(&[], &[])?,
                "forked_from_project",
                "path_with_namespace",
            ),
        };
        if meta["id"] != expected
            || meta[slug]
                .as_str()
                .is_none_or(|s| !s.eq_ignore_ascii_case(self.slug()))
        {
            return Err(invalid("Approved source project changed"));
        }
        let parent = if meta[key].is_null() {
            None
        } else {
            Some(RepoId::Numeric(positive(&meta[key]["id"])?))
        };
        let default = meta["default_branch"]
            .as_str()
            .filter(|v| v.len() <= 1024 && !v.is_empty())
            .map(str::to_owned);
        Ok((parent, default))
    }
    fn branch_list(&self, b: &BranchIdentity<'_>, state: &str, page: u8) -> io::Result<Value> {
        let page = page.to_string();
        match &self.0 {
            Forge::Azure(a) => a.list(b.name, state == "open", 30),
            Forge::Gitea(a) => a.list(b.name, state == "open", 30),
            Forge::Bitbucket(a) => a.list(b.name, state == "open", 30),
            Forge::Github(a) => {
                let owner = b
                    .source
                    .slug()
                    .split_once('/')
                    .ok_or_else(|| invalid("Invalid source project"))?
                    .0;
                a.json(
                    &["pulls"],
                    &[
                        ("head", &format!("{owner}:{}", b.name)),
                        ("state", state),
                        ("page", &page),
                        ("sort", "updated"),
                        ("direction", "desc"),
                        ("per_page", "30"),
                    ],
                    None,
                )
            }
            Forge::Gitlab(a) => {
                let id = b.source_id.number()?.to_string();
                let mut q = vec![
                    ("source_branch", b.name),
                    ("state", state),
                    ("scope", "all"),
                    ("order_by", "updated_at"),
                    ("sort", "desc"),
                    ("per_page", "30"),
                    ("page", &page),
                    ("source_project_id", &id),
                ];
                match a.get(&["merge_requests"], &q) {
                    Err(e)
                        if e.get_ref()
                            .and_then(|e| e.downcast_ref::<crate::gitlab::HttpFailure>())
                            .is_some_and(|e| e.0 == 400) =>
                    {
                        q.pop();
                        a.get(&["merge_requests"], &q)
                    }
                    result => result,
                }
            }
        }
    }
    fn candidate(
        &self,
        b: &BranchIdentity<'_>,
        state: &str,
        inactive: bool,
    ) -> io::Result<Option<u64>> {
        let mut selected = None;
        for index in 1..=10 {
            b.check_time()?;
            let rows = self.branch_list(b, state, index)?;
            let rows = rows
                .as_array()
                .filter(|v| v.len() <= 30)
                .ok_or_else(|| invalid("Invalid branch review page"))?;
            for row in rows.iter().filter(|v| self.belongs(v, b)) {
                let n = self.review_number(row)?;
                if inactive {
                    return Ok(Some(n));
                }
                if selected.replace(n).is_some() {
                    return Err(invalid(
                        "More than one active review matches this source branch",
                    ));
                }
            }
            if rows.len() < 30 {
                return Ok(selected);
            }
        }
        Err(invalid("Branch discovery exceeded its bounded page limit"))
    }
    fn branch_detail(&self, number: u64) -> io::Result<Option<Value>> {
        let n = number.to_string();
        let r = match &self.0 {
            Forge::Azure(a) => a.detail(number),
            Forge::Gitea(a) => a.detail(number),
            Forge::Bitbucket(a) => a.detail(number),
            Forge::Github(a) => a.json(&["pulls", &n], &[], None),
            Forge::Gitlab(a) => a.get(
                &["merge_requests", &n],
                &[("with_merge_status_recheck", "true")],
            ),
        };
        match r {
            Ok(v) => Ok(Some(v)),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.get_ref()
                        .and_then(|e| e.downcast_ref::<github::HttpFailure>())
                        .is_some_and(|s| s.0 == 404) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    fn review_number(&self, row: &Value) -> io::Result<u64> {
        positive(
            &row[if self.provider() == "github" {
                "number"
            } else {
                "iid"
            }],
        )
    }
    fn belongs(&self, row: &Value, b: &BranchIdentity<'_>) -> bool {
        match &self.0 {
            Forge::Azure(a) => a.belongs(row, b.source_id, b.target_id, b.name),
            Forge::Gitea(a) => a.belongs(row, b.source_id, b.target_id, b.name),
            Forge::Bitbucket(a) => a.belongs(row, b.source_id, b.target_id, b.name),
            Forge::Github(_) => {
                row["head"]["repo"]["id"] == b.source_id
                    && row["base"]["repo"]["id"] == b.target_id
                    && (row["head"]["ref"] == b.name
                        || b.name == "HEAD" && row["head"]["sha"] == b.oid)
            }
            Forge::Gitlab(_) => {
                row["source_project_id"] == b.source_id
                    && row["target_project_id"] == b.target_id
                    && row["project_id"] == b.target_id
                    && (row["source_branch"] == b.name || b.name == "HEAD" && row["sha"] == b.oid)
            }
        }
    }
    fn projected(&self, row: &Value, b: &BranchIdentity<'_>, n: u64) -> io::Result<Value> {
        let (web, path, url_key, sha, title, updated) = match &self.0 {
            Forge::Azure(a) => return a.projected(row, b, n),
            Forge::Gitea(a) => return a.projected(row, b, n),
            Forge::Bitbucket(a) => return a.projected(row, b, n),
            Forge::Github(a) => (
                a.web(),
                "pull",
                "html_url",
                &row["head"]["sha"],
                &row["title"],
                &row["updated_at"],
            ),
            Forge::Gitlab(a) => (
                a.web(),
                "-/merge_requests",
                "web_url",
                &row["sha"],
                &row["title"],
                &row["updated_at"],
            ),
        };
        let url = format!("{web}/{}/{path}/{n}", self.slug());
        let sha = sha
            .as_str()
            .filter(|s| github::checks::valid_check_head(s))
            .ok_or_else(|| invalid("Invalid review head"))?;
        let title = bounded(title, 4096)?;
        let updated = bounded(updated, 80)?;
        if row[url_key]
            .as_str()
            .is_none_or(|s| !s.eq_ignore_ascii_case(&url))
            || !self.belongs(row, b)
            || self.review_number(row)? != n
        {
            return Err(invalid(
                "The selected review changed repository, URL or branch",
            ));
        }
        let mut out = json!({"provider":self.provider(),"number":n,"title":title,"url":url,"updatedAt":updated,"headSha":sha});
        match &self.0 {
            Forge::Azure(_) => unreachable!("Azure details projected above"),
            Forge::Gitea(_) => unreachable!("Gitea details projected above"),
            Forge::Bitbucket(_) => unreachable!("Bitbucket details projected above"),
            Forge::Github(a) => {
                b.check_time()?;
                let summary = a.rollup(n, sha)?;
                let state = match row["state"].as_str() {
                    Some("open") if row["draft"] == true => "draft",
                    Some("open") => "open",
                    Some("closed") if row["merged"] == true || row["merged_at"].is_string() => {
                        "merged"
                    }
                    Some("closed") => "closed",
                    _ => return Err(invalid("Invalid PR state")),
                };
                let (owner, repo) = self
                    .slug()
                    .split_once('/')
                    .ok_or_else(|| invalid("Invalid GitHub repository"))?;
                let mut identity = json!({"owner":owner,"repo":repo});
                if a.web() != "https://github.com" {
                    identity["host"] = a.web().trim_start_matches("https://").into();
                }
                out["githubRepository"] = identity;
                out["state"] = state.into();
                out["mergeable"] = match row["mergeable"].as_bool() {
                    Some(true) => "MERGEABLE",
                    Some(false) => "CONFLICTING",
                    None => "UNKNOWN",
                }
                .into();
                out["baseRefName"] = bounded(&row["base"]["ref"], 1024)?.into();
                out["status"] = if summary.state == "none" {
                    "neutral"
                } else {
                    summary.state
                }
                .into();
                out["checksSummary"] = json!(summary);
                if let Some(value) = row.get("auto_merge") {
                    out["autoMergeEnabled"] = (!value.is_null()).into();
                }
                if let Some(v) = row["base"]["repo"]["allow_auto_merge"].as_bool() {
                    out["autoMergeAllowed"] = v.into();
                }
                if let Some(v) = row["mergeable_state"].as_str().filter(|v| {
                    [
                        "clean",
                        "dirty",
                        "unstable",
                        "blocked",
                        "behind",
                        "unknown",
                        "draft",
                        "has_hooks",
                    ]
                    .contains(v)
                }) {
                    out["mergeStateStatus"] = v.to_ascii_uppercase().into();
                }
                b.check_time()?;
                if let Some(Value::Object(fields)) =
                    a.review_policy(n, b.source_id.number()?, b.target_id.number()?, sha)?
                {
                    out.as_object_mut().unwrap().extend(fields);
                }
                b.check_time()?;
                let latest = self
                    .branch_detail(n)?
                    .ok_or_else(|| invalid("Review disappeared while checking the head"))?;
                if !self.belongs(&latest, b)
                    || self.review_number(&latest)? != n
                    || latest["head"]["sha"] != sha
                    || latest["updated_at"] != row["updated_at"]
                    || latest["state"] != row["state"]
                    || latest["draft"] != row["draft"]
                {
                    return Err(invalid("Review changed while projecting GitHub checks"));
                }
            }
            Forge::Gitlab(_) => gitlab_fields(&mut out, row, title)?,
        }
        Ok(out)
    }
    fn contains(&self, b: &BranchIdentity<'_>, review: &Value, n: u64) -> io::Result<bool> {
        let number = n.to_string();
        let mut found = false;
        let mut scanned = 0;
        for page in 1..=10 {
            b.check_time()?;
            let index = page.to_string();
            let q = [("per_page", "100"), ("page", &index)];
            let (data, key) = match &self.0 {
                Forge::Azure(_) | Forge::Gitea(_) | Forge::Bitbucket(_) => {
                    return Err(invalid("Implicit merged Bitbucket PRs are hidden"));
                }
                Forge::Github(a) => (a.json(&["pulls", &number, "commits"], &q, None)?, "sha"),
                Forge::Gitlab(a) => (a.get(&["merge_requests", &number, "commits"], &q)?, "id"),
            };
            let rows = data
                .as_array()
                .filter(|r| r.len() <= 100)
                .ok_or_else(|| invalid("Invalid review commit page"))?;
            scanned += rows.len();
            for row in rows {
                let oid = row[key]
                    .as_str()
                    .filter(|s| github::checks::valid_check_head(s))
                    .ok_or_else(|| invalid("Invalid review commit identity"))?;
                found |= oid == b.oid;
            }
            if found || rows.len() < 100 {
                b.check_time()?;
                let row = self
                    .branch_detail(n)?
                    .ok_or_else(|| invalid("Review changed during membership lookup"))?;
                let sha = if self.provider() == "github" {
                    &row["head"]["sha"]
                } else {
                    &row["sha"]
                };
                if !self.belongs(&row, b)
                    || self.review_number(&row)? != n
                    || sha != &review["headSha"]
                {
                    return Err(invalid(
                        "Review head or source changed during membership lookup",
                    ));
                }
                if !found
                    && self.provider() == "github"
                    && (row["commits"].as_u64().is_some_and(|c| c > 250)
                        || scanned >= 250 && row["commits"].is_null())
                {
                    return Err(invalid(
                        "Commit membership exceeds the GitHub pull request endpoint's limit",
                    ));
                }
                return Ok(found);
            }
        }
        Err(invalid("Commit membership exceeds the bounded lookup"))
    }
    /// Fetch an explicit link first. A speculative fallback never overrides an open branch review.
    pub fn branch_review(&self, b: &BranchIdentity<'_>, hints: &Hints) -> io::Result<Value> {
        b.check_time()?;
        if self.repository_id()? != b.target_id {
            return Err(invalid("Approved target repository changed"));
        }
        if let Forge::Azure(a) = &self.0 {
            return a.branch(b, hints);
        }
        if let Forge::Gitea(a) = &self.0 {
            return a.branch(b, hints);
        }
        if let Forge::Bitbucket(a) = &self.0 {
            return a.branch(b, hints);
        }
        let detail = |n, from_list: bool| -> io::Result<Option<Value>> {
            b.check_time()?;
            let Some(row) = self.branch_detail(n)? else {
                if from_list {
                    return Err(invalid("Review changed during lookup"));
                }
                return Ok(None);
            };
            if !self.belongs(&row, b) {
                if from_list {
                    return Err(invalid("Review changed identity during lookup"));
                }
                return Ok(None);
            }
            self.projected(&row, b, n).map(Some)
        };
        if let Some(n) = hints.linked {
            return detail(n, false).map(|o| o.unwrap_or(Value::Null));
        }
        if b.name == "HEAD" {
            return match hints.fallback {
                Some(n) => detail(n, false).map(|v| v.unwrap_or(Value::Null)),
                None => Ok(Value::Null),
            };
        }
        let phases: &[&str] = if self.provider() == "github" {
            &["open", "closed"]
        } else {
            &["opened", "locked", "all"]
        };
        for &state in phases {
            let merged = matches!(state, "closed" | "all");
            if merged
                && let Some(n) = hints.fallback
                && let Some(v) = detail(n, false)?
                && (v["state"] != "merged" || v["headSha"] == b.oid || self.contains(b, &v, n)?)
            {
                return Ok(v);
            }
            b.check_time()?;
            if let Some(n) = self.candidate(b, state, merged)? {
                let Some(mut v) = detail(n, true)? else {
                    return Err(invalid("Review changed during lookup"));
                };
                if merged {
                    if v["state"] != "merged" && v["state"] != "closed" {
                        return Err(invalid("Inactive review changed state"));
                    }
                    b.check_time()?;
                    let default = b
                        .source
                        .project_meta(b.source_id)?
                        .1
                        .ok_or_else(|| invalid("Unknown default branch for inactive review"))?;
                    if default == b.name {
                        return Ok(Value::Null);
                    }
                    if v["state"] == "merged" && v["headSha"] != b.oid {
                        if !self.contains(b, &v, n)? {
                            return Ok(Value::Null);
                        }
                        if self.provider() == "github" {
                            v["confirmedContainedHeadOid"] = b.oid.into();
                        }
                    }
                } else if v["state"] != "open" && v["state"] != "draft" {
                    return Err(invalid("Open review changed state"));
                }
                return Ok(v);
            }
        }
        Ok(Value::Null)
    }
}
fn bounded(value: &Value, max: usize) -> io::Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("Invalid review metadata"))
}
fn gitlab_fields(out: &mut Value, row: &Value, title: &str) -> io::Result<()> {
    let state = match row["state"].as_str() {
        Some("merged") => "merged",
        Some("closed") => "closed",
        Some("locked") => "open",
        Some("opened")
            if row["draft"] == true
                || title.to_ascii_lowercase().starts_with("draft:")
                || title.to_ascii_lowercase().starts_with("wip:") =>
        {
            "draft"
        }
        Some("opened") => "open",
        _ => return Err(invalid("Invalid MR state")),
    };
    let m = row["detailed_merge_status"].as_str();
    let no_diff = row.get("changes_count").is_some_and(Value::is_null);
    let merge = if !no_diff
        && (row["has_conflicts"] == true || matches!(m, Some("conflict" | "broken_status")))
    {
        "CONFLICTING"
    } else if m == Some("mergeable") || m.is_none() && row["merge_status"] == "can_be_merged" {
        "MERGEABLE"
    } else {
        "UNKNOWN"
    };
    let pipeline = row["head_pipeline"]["status"]
        .as_str()
        .or_else(|| row["pipeline"]["status"].as_str());
    out["state"] = state.into();
    out["mergeable"] = merge.into();
    out["status"] = match pipeline {
        Some("success") => "success",
        Some("failed" | "action_required") => "failure",
        Some("manual") if m == Some("mergeable") && row["has_conflicts"] != true => "neutral",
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
    .into();
    let m = match merge {
        "MERGEABLE" => Some("mergeable"),
        "CONFLICTING" => Some("conflict"),
        _ => m,
    };
    if let Some(v) =
        m.filter(|s| s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    {
        out["mergeStateStatus"] = v.into();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gitlab_mergeability_and_manual_pipeline_follow_detail_signals() {
        for (extra, expected) in [
            (
                json!({"state":"opened","detailed_merge_status":"mergeable","head_pipeline":{"status":"manual"}}),
                ("draft", "MERGEABLE", "neutral"),
            ),
            (
                json!({"state":"closed","has_conflicts":true,"changes_count":null,"detailed_merge_status":"broken_status","pipeline":{"status":"running"}}),
                ("closed", "UNKNOWN", "pending"),
            ),
            (
                json!({"state":"merged","has_conflicts":true,"pipeline":{"status":"failed"}}),
                ("merged", "CONFLICTING", "failure"),
            ),
            (
                json!({"state":"locked","merge_status":"can_be_merged"}),
                ("open", "MERGEABLE", "neutral"),
            ),
        ] {
            let mut v = json!({});
            gitlab_fields(&mut v, &extra, "WIP: changes").unwrap();
            assert_eq!(
                (
                    v["state"].as_str().unwrap(),
                    v["mergeable"].as_str().unwrap(),
                    v["status"].as_str().unwrap()
                ),
                expected
            );
        }
    }
}
