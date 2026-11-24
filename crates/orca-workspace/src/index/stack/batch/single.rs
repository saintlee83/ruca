//! Single-review creation and eligibility share the owner client's provider transport and identity checks.
use super::RepoId;
use super::{
    Layer, Pair, Review, positive,
    provider::Forge,
    scoped::{Grant, failure},
};
use crate::{github, invalid};
use serde_json::{Value, json};
use std::io;

#[derive(Default)]
pub struct Hints {
    pub linked: Option<u64>,
    pub fallback: Option<u64>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchState {
    pub name: String,
    pub head_oid: Option<String>,
    pub base: Option<String>,
    pub base_oid: Option<String>,
    pub default_base_ref: Option<String>,
    pub upstream: bool,
    pub ahead: bool,
    pub behind: bool,
    pub dirty: Option<bool>,
}
fn action(reason: &str) -> Option<&'static str> {
    match reason {
        "existing_review" => Some("open_existing_review"),
        "dirty" => Some("commit"),
        "no_upstream" => Some("publish"),
        "needs_sync" => Some("sync"),
        "needs_push" => Some("push"),
        "auth_required" => Some("authenticate"),
        _ => None,
    }
}
impl Grant {
    fn context(&self, s: &BranchState) -> Pair {
        Pair {
            provider: self.provider(),
            repository: self.slug().to_owned(),
            base: s.base.clone().unwrap_or_default(),
            head: s.name.clone(),
            head_oid: s.head_oid.clone().unwrap_or_default(),
            base_oid: s.base_oid.clone().unwrap_or_default(),
            branches_published: s.upstream && !s.ahead && !s.behind,
            commits_ahead: 0,
            commits_behind: 0,
        }
    }
    fn record(
        &self,
        v: &Value,
        p: &Pair,
        id: RepoId,
        allow_finished: bool,
    ) -> io::Result<Option<Review>> {
        let (number, field, segment, web, identity, open, finished, sha) = match &self.0 {
            Forge::Azure(a) => return a.summary(v, p, id, allow_finished),
            Forge::Gitea(a) => return a.summary(v, p, id, allow_finished),
            Forge::Bitbucket(a) => return a.summary(v, p, id, allow_finished),
            Forge::Github(a) => (
                &v["number"],
                "html_url",
                "pull",
                a.web(),
                v["head"]["ref"] == p.head
                    && v["head"]["repo"]["id"] == id
                    && v["base"]["repo"]["id"] == id,
                v["state"] == "open",
                v["state"] == "closed",
                &v["head"]["sha"],
            ),
            Forge::Gitlab(a) => (
                &v["iid"],
                "web_url",
                "-/merge_requests",
                a.web(),
                v["source_branch"] == p.head
                    && v["project_id"] == id
                    && v["source_project_id"] == id
                    && v["target_project_id"] == id,
                v["state"] == "opened",
                v["state"] == "closed" || v["state"] == "merged",
                &v["sha"],
            ),
        };
        let n = positive(number)?;
        if !identity {
            return Err(invalid(
                "Unverified project or branch on the selected review",
            ));
        }
        let url = format!("{web}/{}/{segment}/{n}", p.repository);
        if !v[field]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(&url))
        {
            return Err(invalid("Unverified hosted review URL"));
        }
        if open || allow_finished && finished && sha == &p.head_oid {
            Ok(Some(Review { number: n, url }))
        } else {
            Ok(None)
        }
    }
    fn find(&self, p: &Pair, id: RepoId, hints: &Hints) -> io::Result<Option<Review>> {
        if self.repository_id()? != id {
            return Err(invalid("Approved repository identity changed"));
        }
        if let Forge::Azure(a) = &self.0 {
            return a.existing(p, id, hints);
        }
        if let Forge::Gitea(a) = &self.0 {
            return a.existing(p, id, hints);
        }
        if let Forge::Bitbucket(a) = &self.0 {
            return a.existing(p, id, hints);
        }
        let open = self.0.list(p, false)?;
        match open.as_array().map(Vec::as_slice) {
            Some([v]) => {
                return self
                    .record(v, p, id, false)?
                    .map(Some)
                    .ok_or_else(|| invalid("Expected an open branch review"));
            }
            Some([]) => (),
            _ => return Err(invalid("Multiple or invalid open reviews for this branch")),
        }
        let Some(n) = hints.linked.or(hints.fallback) else {
            return Ok(None);
        };
        let num = n.to_string();
        let linked = match &self.0 {
            Forge::Azure(a) => a.detail(n),
            Forge::Gitea(a) => a.detail(n),
            Forge::Bitbucket(a) => a.detail(n),
            Forge::Github(a) => a.json(&["pulls", &num], &[], None),
            Forge::Gitlab(a) => a.get(&["merge_requests", &num], &[]),
        };
        let v = match linked {
            Ok(v) => v,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.get_ref()
                        .and_then(|e| e.downcast_ref::<github::HttpFailure>())
                        .is_some_and(|s| s.0 == 404) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let own = match &self.0 {
            Forge::Azure(a) => a.belongs(&v, id, id, &p.head) && v["id"] == n,
            Forge::Gitea(a) => a.belongs(&v, id, id, &p.head) && v["id"] == n,
            Forge::Bitbucket(a) => a.belongs(&v, id, id, &p.head) && v["id"] == n,
            Forge::Github(_) => {
                v["number"] == n
                    && v["head"]["ref"] == p.head
                    && v["head"]["repo"]["id"] == id
                    && v["base"]["repo"]["id"] == id
            }
            Forge::Gitlab(_) => {
                v["iid"] == n
                    && v["source_branch"] == p.head
                    && v["source_project_id"] == id
                    && v["target_project_id"] == id
                    && v["project_id"] == id
            }
        };
        if !own {
            return Ok(None);
        }
        self.record(&v, p, id, true)
    }
    pub fn eligibility(
        &self,
        id: RepoId,
        s: &BranchState,
        hints: &Hints,
        upstream_known: bool,
    ) -> Value {
        let p = self.context(s);
        let detached = s.name.is_empty() || s.name == "HEAD" || s.head_oid.is_none();
        let found = if detached {
            Ok(None)
        } else {
            self.find(&p, id, hints)
        };
        let mut unavailable = found.is_err();
        let denied = found
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied);
        let review = found.ok().flatten();
        let mut reason = if detached {
            Some("detached_head")
        } else if review.is_some() {
            Some("existing_review")
        } else if s
            .base
            .as_ref()
            .is_some_and(|b| b.to_lowercase() == s.name.to_lowercase())
        {
            Some("default_branch")
        } else if s.dirty == Some(true) {
            Some("dirty")
        } else if !s.upstream {
            Some("no_upstream")
        } else if !upstream_known || s.dirty.is_none() {
            None
        } else if s.behind {
            Some("needs_sync")
        } else if denied || !self.authenticated() {
            Some("auth_required")
        } else if s.ahead {
            Some("needs_push")
        } else {
            None
        };
        if reason.is_none()
            && !unavailable
            && upstream_known
            && s.dirty == Some(false)
            && s.base_oid.is_some()
        {
            let verify = self
                .0
                .check_tip(&p.base, &p.base_oid)
                .and_then(|()| self.0.check_tip(&p.head, &p.head_oid));
            if let Err(e) = verify {
                match e.kind() {
                    io::ErrorKind::InvalidInput | io::ErrorKind::NotFound => {
                        reason = Some("needs_sync")
                    }
                    io::ErrorKind::PermissionDenied => reason = Some("auth_required"),
                    _ => unavailable = true,
                }
            }
        }
        let can = reason.is_none()
            && !unavailable
            && upstream_known
            && s.dirty == Some(false)
            && s.base_oid.is_some();
        let outcome = if review.is_some() {
            "found"
        } else if unavailable {
            "unavailable"
        } else {
            "not_found"
        };
        let mut v = json!({"provider":self.provider(),"review":review,"reviewLookupOutcome":outcome,"defaultBaseRef":s.default_base_ref,"head":if s.name.is_empty(){None}else{Some(&s.name)},"canCreate":can,"blockedReason":reason,"nextAction":reason.and_then(action)});
        if self.native_stacks() {
            v["stackedCreationSupported"] = true.into();
        }
        v
    }
    pub fn create_review(
        &self,
        id: RepoId,
        s: &BranchState,
        mut layer: Layer,
        check: impl Fn() -> io::Result<()>,
        mut prepare: impl FnMut(&mut Layer) -> io::Result<()>,
        created: impl Fn(&str),
    ) -> io::Result<Value> {
        check()?;
        let p = self.context(s);
        let preview = self.eligibility(id, s, &Hints::default(), true);
        if !preview["review"].is_null() {
            let mut v = failure("existing_review", "already_exists");
            v["existingReview"] = preview["review"].clone();
            return Ok(v);
        }
        if preview["blockedReason"] == "auth_required" {
            return Ok(blocked("auth_required"));
        }
        if preview["reviewLookupOutcome"] == "unavailable" {
            return Ok(failure("review_lookup_unavailable", "validation"));
        }
        if let Some(code) = preview["blockedReason"].as_str() {
            return Ok(blocked(code));
        }
        if s.base_oid.is_none() {
            let mut v = failure("base_not_on_remote", "validation");
            v["base"] = json!(s.base);
            return Ok(v);
        }
        if preview["canCreate"] != true {
            return Ok(failure("branch_status_unverified", "validation"));
        }
        let tips = || -> io::Result<()> {
            check()?;
            if self.repository_id()? != id {
                return Err(invalid("Approved repository identity changed"));
            }
            self.0.check_tip(&p.base, &p.base_oid)?;
            self.0.check_tip(&p.head, &p.head_oid)?;
            check()
        };
        if tips().is_err() {
            return Ok(failure("branch_status_unverified", "validation"));
        }
        prepare(&mut layer)?;
        if self.provider() == "gitlab"
            && layer.title.trim().chars().count() + if layer.draft { 7 } else { 0 } > 255
        {
            return Ok(failure("rejected", "validation"));
        }
        check()?;
        let v = match self.0.create(&p, &layer) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(failure("auth_required", "auth_required"));
            }
            Err(e) => {
                let code = e
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<github::HttpFailure>())
                    .map(|s| s.0);
                let code = code.or_else(|| {
                    e.get_ref()?
                        .downcast_ref::<crate::gitlab::HttpFailure>()
                        .map(|e| e.0)
                });
                let code = code.or_else(|| {
                    e.get_ref()?
                        .downcast_ref::<super::bitbucket::HttpFailure>()
                        .map(|s| s.0)
                });
                let code = code.or_else(|| {
                    e.get_ref()?
                        .downcast_ref::<super::gitea::HttpFailure>()
                        .map(|e| e.0)
                });
                let code = code.or_else(|| {
                    e.get_ref()?
                        .downcast_ref::<super::azure::HttpFailure>()
                        .map(|e| e.0)
                });
                if code == Some(404) {
                    return Ok(failure("repository_not_found", "validation"));
                }
                if matches!(code, Some(400 | 409 | 422)) {
                    check()?;
                    if let Ok(Some(r)) = self.find(&p, id, &Hints::default()) {
                        let mut f = failure("existing_review", "already_exists");
                        f["existingReview"] = json!(r);
                        return Ok(f);
                    }
                    return Ok(failure("rejected", "validation"));
                }
                return Ok(failure("creation_unconfirmed", "unknown_completion"));
            }
        };
        let Ok(receipt) = self.0.review(&v, &p, id, false) else {
            return Ok(failure("creation_unconfirmed", "unknown_completion"));
        };
        if tips().is_err()
            || !self
                .find(&p, id, &Hints::default())
                .is_ok_and(|r| r.is_some_and(|r| r.number == receipt.number))
        {
            return Ok(failure("creation_unconfirmed", "unknown_completion"));
        }
        check()?;
        created(&receipt.url);
        Ok(json!({"ok":true,"number":receipt.number,"url":receipt.url}))
    }
}
fn blocked(value: &str) -> Value {
    let reason = match value {
        "detached_head" => "detached_head",
        "default_branch" => "default_branch",
        "dirty" => "dirty",
        "no_upstream" => "no_upstream",
        "needs_sync" => "needs_sync",
        "needs_push" => "needs_push",
        "auth_required" => "auth_required",
        _ => "branch_status_unverified",
    };
    failure(
        reason,
        if reason == "auth_required" {
            "auth_required"
        } else {
            "validation"
        },
    )
}
