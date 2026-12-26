//! The paired GitHub contract adds exactly one child to an existing parent PR.
//! The host supplies tips from its pinned checkout and revalidates the grant before each write.
use super::RepoId;
use super::{
    Layer, Pair, Review,
    membership::{self, MembershipError, Registration},
    provider::Forge,
};
use crate::{Project, Store, github, invalid};
use serde_json::{Value, json};
use std::io;

pub struct Grant(pub(super) Forge);
impl Grant {
    pub(crate) fn github_com(api: github::ReviewStackApi) -> Self {
        Self(Forge::Github(api))
    }
    pub fn pin(store: &Store, project: &Project, origin: &str) -> io::Result<Self> {
        let scope = Self(Forge::Github(github::ReviewStackApi::pinned(
            store, project, origin,
        )?));
        if !scope.native_stacks() || !scope.0.authenticated() {
            return Err(invalid(
                "Select an authenticated GitHub.com account for this stack grant",
            ));
        }
        Ok(scope)
    }
    pub fn for_reviews(
        store: &Store,
        project: &Project,
        origin: &str,
        write: bool,
    ) -> io::Result<Self> {
        let mut candidates = [
            github::ReviewStackApi::pinned(store, project, origin).map(Forge::Github),
            crate::gitlab::ReviewStackApi::pinned(store, project, origin).map(Forge::Gitlab),
            super::bitbucket::Api::pinned(store, project, origin).map(Forge::Bitbucket),
            super::azure::Api::pinned(store, project, origin).map(Forge::Azure),
            super::gitea::Api::pinned(store, project, origin).map(Forge::Gitea),
        ]
        .into_iter()
        .flatten();
        let forge = candidates
            .next()
            .filter(|_| candidates.next().is_none())
            .ok_or_else(|| invalid("Choose one forge account matching the direct origin"))?;
        if write && !forge.authenticated() {
            return Err(invalid(
                "Select an authenticated account before granting hosted review creation",
            ));
        }
        Ok(Self(forge))
    }
    pub fn pin_numeric(&mut self, id: RepoId) {
        if let (Forge::Gitlab(a), RepoId::Numeric(n)) = (&mut self.0, id) {
            a.pin_project(n);
        }
    }
    pub fn provider(&self) -> &'static str {
        match self.0 {
            Forge::Github(_) => "github",
            Forge::Azure(_) => "azure-devops",
            Forge::Gitea(_) => "gitea",
            Forge::Bitbucket(_) => "bitbucket",
            Forge::Gitlab(_) => "gitlab",
        }
    }
    pub fn native_stacks(&self) -> bool {
        matches!(&self.0, Forge::Github(a) if a.web()=="https://github.com")
    }
    pub fn authenticated(&self) -> bool {
        self.0.authenticated()
    }
    pub fn repository_id(&self) -> io::Result<RepoId> {
        self.0.project_id(self.slug())
    }
    pub fn same(&self, other: &Self) -> bool {
        self.0.same(&other.0)
    }
    pub fn slug(&self) -> &str {
        match &self.0 {
            Forge::Github(a) => a.slug(),
            Forge::Azure(a) => &a.slug,
            Forge::Gitea(a) => &a.slug,
            Forge::Bitbucket(a) => &a.slug,
            Forge::Gitlab(a) => a.slug(),
        }
    }
    fn github(&self) -> &github::ReviewStackApi {
        match &self.0 {
            Forge::Github(a) => a,
            _ => unreachable!(),
        }
    }
}

pub fn failure(reason: &'static str, code: &'static str) -> Value {
    let message = match reason {
        "stack_github_only" => "GitHub.com is required for native stacked pull requests.",
        "stack_same_parent" => "Choose a different parent branch and supply the child branch.",
        "stack_parent_without_review" => "Open a pull request for the parent branch first.",
        "stack_parent_ambiguous" => "More than one open pull request matches the parent branch.",
        "stack_head_ambiguous" => "More than one open pull request matches the child branch.",
        "stack_existing_review_other_base" => {
            "An open child pull request targets a different parent."
        }
        "stack_parent_not_top" => "The parent must be the top pull request in its stack.",
        "stack_parent_closed" => "The parent belongs to a closed stack.",
        "stack_parent_multiple_stacks" => "The parent belongs to multiple stacks.",
        "stack_conflict" => "The child belongs to a different stack position.",
        "stacks_unavailable" => "Stacked pull requests are unavailable for this repository.",
        "stack_registration_unavailable" => {
            "GitHub stacks are unavailable for this confirmed pull request."
        }
        "stack_registration_failed" => {
            "Stack registration could not be confirmed. Retry to reconcile the open pull request."
        }
        "stack_creation_unconfirmed" => {
            "Pull request creation could not be confirmed. Inspect the branch or retry."
        }
        "stack_parent_unverified" => "The parent or its stack could not be verified.",
        "auth_required" => "The selected account lacks authority for this operation.",
        "branch_changed" => "Switch back to the selected branch.",
        "detached_head" => "Check out the requested branch first.",
        "dirty" => "Commit the worktree changes before creating a pull request.",
        "no_upstream" => "Set the matching origin branch as the upstream first.",
        "needs_sync" => "Synchronize the selected branch with its published origin first.",
        "base_not_on_remote" => "The selected base must be published to origin.",
        "default_branch" => "Choose a topic branch for the pull request.",
        "unsupported_provider" => "This provider does not support review creation.",
        "existing_review" => "An open or linked review already exists for this branch.",
        "needs_push" => "Push the branch before creating a review.",
        "review_lookup_unavailable" => "Could not verify whether this branch already has a review.",
        "creation_unconfirmed" => {
            "Review creation could not be confirmed; inspect the branch before retrying."
        }
        "rejected" => "The provider rejected this review.",
        _ => "The worktree or published review could not be verified.",
    };
    json!({"ok":false,"reason":reason,"code":code,"error":message})
}
fn http(e: &io::Error) -> Option<&github::HttpFailure> {
    e.get_ref()?.downcast_ref()
}
fn status(e: &io::Error) -> Option<u16> {
    http(e).map(|s| s.0)
}
fn stack_failure(e: io::Error, created: bool) -> Value {
    if let Some(m) = e
        .get_ref()
        .and_then(|e| e.downcast_ref::<MembershipError>())
    {
        return failure(m.0, "validation");
    }
    let mut failure = match (status(&e), created) {
        (Some(404), false) => failure("stacks_unavailable", "validation"),
        (Some(404), true) => failure("stack_registration_unavailable", "validation"),
        (_, true) => failure("stack_registration_failed", "unknown"),
        _ => failure("stack_parent_unverified", "unknown"),
    };
    if let Some(http) = http(&e).filter(|http| !http.1.is_empty()) {
        failure["githubMessage"] = json!(http.1);
    }
    failure
}
impl Grant {
    fn lookup(&self, p: &Pair, id: RepoId, parent: bool) -> Result<Option<Review>, Value> {
        let values = self
            .0
            .list(p, parent)
            .map_err(|e| stack_failure(e, false))?;
        match values.as_array().map(Vec::as_slice) {
            Some([]) => Ok(None),
            Some([v]) => {
                let mut found = p.clone();
                // GitHub keeps the base commit a pull request was opened with when that branch
                // moves on, so it does not say whether this is the pair.
                if !parent
                    && let (Some(base), Some(tip)) =
                        (v["base"]["ref"].as_str(), v["base"]["sha"].as_str())
                {
                    found.base = base.to_owned();
                    found.base_oid = tip.to_owned();
                }
                let review = self
                    .0
                    .review(v, &found, id, parent)
                    .map_err(|_| failure("stack_parent_unverified", "unknown"))?;
                if found.base != p.base {
                    let mut err = failure("stack_existing_review_other_base", "validation");
                    err["createdReview"] = json!(review);
                    return Err(err);
                }
                Ok(Some(review))
            }
            Some(_) => {
                let mut e = if parent {
                    failure("stack_parent_ambiguous", "validation")
                } else {
                    failure("stack_head_ambiguous", "validation")
                };
                if parent {
                    e["base"] = json!(p.base);
                } else {
                    e["head"] = json!(p.head);
                }
                Err(e)
            }
            None => Err(failure("stack_parent_unverified", "unknown")),
        }
    }

    /// `chosen` is the parent the user saw. Another pull request found in its place is refused.
    #[allow(clippy::too_many_arguments)]
    pub fn add_child(
        &self,
        p: &Pair,
        id: RepoId,
        chosen: Option<u64>,
        mut child: Layer,
        check: impl Fn() -> io::Result<()>,
        prepare: impl Fn(&mut Layer) -> io::Result<Option<&'static str>>,
        created: impl Fn(&str),
    ) -> io::Result<Value> {
        if p.provider != "github.com"
            || p.repository != self.slug()
            || p.head != child.head
            || p.head.eq_ignore_ascii_case(&p.base)
        {
            return Err(invalid(
                "Stack request does not match the pinned GitHub repository and pair",
            ));
        }
        let mut confirmed = None;
        let outcome = (|| -> Result<Value, Value> {
            let verify = || check().map_err(|_| failure("branch_changed", "validation"));
            verify()?;
            let tips = || {
                verify()?;
                if self
                    .0
                    .project_id(&p.repository)
                    .map_err(|e| stack_failure(e, false))?
                    != id
                {
                    return Err(failure("stack_parent_unverified", "unknown"));
                }
                self.0
                    .check_tip(&p.base, &p.base_oid)
                    .map_err(|_| failure("base_not_on_remote", "validation"))?;
                self.0
                    .check_tip(&p.head, &p.head_oid)
                    .map_err(|_| failure("needs_sync", "validation"))?;
                verify()
            };
            tips()?;
            let parent = self.lookup(p, id, true)?.ok_or_else(|| {
                let mut e = failure("stack_parent_without_review", "validation");
                e["base"] = json!(p.base);
                e
            })?;
            if chosen.is_some_and(|number| number != parent.number) {
                return Err(failure("stack_parent_unverified", "unknown"));
            }
            let existing = self.lookup(p, id, false)?;
            let a = self.github();
            membership::registration(a, parent.number, existing.as_ref().map(|r| r.number))
                .map_err(|e| stack_failure(e, false))?;
            let child_review = match existing {
                Some(r) => r,
                None => {
                    tips()?;
                    let project = a
                        .json(&[], &[], None)
                        .map_err(|e| stack_failure(e, false))?;
                    if project["id"] != id {
                        return Err(failure("stack_parent_unverified", "unknown"));
                    }
                    let default_branch = project["default_branch"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| failure("branch_status_unverified", "unknown"))?;
                    if default_branch == p.head {
                        return Err(failure("default_branch", "validation"));
                    }
                    if let Some(reason) = prepare(&mut child)
                        .map_err(|_| failure("branch_status_unverified", "validation"))?
                    {
                        return Err(failure(reason, "validation"));
                    }
                    verify()?;
                    let v = self.0.create(p, &child).map_err(|e| match status(&e) {
                        Some(401 | 403) => failure("auth_required", "auth_required"),
                        Some(400 | 409 | 422) => failure("rejected", "validation"),
                        _ => failure("stack_creation_unconfirmed", "unknown_completion"),
                    })?;
                    let r = self
                        .0
                        .review(&v, p, id, false)
                        .map_err(|_| failure("stack_creation_unconfirmed", "unknown_completion"))?;
                    confirmed = Some(r.clone());
                    verify()?;
                    let observed = self.lookup(p, id, false)?.ok_or_else(|| {
                        failure("stack_creation_unconfirmed", "unknown_completion")
                    })?;
                    if observed.number != r.number {
                        return Err(failure("stack_creation_unconfirmed", "unknown_completion"));
                    }
                    created(&r.url);
                    r
                }
            };
            confirmed = Some(child_review.clone());
            tips()?;
            if self.lookup(p, id, true)?.as_ref().map(|r| r.number) != Some(parent.number)
                || self.lookup(p, id, false)?.as_ref().map(|r| r.number)
                    != Some(child_review.number)
            {
                return Err(failure("stack_registration_failed", "unknown"));
            }
            let next = membership::registration(a, parent.number, Some(child_review.number))
                .map_err(|e| stack_failure(e, true))?;
            verify()?;
            if self.repository_id().map_err(|e| stack_failure(e, true))? != id {
                return Err(failure("stack_registration_failed", "unknown"));
            }
            verify()?;
            let number = match next {
                Registration::Existing(n) => n,
                _ => membership::apply(a, next, parent.number, child_review.number)
                    .map_err(|e| stack_failure(e, true))?,
            };
            Ok(
                json!({"ok":true,"number":child_review.number,"url":child_review.url,"stackNumber":number,"parentReview":parent}),
            )
        })();
        check()?;
        Ok(outcome.unwrap_or_else(|mut e| {
            if e["reason"] == "base_not_on_remote" {
                e["base"] = json!(p.base);
            }
            if let Some(r) = confirmed {
                e["createdReview"] = json!(r);
            }
            e
        }))
    }
}
